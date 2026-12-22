//! Tests of the flash of an RP2350 over PICOBOOT, over a simulated device: the checks before the
//! first erase and the UF2 images of the RP2350.

use std::collections::BTreeMap;

use nanoflash::flash::{FlashOptions, FlashReport, Hooks, detect_picoboot, flash_usb};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{MemorySource, PicobootConfiguration, PicobootSimulator};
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
    let manifest = Manifest::from_toml(&MANIFEST.replace("IMAGE", path)).unwrap();
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), layout.as_bytes().to_vec());
    files.insert(path.to_string(), image);
    let mut source = MemorySource { files };
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut provider = simulator.provider();
    let result = block_on(flash_usb(
        &manifest,
        simulator.device(),
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut (),
        },
        &FlashOptions::default(),
    ));
    (result, simulator)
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
