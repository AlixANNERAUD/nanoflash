//! A UF2 drive in memory, to test the flash code without a board.
//!
//! The drive behaves as a bootloader does: it has the file `INFO_UF2.TXT`, it accepts a file, and
//! it goes away when it has the file, because the board restarts. The settings change that for the
//! failures that a real drive shows.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use nanoflash_layout::transport::Duration;
use nanoflash_uf2::{INFORMATION_FILE, Uf2Error, Volume, VolumeProvider};

/// How many bytes the drive takes between two calls of the progress function.
const CHUNK: usize = 64 * 1024;

struct State {
    name: String,
    /// The files, by name in uppercase: FAT does not care about the case.
    files: BTreeMap<String, Vec<u8>>,
    present: bool,
    leaves_after_write: bool,
    failure: Option<String>,
    error_when_leaving: bool,
    leaves_before_write: bool,
    leaves_during_write: bool,
    flush_fails: bool,
    slept: Duration,
}

/// A UF2 drive in memory. Clones share the same drive, so that a test can look at it after the
/// code that it tests had it.
#[derive(Clone)]
pub struct FakeVolume {
    state: Rc<RefCell<State>>,
}

impl FakeVolume {
    /// A drive named `name` whose file `INFO_UF2.TXT` has the text `information`.
    pub fn new(name: &str, information: &str) -> FakeVolume {
        let mut files = BTreeMap::new();
        files.insert(
            INFORMATION_FILE.to_ascii_uppercase(),
            information.as_bytes().to_vec(),
        );
        FakeVolume {
            state: Rc::new(RefCell::new(State {
                name: name.to_string(),
                files,
                present: true,
                leaves_after_write: true,
                failure: None,
                error_when_leaving: false,
                leaves_before_write: false,
                leaves_during_write: false,
                flush_fails: false,
                slept: Duration::ZERO,
            })),
        }
    }

    /// The drive stays when it has a file: a bootloader that does not restart.
    #[must_use]
    pub fn stays(self) -> FakeVolume {
        self.state.borrow_mut().leaves_after_write = false;
        self
    }

    /// A write fails with `message` while the drive is there.
    #[must_use]
    pub fn fails_with(self, message: &str) -> FakeVolume {
        self.state.borrow_mut().failure = Some(message.to_string());
        self
    }

    /// The drive goes away when the write starts, before it has any byte (a reset or an unplug
    /// between the search and the copy): the file cannot be created.
    #[must_use]
    pub fn leaves_before_the_write(self) -> FakeVolume {
        self.state.borrow_mut().leaves_before_write = true;
        self
    }

    /// The drive goes away after it has taken the first chunk of the file, so that the file is
    /// not complete, and the write fails.
    #[must_use]
    pub fn leaves_during_the_write(self) -> FakeVolume {
        self.state.borrow_mut().leaves_during_write = true;
        self
    }

    /// The flush fails and the drive stays: the file is on the drive, and the bootloader did not
    /// restart, so nothing shows that it took the file.
    #[must_use]
    pub fn flush_fails_and_it_stays(self) -> FakeVolume {
        self.state.borrow_mut().flush_fails = true;
        self
    }

    /// The write reports a flush error when the drive goes away: Linux does this when the device
    /// leaves during the flush of the file. The file is complete.
    #[must_use]
    pub fn fails_when_it_leaves(self) -> FakeVolume {
        self.state.borrow_mut().error_when_leaving = true;
        self
    }

    /// The content of the file `name`, as the drive has it.
    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        let state = self.state.borrow();
        state.files.get(&name.to_ascii_uppercase()).cloned()
    }

    /// Whether the drive went away.
    pub fn is_gone(&self) -> bool {
        !self.state.borrow().present
    }

    /// The sum of the durations that the code waited on this drive. The drive does not wait.
    pub fn slept(&self) -> Duration {
        self.state.borrow().slept
    }
}

