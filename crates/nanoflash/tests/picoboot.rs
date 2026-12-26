//! Tests of the flash of an RP2040 and an RP2350 over PICOBOOT, over a simulated device: the checks
//! before the first erase and the UF2 images.

use std::collections::BTreeMap;

use nanoflash::flash::{FlashOptions, FlashReport, Hooks, detect_picoboot, detect_usb, flash_usb};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{
    MemorySource, PicobootConfiguration, PicobootFault, PicobootOperation, PicobootSimulator,
};
use nanoflash::transport::UsbIdentity;
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const MANIFEST: &str = r#"
[[board]]
identifier = "pico-2"
protocol = "picoboot"
chip = "rp2350"
layout = "layout.toml"
[[board.image]]
partition = "application"
path = "IMAGE"
"#;

/// A layout of 4 MiB at 0x10000000, with the partition `storage` at `storage` and the base address
/// `base`.
fn layout(base: &str, storage: &str) -> String {
    format!(
        r#"
[flash]
size = "4 MiB"
alignment = "256 B"
base-address = {base}

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "{storage}"

[[partition]]
name = "storage"
role = "storage"
size = "64 KiB"
"#
    )
}

/// One UF2 block of 256 bytes of `fill` at `address`, of the family `family`, with `flags`.
fn block(flags: u32, address: u32, family: u32, fill: u8) -> Vec<u8> {
    let mut block = Vec::new();
    for word in [0x0A32_4655, 0x9E5D_5157, flags, address, 256, 0, 1, family] {
        block.extend_from_slice(&u32::to_le_bytes(word));
    }
    block.resize(32 + 256, fill);
    block.resize(512 - 4, 0);
    block.extend_from_slice(&0x0AB1_6F30u32.to_le_bytes());
    block
}

fn flash(
    layout: &str,
    path: &str,
    image: Vec<u8>,
) -> (Result<FlashReport, Error>, PicobootSimulator) {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    (flash_on(&simulator, layout, path, image), simulator)
}

fn flash_on(
    simulator: &PicobootSimulator,
    layout: &str,
    path: &str,
    image: Vec<u8>,
) -> Result<FlashReport, Error> {
    flash_board(simulator, "rp2350", layout, path, image)
}

/// Flashes a board whose chip is `chip`.
fn flash_board(
    simulator: &PicobootSimulator,
    chip: &str,
    layout: &str,
    path: &str,
    image: Vec<u8>,
) -> Result<FlashReport, Error> {
    let manifest = MANIFEST.replace("IMAGE", path).replace("rp2350", chip);
    let manifest = Manifest::from_toml(&manifest).unwrap();
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), layout.as_bytes().to_vec());
    files.insert(path.to_string(), image);
    let mut source = MemorySource { files };
    let mut provider = simulator.provider();
    block_on(flash_usb(
        &manifest,
        simulator.device(),
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut (),
        },
        &FlashOptions::default(),
    ))
}

#[test]
fn a_layout_at_another_base_address_is_refused_before_the_device_is_touched() {
    let (result, simulator) = flash(&layout("0", "1 MiB"), "a.bin", vec![1; 300]);
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(
        error.to_string().contains("base-address = 0x10000000"),
        "{error}"
    );
    assert!(simulator.operations().is_empty());
}

#[test]
fn a_partition_in_the_last_sector_of_an_image_is_refused_before_the_first_erase() {
    // The image ends at 0x12c, and `storage` starts at 0x400 in the same sector of 4 KiB.
    let (result, simulator) = flash(&layout("0x1000_0000", "1 KiB"), "a.bin", vec![1; 300]);
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(
        message.contains("\"storage\"") && message.contains("0x0..0x1000"),
        "{message}"
    );
    assert!(simulator.flash().iter().all(|byte| *byte == 0xff));
}

