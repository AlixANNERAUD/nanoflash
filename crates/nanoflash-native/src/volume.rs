//! The drives of UF2 bootloaders on the host, as directories.
//!
//! A UF2 bootloader shows a FAT drive with the file `INFO_UF2.TXT`. The operating system mounts
//! it: nanoflash reads and writes files in the directory of the mount. It does not mount drives.
//! On Linux a desktop mounts a drive that appears; on a machine without one, `udisksctl mount -b
//! /dev/sdX` does it.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::string::{String, ToString};
use std::time::Instant;
use std::vec::Vec;

use nanoflash_layout::transport::Duration;
use nanoflash_uf2::{INFORMATION_FILE, Uf2Error, Volume, VolumeProvider};

/// How often the provider looks for a drive that has not appeared yet.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The time between the two reads that decide that a drive is gone.
const RECHECK_DELAY: Duration = Duration::from_millis(100);

/// How many bytes one write call hands to the drive: the progress is reported after each one.
const CHUNK: usize = 64 * 1024;

fn failure(context: &str, path: &Path, error: &std::io::Error) -> Uf2Error {
    Uf2Error::Volume {
        message: format!("{context} {}: {error}", path.display()),
    }
}

/// The file of `directory` whose name is `name`, without regard to the case of the letters (FAT
/// does not keep the case that was written).
fn find_file(directory: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(name)
        })
        .map(|entry| entry.path())
}

/// A UF2 drive that the system mounted at a directory.
#[derive(Debug, Clone)]
pub struct NativeVolume {
    directory: PathBuf,
}

impl NativeVolume {
    /// The drive that is mounted at `directory`.
    pub fn new(directory: impl Into<PathBuf>) -> NativeVolume {
        NativeVolume {
            directory: directory.into(),
        }
    }

    /// The directory of the mount.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

impl Volume for NativeVolume {
    fn name(&self) -> String {
        self.directory.display().to_string()
    }

