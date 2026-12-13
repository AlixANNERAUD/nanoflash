//! The gadget in the kernel: configfs, FunctionFS and the real `ep0`.
//!
//! The program builds a gadget with one configuration and one FunctionFS function, mounts
//! FunctionFS, writes the descriptors and the strings of the function to `ep0`, and then binds the
//! gadget to the controller. The kernel then shows the device to the host. `Gadget::remove` undoes
//! this in the opposite order. A device that appears again after a detach is a new gadget:
//! FunctionFS cannot change the descriptors of a function that exists.
//!
//! The directories and the files are those of `Documentation/usb/gadget_configfs.rst` and
//! `Documentation/usb/functionfs.rst` of the kernel. The mount is made by the program `mount`,
//! because the program has no `unsafe` code and no system call crate.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use crate::descriptors::Description;
use crate::function::{Endpoint0, Event, Setup, parse_events};

/// The name of the gadget in configfs.
pub const GADGET: &str = "nanoflash-dfu";
/// The name of the function. The instance of FunctionFS is the part after `ffs.`.
const FUNCTION: &str = "ffs.dfu";
const INSTANCE: &str = "dfu";
/// The error of a request that the host cancelled by sending another one (`EIDRM`).
const CANCELLED: i32 = 43;
/// How many times the program tries to remove a directory that the kernel still uses.
const REMOVE_TRIES: u32 = 40;

/// Where the gadget goes.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The mount point of configfs.
    pub configfs: PathBuf,
    /// The name of the device controller, such as `dummy_udc.0`.
    pub udc: String,
    /// The directory for the mount point of FunctionFS.
    pub directory: PathBuf,
}

impl Settings {
    /// The directory of the gadget in configfs.
    pub fn root(&self) -> PathBuf {
        self.configfs.join("usb_gadget").join(GADGET)
    }

    /// The file that binds the gadget to a controller.
    pub fn udc_file(&self) -> PathBuf {
        self.root().join("UDC")
    }

    fn mount_point(&self) -> PathBuf {
        self.directory.join("functionfs")
    }
}

/// The prefix of the name of a controller that this program binds to. The program refuses any
/// other controller, because the gadget of a real controller would reach a real USB bus.
const CONTROLLER_PREFIX: &str = "dummy_udc.";

/// Checks the name of the controller: `dummy_udc.` and a number, as `dummy_hcd` makes it.
pub fn check_controller(name: &str) -> Result<(), String> {
    let number = name.strip_prefix(CONTROLLER_PREFIX).unwrap_or_default();
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "the controller {name:?} is not one of dummy_hcd (dummy_udc.<number>): the program \
             binds only to a virtual controller"
        ));
    }
    Ok(())
}

/// Unbinds the gadget from its controller. A program that waits on `ep0` then reads the event
/// `UNBIND`. The signal handler uses it. Any error is ignored: the gadget may not exist.
pub fn unbind(settings: &Settings) {
    let _ = fs::write(settings.udc_file(), "\n");
}

fn context(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn write_file(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text).map_err(|error| context(path, error))
}

fn make_directory(path: &Path) -> io::Result<()> {
    fs::create_dir(path).map_err(|error| context(path, error))
}