#[test]
fn a_uf2_image_of_the_rp2350_is_flashed_without_its_absolute_block() {
    // picotool puts first a block of the family `absolute` at 0x10ffff00 for the erratum E10,
    // with the extension tag that tells the boot ROM to ignore it.
    let mut file = block(0xa000, 0x10ff_ff00, 0xe48b_ff57, 0xef);
    file[32 + 256..32 + 260].copy_from_slice(&0x9957_e304u32.to_le_bytes());
    file.extend(block(0x2000, 0x1000_0000, 0xe48b_ff59, 0x11));
    file.extend(block(0x2000, 0x1000_0100, 0xe48b_ff59, 0x22));
    let (result, simulator) = flash(&layout("0x1000_0000", "1 MiB"), "a.uf2", file);
    let report = result.unwrap();
    assert!(report.verified);
    let memory = simulator.flash();
    assert!(memory[..0x100].iter().all(|byte| *byte == 0x11));
    assert!(memory[0x100..0x200].iter().all(|byte| *byte == 0x22));
    assert!(memory[0x200..].iter().all(|byte| *byte == 0xff));
    assert!(simulator.application_started());
}

#[test]
fn a_uf2_image_for_two_architectures_is_refused() {
    let mut file = block(0x2000, 0x1000_0000, 0xe48b_ff59, 0x11);
    file.extend(block(0x2000, 0x1010_0000, 0xe48b_ff5a, 0x22));
    let (result, simulator) = flash(&layout("0x1000_0000", "1 MiB"), "a.uf2", file);
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("several RP2350 families"),
        "{error}"
    );
    assert!(simulator.operations().is_empty());
}

#[test]
fn a_uf2_image_of_the_rp2040_is_flashed_and_checked() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let layout = layout("0x1000_0000", "1 MiB").replace("4 MiB", "2 MiB");
    let mut file = block(0x2000, 0x1000_0000, 0xe48b_ff56, 0x11);
    file.extend(block(0x2000, 0x1000_0100, 0xe48b_ff56, 0x22));
    let report = flash_board(&simulator, "rp2040", &layout, "a.uf2", file).unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.chip.chip, "rp2040");
    assert!(simulator.flash()[..0x100].iter().all(|byte| *byte == 0x11));
    assert!(
        simulator.flash()[0x100..0x200]
            .iter()
            .all(|byte| *byte == 0x22)
    );
    assert!(simulator.application_started());
    // The file of an RP2350 is not for this board.
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let file = block(0x2000, 0x1000_0000, 0xe48b_ff59, 0x11);
    let error = flash_board(&simulator, "rp2040", &layout, "a.uf2", file).unwrap_err();
    assert!(matches!(error, Error::ImageRejected { .. }), "{error}");
    assert!(simulator.operations().is_empty());
}

#[test]
fn an_image_for_the_other_chip_is_refused_before_the_first_erase() {
    for (configuration, detected, board) in [
        (PicobootConfiguration::rp2040(), "rp2040", "rp2350"),
        (PicobootConfiguration::rp2350(), "rp2350", "rp2040"),
    ] {
        let simulator = PicobootSimulator::new(configuration);
        simulator.load_flash(0, &[0x55; 4096]);
        let layout = layout("0x1000_0000", "1 MiB");
        let error = flash_board(&simulator, board, &layout, "a.bin", vec![1; 300]).unwrap_err();
        assert!(
            matches!(&error, Error::WrongChip { detected: chip, .. } if chip == detected),
            "{error}"
        );
        assert!(simulator.flash()[..4096].iter().all(|byte| *byte == 0x55));
        // The board goes back to the application that it had.
        assert!(simulator.application_started());
    }
}

#[test]
fn an_rp2350_with_another_usb_identity_is_detected() {
    // The OTP of the chip can give the boot ROM the identity of the maker of the board.
    let simulator =
        PicobootSimulator::new(PicobootConfiguration::rp2350().with_identity(UsbIdentity {
            vendor: 0x1209,
            product: 0x0001,
            serial_number: None,
        }));
    let chip = block_on(detect_picoboot(simulator.device(), &mut ())).unwrap();
    assert_eq!(chip.chip, "rp2350");
    assert_eq!(chip.usb.map(|usb| usb.vendor), Some(0x1209));
    assert!(!simulator.application_started());
}

#[test]
fn a_uf2_image_with_data_beside_it_is_refused() {
    let mut file = block(0x2000, 0x1000_0000, 0xe48b_ff59, 0x11);
    file.extend(block(0x2000, 0x1010_0000, 0xe48b_ff58, 0x22));
    let (result, simulator) = flash(&layout("0x1000_0000", "1 MiB"), "a.uf2", file);
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("family data (0xe48bff58)"),
        "{error}"
    );
    assert!(simulator.operations().is_empty());
    // The data alone is an image of its own.
    let file = block(0x2000, 0x1000_0000, 0xe48b_ff58, 0x22);
    let (result, simulator) = flash(&layout("0x1000_0000", "1 MiB"), "a.uf2", file);
    result.unwrap();
    assert!(simulator.flash()[..0x100].iter().all(|byte| *byte == 0x22));
}