impl Volume for FakeVolume {
    fn name(&self) -> String {
        self.state.borrow().name.clone()
    }

    async fn read_file(&mut self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Uf2Error> {
        let state = self.state.borrow();
        if !state.present {
            return Err(gone());
        }
        Ok(state.files.get(&name.to_ascii_uppercase()).map(|bytes| {
            let end = bytes.len().min(limit);
            bytes.get(..end).unwrap_or_default().to_vec()
        }))
    }

    async fn write_file(
        &mut self,
        name: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
    ) -> Result<(), Uf2Error> {
        let mut state = self.state.borrow_mut();
        if !state.present {
            return Err(gone());
        }
        if let Some(message) = &state.failure {
            return Err(Uf2Error::Volume {
                message: message.clone(),
            });
        }
        if state.leaves_before_write {
            state.present = false;
            return Err(Uf2Error::Volume {
                message: "cannot create the file: input/output error".to_string(),
            });
        }
        if state.leaves_during_write {
            state.present = false;
            progress(bytes.len().min(CHUNK));
            return Err(Uf2Error::Volume {
                message: "cannot write the file: input/output error".to_string(),
            });
        }
        for done in (CHUNK..bytes.len()).step_by(CHUNK) {
            progress(done);
        }
        progress(bytes.len());
        state
            .files
            .insert(name.to_ascii_uppercase(), bytes.to_vec());
        if state.flush_fails {
            return Err(Uf2Error::Flush {
                message: "input/output error".to_string(),
            });
        }
        if state.leaves_after_write {
            state.present = false;
            if state.error_when_leaving {
                return Err(Uf2Error::Flush {
                    message: "input/output error".to_string(),
                });
            }
        }
        Ok(())
    }

    async fn is_present(&mut self) -> bool {
        self.state.borrow().present
    }

    async fn sleep(&mut self, duration: Duration) {
        let mut state = self.state.borrow_mut();
        state.slept = state.slept.saturating_add(duration);
    }
}

fn gone() -> Uf2Error {
    Uf2Error::Volume {
        message: "the volume is gone".to_string(),
    }
}

/// Finds the drives that it was given, as a provider of a host does.
#[derive(Default)]
pub struct FakeVolumeProvider {
    volumes: Vec<FakeVolume>,
    timeouts: Vec<Duration>,
}

impl FakeVolumeProvider {
    /// A provider that finds `volumes`: none, one, or several (which is an error).
    pub fn new(volumes: Vec<FakeVolume>) -> FakeVolumeProvider {
        FakeVolumeProvider {
            volumes,
            timeouts: Vec::new(),
        }
    }

    /// The timeouts of the searches so far.
    pub fn timeouts(&self) -> &[Duration] {
        &self.timeouts
    }
}

impl VolumeProvider for FakeVolumeProvider {
    type Volume = FakeVolume;