    async fn read_file(&mut self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Uf2Error> {
        let Some(path) = find_file(&self.directory, name) else {
            return Ok(None);
        };
        let file = fs::File::open(&path).map_err(|error| failure("cannot open", &path, &error))?;
        let mut bytes = Vec::new();
        file.take(u64::try_from(limit).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)
            .map_err(|error| failure("cannot read", &path, &error))?;
        Ok(Some(bytes))
    }

    async fn write_file(
        &mut self,
        name: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
    ) -> Result<(), Uf2Error> {
        let path = self.directory.join(name);
        let mut file =
            fs::File::create(&path).map_err(|error| failure("cannot create", &path, &error))?;
        let mut done = 0usize;
        for chunk in bytes.chunks(CHUNK) {
            file.write_all(chunk)
                .map_err(|error| failure("cannot write", &path, &error))?;
            done = done.saturating_add(chunk.len());
            progress(done);
        }
        // The bootloader restarts when it has the last block, and the device can leave during the
        // flush: the caller looks at `is_present` when this fails.
        file.sync_all().map_err(|error| Uf2Error::Flush {
            message: failure("cannot flush", &path, &error).to_string(),
        })
    }

    async fn is_present(&mut self) -> bool {
        // One failed directory read is not enough: a read can fail for a moment while the system
        // updates the mount. The drive is gone when two reads, a short time apart, both fail.
        if find_file(&self.directory, INFORMATION_FILE).is_some() {
            return true;
        }
        std::thread::sleep(RECHECK_DELAY);
        find_file(&self.directory, INFORMATION_FILE).is_some()
    }

    async fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Finds UF2 drives among the mounts of the host.
///
/// By default the provider looks at the places where the system mounts drives: the FAT mounts of
/// `/proc/self/mounts` on Linux, `/Volumes` on macOS, and the drive letters on Windows. A
/// directory given with [`NativeVolumeProvider::at`] is the only place that it looks at.
///
/// Limits:
///
/// - The provider trusts the mount table of the system. A mount that stays after the device left
///   (a stale mount) has no `INFO_UF2.TXT` to read, so it is not a drive. A read of a stale
///   mount can still block for as long as the system takes to fail it.
/// - On Windows the provider tries every drive letter, and the standard library does not tell the
///   type of a drive. A drive letter of a network share or of a disconnected drive can block
///   the search for as long as Windows takes to answer.
/// - The provider mounts nothing: on a system that does not mount the drive by itself, mount it
///   and give its directory with [`NativeVolumeProvider::at`].
#[derive(Debug, Clone, Default)]
pub struct NativeVolumeProvider {
    directory: Option<PathBuf>,
}

impl NativeVolumeProvider {
    /// A provider that looks at the mounts of the system.
    pub fn new() -> NativeVolumeProvider {
        NativeVolumeProvider::default()
    }

    /// A provider that looks at `directory` only: the mount of a drive that the user chose.
    pub fn at(directory: impl Into<PathBuf>) -> NativeVolumeProvider {
        NativeVolumeProvider {
            directory: Some(directory.into()),
        }
    }

    /// The directories of the mounts that hold a file `INFO_UF2.TXT`.
    fn present(&self) -> Vec<PathBuf> {
        let candidates = match &self.directory {
            Some(directory) => vec![directory.clone()],
            None => mounts(),
        };
        candidates
            .into_iter()
            .filter(|directory| find_file(directory, INFORMATION_FILE).is_some())
            .collect()
    }
}

impl VolumeProvider for NativeVolumeProvider {
    type Volume = NativeVolume;

    async fn find(&mut self, timeout: Duration) -> Result<NativeVolume, Uf2Error> {
        // A timeout too large for the clock means no deadline.
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let mut found = self.present();
            if found.len() > 1 {
                return Err(Uf2Error::SeveralVolumes {
                    names: found
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect(),
                });
            }
            if let Some(directory) = found.pop() {
                return Ok(NativeVolume::new(directory));
            }
            let pause = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(Uf2Error::NoVolume {
                            waited_milliseconds: u64::try_from(timeout.as_millis())
                                .unwrap_or(u64::MAX),
                        });
                    }
                    POLL_INTERVAL.min(deadline - now)
                }
                None => POLL_INTERVAL,
            };
            std::thread::sleep(pause);
        }
    }
}

/// The text of a mount point in `/proc/self/mounts`: a space is written `\040`, a tab `\011`, a
/// newline `\012` and a backslash `\134`.
fn unescape_mount_point(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut raw: Vec<u8> = Vec::with_capacity(bytes.len());
    while let Some(&byte) = bytes.get(index) {
        let octal = bytes.get(index + 1..index + 4).and_then(|digits| {
            if byte == b'\\' && digits.iter().all(|digit| (b'0'..=b'7').contains(digit)) {
                let value = digits
                    .iter()
                    .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
                u8::try_from(value).ok()
            } else {
                None
            }
        });
        match octal {
            Some(value) => {
                raw.push(value);
                index += 4;
            }
            None => {
                raw.push(byte);
                index += 1;
            }
        }
    }
    result.push_str(&String::from_utf8_lossy(&raw));
    result
}

/// The mount points of FAT file systems in the text of `/proc/self/mounts`. A UF2 drive is FAT.
fn fat_mounts(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mount_point = fields.next()?;
            let kind = fields.next()?;
            matches!(kind, "vfat" | "msdos" | "exfat" | "fat")
                .then(|| PathBuf::from(unescape_mount_point(mount_point)))
        })
        .collect()
}