/// A layout of 32 MiB, with the partition `storage` at 16 MiB.
fn large_layout() -> String {
    layout("0x1000_0000", "16 MiB").replace("4 MiB", "32 MiB")
}

#[test]
fn an_image_after_the_limit_of_the_boot_rom_is_refused_before_the_first_erase() {
    let manifest = MANIFEST.replace("application", "storage");
    let manifest = Manifest::from_toml(&manifest.replace("IMAGE", "a.bin")).unwrap();
    let files = [
        ("layout.toml", large_layout().into_bytes()),
        ("a.bin", vec![1; 300]),
    ];
    let files = files.map(|(path, bytes)| (path.to_string(), bytes));
    let mut source = MemorySource {
        files: BTreeMap::from(files),
    };
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let error = block_on(flash_usb(
        &manifest,
        simulator.device(),
        &mut simulator.provider(),
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut (),
        },
        &FlashOptions::default(),
    ))
    .unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(
        message.contains("past 0x1000000") && message.contains("FLASH_DEVINFO"),
        "{message}"
    );
    let erases = |operation: &PicobootOperation| {
        matches!(operation, PicobootOperation::Command { id: 0x03, .. })
    };
    assert!(!simulator.operations().iter().any(erases));
}

#[test]
fn detect_leaves_a_drive_that_takes_files() {
    for (configuration, name) in [
        (PicobootConfiguration::rp2350(), "rp2350"),
        (PicobootConfiguration::rp2040(), "rp2040"),
    ] {
        let simulator = PicobootSimulator::new(configuration);
        let options = FlashOptions::default().backend;
        let mut provider = simulator.provider();
        let detected = [
            block_on(detect_picoboot(simulator.device(), &mut ())),
            block_on(detect_usb(
                simulator.device(),
                &mut provider,
                &options,
                &mut (),
            )),
        ];
        for chip in detected {
            assert_eq!(chip.unwrap().chip, name);
        }
        assert!(simulator.drive_is_writable());
        assert!(!simulator.application_started());
    }
}

#[test]
fn a_second_part_that_the_chip_does_not_permit_ends_with_a_normal_start() {
    // The partition table of the chip permits the first erase of 64 KiB, and not the second one.
    let fault = PicobootFault::FailAfter {
        command: 0x03,
        successes: 1,
        status: 10,
    };
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(fault));
    let layout = layout("0x1000_0000", "1 MiB");
    let error = flash_on(&simulator, &layout, "a.bin", vec![1; 0x1_1000]).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("0x10010000") && message.contains("partition table"),
        "{message}"
    );
    assert_eq!(
        simulator.operations().last(),
        Some(&PicobootOperation::Command {
            id: 0x0a,
            arguments: [0, 500, 0xffff_ffff, 0],
            transfer: 0
        })
    );
}

#[test]
fn a_layout_that_is_larger_than_the_chip_is_refused_before_the_first_erase() {
    // The chip has 512 KiB, and the image of 600 KiB fits the layout only.
    let configuration = PicobootConfiguration::rp2350().with_flash_size(512 * 1024);
    let simulator = PicobootSimulator::new(configuration.clone());
    let old: Vec<u8> = (0..5000).map(|index| (index % 251) as u8).collect();
    simulator.load_flash(0, &old);
    let layout = layout("0x1000_0000", "1 MiB");
    let image = vec![1; 600 * 1024];
    let error = flash_on(&simulator, &layout, "a.bin", image.clone()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(
        message.contains("a flash of 4096 KiB") && message.contains("every 512 KiB"),
        "{message}"
    );
    assert_eq!(simulator.flash()[..5000], old[..]);
    // An erased flash does not show its size: the check of what was written finds the error.
    let simulator = PicobootSimulator::new(configuration);
    let mut image = image;
    image[..4096].fill(2);
    let error = flash_on(&simulator, &layout, "a.bin", image).unwrap_err();
    assert!(matches!(error, Error::ReadBackDiffers { .. }), "{error}");
}