fn run(program: &str, arguments: &[&std::ffi::OsStr]) -> io::Result<()> {
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("cannot run {program}: {error}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{program} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// The file `ep0` of FunctionFS.
pub struct Ep0(File);

fn cancelled(error: &io::Error) -> bool {
    error.raw_os_error() == Some(CANCELLED)
}

impl Endpoint0 for Ep0 {
    fn read_events(&mut self) -> io::Result<Vec<Event>> {
        // The kernel gives whole events: a buffer of four events.
        let mut buffer = [0u8; 4 * crate::function::EVENT_SIZE];
        loop {
            match self.0.read(&mut buffer) {
                Ok(length) => return Ok(parse_events(buffer.get(..length).unwrap_or_default())),
                Err(error) if error.kind() == io::ErrorKind::Interrupted || cancelled(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn read_data(&mut self, length: usize) -> io::Result<Vec<u8>> {
        let mut buffer = vec![0u8; length];
        match self.0.read(&mut buffer) {
            Ok(received) => {
                buffer.truncate(received);
                Ok(buffer)
            }
            Err(error) if cancelled(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    fn write_data(&mut self, data: &[u8]) -> io::Result<()> {
        match self.0.write(data) {
            Ok(_) => Ok(()),
            Err(error) if cancelled(&error) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn stall(&mut self, setup: &Setup) -> io::Result<()> {
        // The kernel stalls a request when the program uses `ep0` in the wrong direction. The
        // call fails with `EL2HLT`, and that is the expected result.
        if setup.device_to_host() {
            let _ = self.0.read(&mut [0u8; 1]);
        } else {
            let _ = self.0.write(&[]);
        }
        Ok(())
    }
}

/// A gadget that is built in the kernel. Dropping it removes it.
pub struct Gadget {
    settings: Settings,
    endpoint: Option<Ep0>,
}

impl Gadget {
    /// Builds the gadget for a device and binds it to the controller.
    pub fn create(settings: &Settings, description: &Description) -> io::Result<Gadget> {
        check_controller(&settings.udc)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let mut gadget = Gadget {
            settings: settings.clone(),
            endpoint: None,
        };
        // On an error, the drop of `gadget` removes what exists.
        gadget.build(description)?;
        Ok(gadget)
    }

    /// The file `ep0`.
    pub fn endpoint(&mut self) -> io::Result<&mut Ep0> {
        self.endpoint
            .as_mut()
            .ok_or_else(|| io::Error::other("the gadget has no ep0"))
    }

    fn build(&mut self, description: &Description) -> io::Result<()> {
        let root = self.settings.root();
        make_directory(&root)?;
        let identity = &description.identity;
        write_file(
            &root.join("idVendor"),
            &format!("0x{:04x}\n", identity.vendor),
        )?;
        write_file(
            &root.join("idProduct"),
            &format!("0x{:04x}\n", identity.product),
        )?;
        write_file(&root.join("bcdDevice"), "0x0100\n")?;
        let strings = root.join("strings/0x409");
        make_directory(&strings)?;
        write_file(&strings.join("manufacturer"), "nanoflash\n")?;
        write_file(&strings.join("product"), "DFU simulator\n")?;
        write_file(
            &strings.join("serialnumber"),
            &format!("{}\n", identity.serial_number.as_deref().unwrap_or("0")),
        )?;

        let configuration = root.join("configs/c.1");
        make_directory(&configuration)?;
        // The configuration of the simulator: bus powered, 100 mA.
        write_file(&configuration.join("bmAttributes"), "0x80\n")?;
        write_file(&configuration.join("MaxPower"), "100\n")?;
        let configuration_strings = configuration.join("strings/0x409");
        make_directory(&configuration_strings)?;
        write_file(&configuration_strings.join("configuration"), "DFU\n")?;

        let function = root.join("functions").join(FUNCTION);
        make_directory(&function)?;
        let link = configuration.join(FUNCTION);
        symlink(&function, &link).map_err(|error| context(&link, error))?;

        let mount_point = self.settings.mount_point();
        fs::create_dir_all(&mount_point).map_err(|error| context(&mount_point, error))?;
        run(
            "mount",
            &[
                "-t".as_ref(),
                "functionfs".as_ref(),
                INSTANCE.as_ref(),
                mount_point.as_os_str(),
            ],
        )?;
        let ep0_path = mount_point.join("ep0");
        let mut ep0 = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&ep0_path)
            .map_err(|error| context(&ep0_path, error))?;
        // The kernel reads each blob with one write.
        for blob in [
            &description.function.descriptors,
            &description.function.strings,
        ] {
            let written = ep0.write(blob).map_err(|error| context(&ep0_path, error))?;
            if written != blob.len() {
                return Err(io::Error::other(format!(
                    "{}: the kernel took {written} of {} bytes",
                    ep0_path.display(),
                    blob.len()
                )));
            }
        }
        self.endpoint = Some(Ep0(ep0));
        let udc = self.settings.udc_file();
        write_file(&udc, &format!("{}\n", self.settings.udc))
    }

    /// Unbinds the gadget and removes everything that the program made. It tolerates a gadget that
    /// is not complete, and it can run twice.
    pub fn remove(&mut self) {
        let root = self.settings.root();
        if !root.exists() {
            self.endpoint = None;
            return;
        }
        unbind(&self.settings);
        // `ep0` must be closed before the unmount.
        self.endpoint = None;
        let mount_point = self.settings.mount_point();
        let _ = run("umount", &[mount_point.as_os_str()]);
        let _ = fs::remove_dir(&mount_point);
        let configuration = root.join("configs/c.1");
        let _ = fs::remove_file(configuration.join(FUNCTION));
        let steps = [
            configuration.join("strings/0x409"),
            configuration,
            root.join("functions").join(FUNCTION),
            root.join("strings/0x409"),
            root.clone(),
        ];
        for step in &steps {
            // The kernel needs a moment after the unbind: a directory is busy until then.
            for _ in 0..REMOVE_TRIES {
                match fs::remove_dir(step) {
                    Err(error) if error.raw_os_error() == Some(16) => {
                        sleep(Duration::from_millis(50));
                    }
                    _ => break,
                }
            }
        }
        if root.exists() {
            eprintln!("gadget: warning: {} was not removed", root.display());
        }
    }
}

impl Drop for Gadget {
    fn drop(&mut self) {
        self.remove();
    }
}