/// The directories where the system mounts drives that may be UF2 drives.
fn mounts() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        fs::read_to_string("/proc/self/mounts")
            .map(|text| fat_mounts(&text))
            .unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        fs::read_dir("/Volumes")
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect()
            })
            .unwrap_or_default()
    } else if cfg!(windows) {
        (b'A'..=b'Z')
            .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
            .collect()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollster::block_on;

    /// A new empty directory, not under `/tmp`, which is a file system in memory on some hosts.
    fn scratch() -> tempfile::TempDir {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/volume-tests");
        fs::create_dir_all(&parent).unwrap();
        tempfile::tempdir_in(parent).unwrap()
    }

    fn drive(information: &str) -> tempfile::TempDir {
        let directory = scratch();
        fs::write(directory.path().join("Info_Uf2.txt"), information).unwrap();
        directory
    }

    #[test]
    fn the_mounts_of_fat_file_systems_are_kept() {
        let text = "/dev/sda1 / ext4 rw 0 0\n/dev/sdb1 /media/user/RPI-RP2 vfat rw,nosuid 0 0\n/dev/sdc1 /media/user/My\\040Board vfat rw 0 0\ntmpfs /run tmpfs rw 0 0\n";
        assert_eq!(
            fat_mounts(text),
            [
                PathBuf::from("/media/user/RPI-RP2"),
                PathBuf::from("/media/user/My Board")
            ]
        );
    }

    #[test]
    fn a_file_is_found_without_regard_to_its_case() {
        let directory = drive("UF2 Bootloader v3.0\n");
        let mut volume = NativeVolume::new(directory.path());
        let bytes = block_on(volume.read_file(INFORMATION_FILE, 4096))
            .unwrap()
            .unwrap();
        assert_eq!(bytes, b"UF2 Bootloader v3.0\n");
        assert_eq!(block_on(volume.read_file("MISSING.TXT", 4096)), Ok(None));
        let limited = block_on(volume.read_file(INFORMATION_FILE, 3))
            .unwrap()
            .unwrap();
        assert_eq!(limited, b"UF2");
    }

    #[test]
    fn a_file_is_written_in_chunks_with_progress() {
        let directory = drive("x");
        let mut volume = NativeVolume::new(directory.path());
        let bytes = vec![7u8; CHUNK * 2 + 10];
        let mut steps = Vec::new();
        block_on(volume.write_file("NANOFLASH.UF2", &bytes, &mut |done| steps.push(done))).unwrap();
        assert_eq!(steps, [CHUNK, 2 * CHUNK, 2 * CHUNK + 10]);
        assert_eq!(
            fs::read(directory.path().join("NANOFLASH.UF2")).unwrap(),
            bytes
        );
    }

    #[test]
    fn a_drive_that_leaves_is_not_present() {
        let directory = drive("x");
        let mut volume = NativeVolume::new(directory.path());
        assert!(block_on(volume.is_present()));
        fs::remove_file(directory.path().join("Info_Uf2.txt")).unwrap();
        assert!(!block_on(volume.is_present()));
        let path = directory.path().to_path_buf();
        drop(directory);
        let mut gone = NativeVolume::new(path);
        assert!(!block_on(gone.is_present()));
    }

    #[test]
    fn a_provider_finds_the_directory_it_is_given() {
        let directory = drive("x");
        let mut provider = NativeVolumeProvider::at(directory.path());
        let volume = block_on(provider.find(Duration::from_millis(500))).unwrap();
        assert_eq!(volume.directory(), directory.path());
    }

    #[test]
    fn a_provider_waits_and_then_says_how_long() {
        let directory = scratch();
        let mut provider = NativeVolumeProvider::at(directory.path());
        let error = block_on(provider.find(Duration::from_millis(300))).unwrap_err();
        assert_eq!(
            error,
            Uf2Error::NoVolume {
                waited_milliseconds: 300
            }
        );
    }

    #[test]
    fn a_drive_that_appears_while_the_provider_waits_is_found() {
        let directory = scratch();
        let path = directory.path().to_path_buf();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            fs::write(path.join("INFO_UF2.TXT"), "x").unwrap();
        });
        let mut provider = NativeVolumeProvider::at(directory.path());
        let found = block_on(provider.find(Duration::from_secs(5)));
        writer.join().unwrap();
        assert!(found.is_ok());
    }
}