    async fn find(&mut self, timeout: Duration) -> Result<FakeVolume, Uf2Error> {
        self.timeouts.push(timeout);
        match self.volumes.as_slice() {
            [] => Err(Uf2Error::NoVolume {
                waited_milliseconds: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            }),
            [only] => Ok(only.clone()),
            several => Err(Uf2Error::SeveralVolumes {
                names: several.iter().map(Volume::name).collect(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFORMATION: &str = "UF2 Bootloader\nBoard-ID: RPI-RP2\n";

    #[test]
    fn names_ignore_the_case_and_reads_are_cut() {
        let mut volume = FakeVolume::new("pico", INFORMATION);
        let text = pollster::block_on(volume.read_file("info_uf2.txt", 8)).unwrap();
        assert_eq!(text.as_deref(), Some(&INFORMATION.as_bytes()[..8]));
        assert_eq!(
            pollster::block_on(volume.read_file("CURRENT.UF2", 8)).unwrap(),
            None
        );
    }

    #[test]
    fn a_drive_goes_away_when_it_has_the_file() {
        let mut volume = FakeVolume::new("pico", INFORMATION);
        let mut reported = Vec::new();
        let bytes = alloc::vec![7u8; 3 * CHUNK + 5];
        pollster::block_on(volume.write_file("firmware.uf2", &bytes, &mut |done| {
            reported.push(done);
        }))
        .unwrap();
        assert_eq!(reported, [CHUNK, 2 * CHUNK, 3 * CHUNK, 3 * CHUNK + 5]);
        assert_eq!(volume.file("FIRMWARE.UF2"), Some(bytes));
        assert!(volume.is_gone());
        assert!(!pollster::block_on(volume.is_present()));
        assert!(pollster::block_on(volume.write_file("x", &[], &mut |_| {})).is_err());
        pollster::block_on(volume.sleep(Duration::from_millis(250)));
        pollster::block_on(volume.sleep(Duration::from_millis(250)));
        assert_eq!(volume.slept(), Duration::from_millis(500));
    }

    #[test]
    fn the_settings_make_the_failures_of_a_real_drive() {
        let mut stays = FakeVolume::new("a", INFORMATION).stays();
        pollster::block_on(stays.write_file("x.uf2", b"1", &mut |_| {})).unwrap();
        assert!(!stays.is_gone());
        let mut fails = FakeVolume::new("b", INFORMATION).fails_with("read-only file system");
        let error = pollster::block_on(fails.write_file("x.uf2", b"1", &mut |_| {})).unwrap_err();
        assert_eq!(error.to_string(), "read-only file system");
        assert_eq!(fails.file("x.uf2"), None);
        let mut leaves = FakeVolume::new("c", INFORMATION).fails_when_it_leaves();
        assert!(pollster::block_on(leaves.write_file("x.uf2", b"1", &mut |_| {})).is_err());
        assert!(leaves.is_gone());
        assert_eq!(leaves.file("x.uf2"), Some(b"1".to_vec()));
        let mut before = FakeVolume::new("d", INFORMATION).leaves_before_the_write();
        let error = pollster::block_on(before.write_file("x.uf2", b"1", &mut |_| {})).unwrap_err();
        assert!(matches!(error, Uf2Error::Volume { .. }));
        assert!(before.is_gone());
        assert_eq!(before.file("x.uf2"), None);
        let mut during = FakeVolume::new("e", INFORMATION).leaves_during_the_write();
        let error = pollster::block_on(during.write_file("x.uf2", b"1", &mut |_| {})).unwrap_err();
        assert!(matches!(error, Uf2Error::Volume { .. }));
        assert!(during.is_gone());
        assert_eq!(during.file("x.uf2"), None);
        let mut flush = FakeVolume::new("f", INFORMATION).flush_fails_and_it_stays();
        let error = pollster::block_on(flush.write_file("x.uf2", b"1", &mut |_| {})).unwrap_err();
        assert!(matches!(error, Uf2Error::Flush { .. }));
        assert!(!flush.is_gone());
    }

    #[test]
    fn the_provider_finds_one_drive_only() {
        let timeout = Duration::from_secs(2);
        let mut none = FakeVolumeProvider::new(Vec::new());
        assert_eq!(
            pollster::block_on(none.find(timeout)).err(),
            Some(Uf2Error::NoVolume {
                waited_milliseconds: 2000
            })
        );
        assert_eq!(none.timeouts(), [timeout]);
        let mut one = FakeVolumeProvider::new(alloc::vec![FakeVolume::new("pico", INFORMATION)]);
        assert_eq!(
            pollster::block_on(one.find(timeout)).unwrap().name(),
            "pico"
        );
        let mut two = FakeVolumeProvider::new(alloc::vec![
            FakeVolume::new("a", INFORMATION),
            FakeVolume::new("b", INFORMATION)
        ]);
        assert_eq!(
            pollster::block_on(two.find(timeout)).err(),
            Some(Uf2Error::SeveralVolumes {
                names: alloc::vec!["a".to_string(), "b".to_string()]
            })
        );
    }
}
