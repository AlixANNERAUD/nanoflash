//! The Espressif application image of an ELF file, built with espflash.
//!
//! The bootloader of an Espressif chip boots application images, not ELF files. The library has
//! no code for that format, so the command line uses `image_format` of espflash (without its
//! serial port code). This is the only place where espflash is used.

use esp_idf_part::{AppType, Flags, Partition, PartitionTable, SubType, Type};
use espflash::flasher::{FlashData, FlashSettings, FlashSize};
use espflash::image_format::idf::IdfBootloaderFormat;
use espflash::target::Chip;
use nanoflash::flash::ApplicationImageRequest;
use std::cell::Cell;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Once;

// espflash indexes the ELF file in places and can panic on a malformed one. The code below turns
// such a panic into an error. It needs unwinding.
#[cfg(panic = "abort")]
compile_error!("nanoflash-cli needs panic = \"unwind\": it catches the panics of espflash");

/// The name of the application partition in the table written for espflash.
const PARTITION_NAME: &str = "factory";

/// The flash size that is assumed when the board has no layout.
const DEFAULT_FLASH_SIZE: u64 = 0x40_0000;

/// The offset of the partition table in the flash that ESP-IDF uses.
const PARTITION_TABLE_OFFSET: u32 = 0x8000;

thread_local! {
    /// Whether this thread is inside a call to espflash that [`guarded`] watches.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

static HOOK: Once = Once::new();

/// Runs `body` and turns a panic into `None`, without a message on the standard error stream.
///
/// The panic hook is global. It is installed once, and it hides only the panics of threads that
/// are inside `guarded`. Other threads, such as parallel tests, keep the previous hook. The
/// defmt decoder of the monitor uses this function too.
pub(crate) fn guarded<T>(body: impl FnOnce() -> T) -> Option<T> {
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |information| {
            if !GUARDED.with(Cell::get) {
                previous(information);
            }
        }));
    });
    GUARDED.with(|flag| flag.set(true));
    let result = panic::catch_unwind(AssertUnwindSafe(body));
    GUARDED.with(|flag| flag.set(false));
    result.ok()
}

/// The flash size as espflash names it, or `None` for a size it does not know.
fn flash_size(size: u64) -> Option<FlashSize> {
    Some(match size {
        0x4_0000 => FlashSize::_256Kb,
        0x8_0000 => FlashSize::_512Kb,
        0x10_0000 => FlashSize::_1Mb,
        0x20_0000 => FlashSize::_2Mb,
        0x40_0000 => FlashSize::_4Mb,
        0x80_0000 => FlashSize::_8Mb,
        0x100_0000 => FlashSize::_16Mb,
        0x200_0000 => FlashSize::_32Mb,
        0x400_0000 => FlashSize::_64Mb,
        0x800_0000 => FlashSize::_128Mb,
        0x1000_0000 => FlashSize::_256Mb,
        _ => return None,
    })
}

