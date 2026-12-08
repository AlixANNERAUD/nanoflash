// Written by hardware/stub/update.sh from esp-flasher-stub v1.4.1: do not edit.

//! The flasher stubs of esp-flasher-stub v1.4.1 (Apache-2.0 OR MIT), from
//! https://github.com/espressif/esp-flasher-stub/releases/tag/v1.4.1. `stub/README.md` gives
//! the digests and the licence.

use super::{Segment, Stub};
use crate::Chip;

/// The stub of `chip`; `None` for the ESP32-P4, which stays on the ROM loader.
pub(crate) fn for_chip(chip: Chip) -> Option<Stub<'static>> {
    match chip {
        Chip::Esp32 => Some(Stub {
            entry: 0x400A_902C,
            text: Segment {
                address: 0x400A_8000,
                bytes: include_bytes!("../../stub/esp32.text.bin"),
            },
            data: Segment {
                address: 0x3FFD_ED6C,
                bytes: include_bytes!("../../stub/esp32.data.bin"),
            },
        }),
        Chip::Esp32S2 => Some(Stub {
            entry: 0x4002_90A4,
            text: Segment {
                address: 0x4002_8000,
                bytes: include_bytes!("../../stub/esp32-s2.text.bin"),
            },
            data: Segment {
                address: 0x3FFE_2DC4,
                bytes: include_bytes!("../../stub/esp32-s2.data.bin"),
            },
        }),
        Chip::Esp32S3 => Some(Stub {
            entry: 0x4037_95A8,
            text: Segment {
                address: 0x4037_8000,
                bytes: include_bytes!("../../stub/esp32-s3.text.bin"),
            },
            data: Segment {
                address: 0x3FCB_2DC4,
                bytes: include_bytes!("../../stub/esp32-s3.data.bin"),
            },
        }),
        Chip::Esp32C2 => Some(Stub {
            entry: 0x4038_0F90,
            text: Segment {
                address: 0x4038_0000,
                bytes: include_bytes!("../../stub/esp32-c2.text.bin"),
            },
            data: Segment {
                address: 0x3FCB_6D70,
                bytes: include_bytes!("../../stub/esp32-c2.data.bin"),
            },
        }),
        Chip::Esp32C3 => Some(Stub {
            entry: 0x4038_0E9A,
            text: Segment {
                address: 0x4038_0000,
                bytes: include_bytes!("../../stub/esp32-c3.text.bin"),
            },
            data: Segment {
                address: 0x3FC9_6D6C,
                bytes: include_bytes!("../../stub/esp32-c3.data.bin"),
            },
        }),
        Chip::Esp32C5 => Some(Stub {
            entry: 0x4080_1610,
            text: Segment {
                address: 0x4080_0000,
                bytes: include_bytes!("../../stub/esp32-c5.text.bin"),
            },
            data: Segment {
                address: 0x4085_2F0C,
                bytes: include_bytes!("../../stub/esp32-c5.data.bin"),
            },
        }),
        Chip::Esp32C6 => Some(Stub {
            entry: 0x4080_127C,
            text: Segment {
                address: 0x4080_0000,
                bytes: include_bytes!("../../stub/esp32-c6.text.bin"),
            },
            data: Segment {
                address: 0x4085_2F0C,
                bytes: include_bytes!("../../stub/esp32-c6.data.bin"),
            },
        }),
        Chip::Esp32H2 => Some(Stub {
            entry: 0x4080_0E92,
            text: Segment {
                address: 0x4080_0000,
                bytes: include_bytes!("../../stub/esp32-h2.text.bin"),
            },
            data: Segment {
                address: 0x4084_2D68,
                bytes: include_bytes!("../../stub/esp32-h2.data.bin"),
            },
        }),
        Chip::Esp32P4 => None,
    }
}
