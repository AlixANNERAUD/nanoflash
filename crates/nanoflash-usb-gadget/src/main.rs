//! A software USB DFU device for the Linux kernel.
//!
//! The program serves the DFU simulator of `nanoflash-testing` as a USB gadget: the kernel
//! (`dummy_hcd`, `libcomposite` and `usb_f_fs`) shows it to the host as a real USB device, and
//! the `nanoflash` command opens it through its native USB transport. The program needs root, and
//! the script `hardware/usb-gadget/run.sh` runs it. See the README of the crate.
//!
//! The program writes lines that start with `gadget:` to its standard output. The script waits for
//! `gadget: ready`. When a session of the simulator ends (the device leaves the bus after the
//! flash), the program writes the memory of the simulator to `flash-<n>.bin` and the requests that
//! it saw to `operations-<n>.txt` in the directory that `--directory` names, so that the script
//! checks them against what it flashed. With `--replug` the device then appears again, in the
//! mode that it started in, with the memory that it had.

// The descriptors and the function serve the Linux gadget only. The tests run on any host.
#[cfg(any(target_os = "linux", test))]
mod descriptors;
#[cfg(any(target_os = "linux", test))]
mod function;
#[cfg(target_os = "linux")]
mod gadget;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod through_the_flash_code;

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("nanoflash-usb-gadget: the Linux kernel is the only host that has USB gadgets");
    ExitCode::from(2)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::sleep;
    use std::time::Duration;

    use nanoflash_testing::{DfuConfiguration, DfuSimulator};

    use crate::descriptors::describe;
    use crate::function::{Exit, Function, Mode};
    use crate::gadget::{Gadget, Settings, check_controller, unbind};

    /// How long the device is away before it appears again, with `--replug`.
    const REPLUG_DELAY: Duration = Duration::from_millis(1500);
    /// How often a program that waits looks at the stop flag.
    const POLL: Duration = Duration::from_millis(50);

    const USAGE: &str = "usage: nanoflash-usb-gadget --directory DIRECTORY --udc NAME \
[--configfs DIRECTORY] [--configuration stm32f411|dfu-1-1] [--runtime] [--without-will-detach] \
[--replug]";

    struct Arguments {
        settings: Settings,
        configuration: String,
        runtime: bool,
        without_will_detach: bool,
        replug: bool,
    }

    /// The value that follows the option at `position`.
    fn value(list: &[String], position: &mut usize, name: &str) -> Result<String, String> {
        let text = list.get(*position).cloned();
        *position += 1;
        text.ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
    }

    fn parse(arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
        let list: Vec<String> = arguments.collect();
        let mut position = 0usize;
        let mut directory = None;
        let mut udc = None;
        let mut configfs = PathBuf::from("/sys/kernel/config");
        let mut configuration = "stm32f411".to_string();
        let mut runtime = false;
        let mut without_will_detach = false;
        let mut replug = false;
        while let Some(argument) = list.get(position) {
            position += 1;
            match argument.as_str() {
                "--directory" => {
                    directory = Some(PathBuf::from(value(&list, &mut position, "--directory")?));
                }
                "--udc" => udc = Some(value(&list, &mut position, "--udc")?),
                "--configfs" => {
                    configfs = PathBuf::from(value(&list, &mut position, "--configfs")?);
                }
                "--configuration" => {
                    configuration = value(&list, &mut position, "--configuration")?
                }
                "--runtime" => runtime = true,
                "--without-will-detach" => without_will_detach = true,
                "--replug" => replug = true,
                other => return Err(format!("unknown argument {other}\n{USAGE}")),
            }
        }
        let directory = directory.ok_or_else(|| format!("--directory is required\n{USAGE}"))?;
        let udc = udc.ok_or_else(|| format!("--udc is required\n{USAGE}"))?;
        check_controller(&udc)?;
        Ok(Arguments {
            settings: Settings {
                configfs,
                udc,
                directory,
            },
            configuration,
            runtime,
            without_will_detach,
            replug,
        })
    }

    fn configuration_of(arguments: &Arguments) -> Result<DfuConfiguration, String> {
        let mut configuration = match arguments.configuration.as_str() {
            "stm32f411" => DfuConfiguration::stm32f411(),
            "dfu-1-1" => DfuConfiguration::dfu_1_1(),
            other => return Err(format!("unknown configuration {other}\n{USAGE}")),
        };
        if arguments.without_will_detach {
            // `bitWillDetach` is bit 3: the host has to reset the bus after the detach request.
            let attributes = configuration.attributes & !0x08;
            configuration = configuration.with_attributes(attributes);
        }
        if arguments.runtime {
            configuration = configuration.in_runtime_mode();
        }
        Ok(configuration)
    }

    /// Writes the memory and the requests of a session of the simulator.
    fn write_session(directory: &Path, session: u32, simulator: &DfuSimulator) -> io::Result<()> {
        fs::write(
            directory.join(format!("flash-{session}.bin")),
            simulator.flash(),
        )?;
        let operations: Vec<String> = simulator
            .operations()
            .iter()
            .map(|operation| format!("{operation:?}"))
            .collect();
        fs::write(
            directory.join(format!("operations-{session}.txt")),
            operations.join("\n") + "\n",
        )?;
        println!(
            "gadget: session {session} written to {}",
            directory.display()
        );
        Ok(())
    }

    /// A new device with the configuration and the memories of the old one.
    fn replugged(configuration: &DfuConfiguration, old: &DfuSimulator) -> DfuSimulator {
        let simulator = DfuSimulator::new(configuration.clone());
        let settings = configuration.alternates.len().max(1);
        for alternate in 0..settings {
            let Ok(alternate) = u8::try_from(alternate) else {
                break;
            };
            simulator.load_memory(alternate, 0, &old.memory(alternate));
        }
        simulator
    }

    fn serve(arguments: &Arguments, stop: &AtomicBool) -> Result<(), String> {
        let configuration = configuration_of(arguments)?;
        let settings = &arguments.settings;
        fs::create_dir_all(&settings.directory)
            .map_err(|error| format!("{}: {error}", settings.directory.display()))?;
        let mut simulator = DfuSimulator::new(configuration.clone());
        let mut session = 1u32;
        let mut function = Function::new(simulator.clone());
        loop {
            if stop.load(Ordering::SeqCst) {
                return write_session(&settings.directory, session, &simulator)
                    .map_err(|error| error.to_string());
            }
            let mode = function.rebuilt();
            if mode == Mode::Absent {
                // The device left. Its application runs and shows no USB device.
                write_session(&settings.directory, session, &simulator)
                    .map_err(|error| error.to_string())?;
                if !arguments.replug {
                    println!("gadget: absent");
                    while !stop.load(Ordering::SeqCst) {
                        sleep(POLL);
                    }
                    return Ok(());
                }
                println!(
                    "gadget: absent, appears again in {} ms",
                    REPLUG_DELAY.as_millis()
                );
                sleep(REPLUG_DELAY);
                session += 1;
                simulator = replugged(&configuration, &simulator);
                function = Function::new(simulator.clone());
                continue;
            }
            let description = describe(&simulator).map_err(|error| error.to_string())?;
            let identity = description.identity.clone();
            let mut gadget =
                Gadget::create(settings, &description).map_err(|error| error.to_string())?;
            // A signal that came before the bind found no gadget to unbind, so the read of `ep0`
            // would wait for ever. The handler sets the flag before it unbinds: a signal after
            // this check finds the bound gadget.
            if stop.load(Ordering::SeqCst) {
                gadget.remove();
                return write_session(&settings.directory, session, &simulator)
                    .map_err(|error| error.to_string());
            }
            println!(
                "gadget: ready {mode} {:04x}:{:04x} {}",
                identity.vendor,
                identity.product,
                identity.serial_number.as_deref().unwrap_or("-")
            );
            let exit = function.run(gadget.endpoint().map_err(|error| error.to_string())?);
            gadget.remove();
            match exit {
                Ok(Exit::ModeChanged) => println!("gadget: the device left the mode {mode}"),
                Ok(Exit::Unbound) => {
                    println!("gadget: stopped");
                    return write_session(&settings.directory, session, &simulator)
                        .map_err(|error| error.to_string());
                }
                Err(error) if stop.load(Ordering::SeqCst) => {
                    println!("gadget: stopped ({error})");
                    return write_session(&settings.directory, session, &simulator)
                        .map_err(|error| error.to_string());
                }
                Err(error) => {
                    let _ = write_session(&settings.directory, session, &simulator);
                    return Err(format!("ep0: {error}"));
                }
            }
        }
    }

    pub fn main() -> ExitCode {
        let arguments = match parse(std::env::args().skip(1)) {
            Ok(arguments) => arguments,
            Err(message) => {
                eprintln!("nanoflash-usb-gadget: {message}");
                return ExitCode::from(2);
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let handler_stop = Arc::clone(&stop);
        let handler_settings = arguments.settings.clone();
        // A signal ends the program: the unbind wakes the read of `ep0` with the event UNBIND.
        let installed = ctrlc::set_handler(move || {
            handler_stop.store(true, Ordering::SeqCst);
            unbind(&handler_settings);
        });
        if let Err(error) = installed {
            eprintln!("nanoflash-usb-gadget: cannot handle signals: {error}");
            return ExitCode::from(2);
        }
        match serve(&arguments, &stop) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanoflash-usb-gadget: {message}");
                ExitCode::FAILURE
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn arguments(list: &[&str]) -> Result<Arguments, String> {
            parse(list.iter().map(|argument| argument.to_string()))
        }

        #[test]
        fn the_directory_and_the_controller_are_required() {
            assert!(arguments(&[]).is_err());
            assert!(arguments(&["--directory", "a"]).is_err());
            assert!(arguments(&["--udc", "dummy_udc.0"]).is_err());
            assert!(arguments(&["--directory", "a", "--udc", "dummy_udc.0", "--other"]).is_err());
            assert!(arguments(&["--directory"]).is_err());
            let parsed = arguments(&["--directory", "a", "--udc", "dummy_udc.0"]).unwrap();
            assert_eq!(
                parsed.settings.configfs,
                PathBuf::from("/sys/kernel/config")
            );
            assert!(!parsed.runtime && !parsed.replug);
        }

        #[test]
        fn only_a_virtual_controller_is_accepted() {
            for name in [
                "fe980000.usb",
                "dummy_udc.",
                "dummy_udc.x",
                "dummy_udc.0/..",
                "dummy_udc",
            ] {
                assert!(
                    arguments(&["--directory", "a", "--udc", name]).is_err(),
                    "{name}"
                );
            }
            assert!(arguments(&["--directory", "a", "--udc", "dummy_udc.12"]).is_ok());
        }

        #[test]
        fn the_options_change_the_configuration() {
            let parsed = arguments(&[
                "--directory",
                "a",
                "--udc",
                "dummy_udc.0",
                "--runtime",
                "--without-will-detach",
                "--replug",
            ])
            .unwrap();
            let configuration = configuration_of(&parsed).unwrap();
            assert!(configuration.starts_in_runtime);
            assert_eq!(configuration.attributes, 0x03);
            assert!(parsed.replug);
            let parsed = arguments(&[
                "--directory",
                "a",
                "--udc",
                "dummy_udc.0",
                "--configuration",
                "dfu-1-1",
            ])
            .unwrap();
            assert_eq!(configuration_of(&parsed).unwrap().transfer_size, 64);
            let parsed = arguments(&[
                "--directory",
                "a",
                "--udc",
                "dummy_udc.0",
                "--configuration",
                "none",
            ])
            .unwrap();
            assert!(configuration_of(&parsed).is_err());
        }

        #[test]
        fn a_device_that_appears_again_keeps_its_memory() {
            let configuration = DfuConfiguration::stm32f411();
            let old = DfuSimulator::new(configuration.clone());
            assert!(old.load_memory(0, 0, &[1, 2, 3]));
            assert!(old.load_memory(1, 0, &[9]));
            let new = replugged(&configuration, &old);
            assert_eq!(new.flash(), old.flash());
            assert_eq!(new.memory(1), old.memory(1));
            assert!(new.operations().is_empty());
        }

        #[test]
        fn a_session_is_written_to_two_files() {
            // The directory is below target/: the machine keeps /tmp in memory.
            let directory =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/usb-gadget-unit-test");
            fs::create_dir_all(&directory).unwrap();
            let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
            assert!(simulator.load_memory(0, 0, &[5]));
            write_session(&directory, 3, &simulator).unwrap();
            let flash = fs::read(directory.join("flash-3.bin")).unwrap();
            assert_eq!(flash.len(), 16 * 1024);
            assert_eq!(flash.first(), Some(&5));
            let operations = fs::read_to_string(directory.join("operations-3.txt")).unwrap();
            assert_eq!(operations, "\n");
            fs::remove_dir_all(&directory).unwrap();
        }
    }
}