/// Builds the application image of `request.elf`. Temporary files go to `scratch`.
pub fn build(request: &ApplicationImageRequest<'_>, scratch: &Path) -> Result<Vec<u8>, String> {
    let name: String = request
        .chip
        .chars()
        .filter(|character| !matches!(character, '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect();
    let chip: Chip = name
        .parse()
        .map_err(|_| format!("espflash does not know the chip \"{}\"", request.chip))?;
    let size = match request.flash_size {
        Some(bytes) => Some(flash_size(bytes).ok_or_else(|| {
            format!("the flash size 0x{bytes:x} of the layout is not one espflash knows")
        })?),
        None => None,
    };
    let offset = u32::try_from(request.offset).map_err(|_| {
        format!(
            "the offset 0x{:x} of the application is beyond what espflash handles",
            request.offset
        )
    })?;
    let partition_size = match request.partition_size {
        Some(bytes) => bytes,
        None => request
            .flash_size
            .unwrap_or(DEFAULT_FLASH_SIZE)
            .checked_sub(request.offset)
            .ok_or_else(|| {
                format!(
                    "the offset 0x{:x} of the application is beyond the flash",
                    request.offset
                )
            })?,
    };
    let partition_size = u32::try_from(partition_size).map_err(|_| {
        format!("the partition size 0x{partition_size:x} is beyond what espflash handles")
    })?;

    let table = PartitionTable::new(vec![Partition::new(
        PARTITION_NAME,
        Type::App,
        SubType::App(AppType::Factory),
        offset,
        partition_size,
        Flags::empty(),
    )]);
    let table = table
        .to_bin()
        .map_err(|error| format!("espflash: the partition table is not valid: {error}"))?;
    let mut file = tempfile::Builder::new()
        .prefix("nanoflash-partitions")
        .tempfile_in(scratch)
        .map_err(|error| {
            format!(
                "cannot write a temporary file in {}: {error}",
                scratch.display()
            )
        })?;
    file.write_all(&table)
        .and_then(|()| file.flush())
        .map_err(|error| format!("cannot write {}: {error}", file.path().display()))?;

    let data = FlashData::new(
        FlashSettings::new(None, size, None),
        0,
        None,
        chip,
        chip.default_xtal_frequency(),
    );
    let malformed = || {
        "espflash could not read the ELF file; it is malformed or not an ESP-IDF application"
            .to_string()
    };
    let built = guarded(|| {
        IdfBootloaderFormat::new(
            request.elf,
            &data,
            Some(file.path()),
            None,
            Some(PARTITION_TABLE_OFFSET),
            Some(PARTITION_NAME),
        )
        .map(|format| {
            format
                .ota_segments()
                .next()
                .map(|segment| segment.data.into_owned())
        })
    })
    .ok_or_else(malformed)?
    .map_err(|error| format!("espflash: {error}"))?;
    built.ok_or_else(malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::path::PathBuf;

    fn fixture() -> Vec<u8> {
        fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../nanoflash/tests/images/esp32s3-application.elf"),
        )
        .expect("the fixture exists")
    }

    /// A scratch directory under `target`, one for each test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-scratch")
                .join(format!("espressif-image-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).expect("the scratch directory can be created");
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn request<'a>(
        elf: &'a [u8],
        chip: &'a str,
        partition_size: u64,
        flash_size: Option<u64>,
    ) -> ApplicationImageRequest<'a> {
        ApplicationImageRequest {
            path: "application.elf",
            elf,
            chip,
            offset: 0x10000,
            partition: Some("application"),
            partition_size: Some(partition_size),
            flash_size,
        }
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn builds_an_esp32s3_application() {
        let scratch = Scratch::new("builds");
        let elf = fixture();
        let image = build(
            &request(&elf, "esp32-s3", 0x10_0000, Some(0x80_0000)),
            &scratch.0,
        )
        .expect("the image builds");
        assert_eq!(image[0], 0xE9);
        let count = usize::from(image[1]);
        assert!(count >= 4, "{count} segments");
        assert_eq!(image[4..8], 0x4037_8000u32.to_le_bytes());

        // The header takes 24 bytes. Every segment has an 8-byte header.
        let mut position = 24;
        let mut checksum = 0xEFu8;
        let mut checked = 0;
        for _ in 0..count {
            let address = word(&image, position);
            let length = word(&image, position + 4) as usize;
            let data = position + 8;
            // Flash data (`.flash.rodata`) and code (`.flash.text`) of the ESP32-S3.
            if (0x3C00_0000..0x3E00_0000).contains(&address)
                || (0x4200_0000..0x4400_0000).contains(&address)
            {
                assert_eq!(
                    data % 0x10000,
                    address as usize % 0x10000,
                    "segment at 0x{address:x}"
                );
                checked += 1;
            }
            for byte in &image[data..data + length] {
                checksum ^= byte;
            }
            position = data + length;
        }
        assert!(checked >= 2, "only {checked} flash segments were checked");
        // The checksum is the last byte of the 16-byte block that follows the segments.
        let checksum_position = (position + 1).next_multiple_of(16) - 1;
        assert_eq!(image[checksum_position], checksum);
        // The digest of everything before it ends the image.
        let end = image.len();
        assert_eq!(end, checksum_position + 1 + 32);
        let digest = Sha256::digest(&image[..end - 32]);
        assert_eq!(image[end - 32..], digest[..]);
    }

    #[test]
    fn unknown_chips_and_sizes_are_refused() {
        let scratch = Scratch::new("refused");
        let elf = fixture();
        let error = build(
            &request(&elf, "nrf52840", 0x10_0000, Some(0x80_0000)),
            &scratch.0,
        )
        .unwrap_err();
        assert!(
            error.contains("does not know the chip \"nrf52840\""),
            "{error}"
        );
        let error = build(
            &request(&elf, "esp32-s3", 0x10_0000, Some(0x30_0000)),
            &scratch.0,
        )
        .unwrap_err();
        assert!(error.contains("0x300000"), "{error}");
    }

    #[test]
    fn too_large_for_its_partition() {
        let scratch = Scratch::new("large");
        let elf = fixture();
        let result = build(
            &request(&elf, "esp32-s3", 0x1000, Some(0x80_0000)),
            &scratch.0,
        );
        let error = result.unwrap_err();
        assert!(error.contains("too big"), "{error}");
    }

    #[test]
    fn scratch_is_left_clean() {
        let scratch = Scratch::new("clean");
        let elf = fixture();
        build(
            &request(&elf, "esp32-s3", 0x10_0000, Some(0x80_0000)),
            &scratch.0,
        )
        .expect("the image builds");
        let _ = build(&request(&elf, "nrf52840", 0x10_0000, None), &scratch.0);
        let _ = build(
            &request(&elf, "esp32-s3", 0x1000, Some(0x80_0000)),
            &scratch.0,
        );
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    }

    /// The fixture with its `.dram0.data` section renamed `.flash.appdesc`. The address of that
    /// section is in no flash segment, and espflash panics on it.
    fn fixture_with_a_misplaced_application_descriptor() -> Vec<u8> {
        let file = fixture();
        let u16_at = |at: usize| usize::from(u16::from_le_bytes([file[at], file[at + 1]]));
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let table = u32_at(0x20) as usize;
        let count = u16_at(0x30);
        let names = u16_at(0x32);
        let header = |index: usize| table + 40 * index;
        assert_eq!(
            table + 40 * count,
            file.len(),
            "the section table ends the file"
        );
        let name = b".flash.appdesc\0";
        let names_offset = u32_at(header(names) + 16) as usize;
        let names_size = u32_at(header(names) + 20);
        assert_eq!(
            names_offset + names_size as usize,
            table,
            "the names end the table's start"
        );

        // The new name goes after the section names; the table moves behind it.
        let mut changed = file[..table].to_vec();
        changed.extend_from_slice(name);
        while !changed.len().is_multiple_of(4) {
            changed.push(0);
        }
        let new_table = changed.len();
        changed.extend_from_slice(&file[table..]);
        changed[0x20..0x24].copy_from_slice(&(new_table as u32).to_le_bytes());
        let grown = names_size + name.len() as u32;
        let names_header = new_table + 40 * names;
        changed[names_header + 20..names_header + 24].copy_from_slice(&grown.to_le_bytes());
        // Section 4 is `.dram0.data`.
        let renamed = new_table + 40 * 4;
        changed[renamed..renamed + 4].copy_from_slice(&names_size.to_le_bytes());
        changed
    }

    #[test]
    fn guarded_turns_a_panic_into_none() {
        assert_eq!(guarded(|| 1), Some(1));
        assert_eq!(guarded(|| -> u8 { panic!("test") }), None);
        // The flag is reset, so the next call still works.
        assert_eq!(guarded(|| 2), Some(2));
    }

    #[test]
    fn an_application_descriptor_outside_the_flash_is_refused_not_a_panic() {
        let scratch = Scratch::new("descriptor");
        let elf = fixture_with_a_misplaced_application_descriptor();
        let error = build(
            &request(&elf, "esp32-s3", 0x10_0000, Some(0x80_0000)),
            &scratch.0,
        )
        .unwrap_err();
        assert!(
            error.contains("malformed or not an ESP-IDF application"),
            "{error}"
        );
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    }

    proptest! {
        #[test]
        fn malformed_elf_files_never_panic(
            index in any::<usize>(),
            value in any::<u8>(),
            truncate in any::<usize>(),
        ) {
            let scratch = Scratch::new("property");
            let mut file = fixture();
            let length = file.len();
            file[index % length] = value;
            file.truncate(truncate % (length + 1));
            let _ = build(
                &request(&file, "esp32-s3", 0x10_0000, Some(0x80_0000)),
                &scratch.0,
            );
        }
    }
}
