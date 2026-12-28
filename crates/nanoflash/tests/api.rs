//! Compile-time guard of the public paths of the facade.
//!
//! The facade `nanoflash` only re-exports items of the crates behind it. `cargo-semver-checks`
//! does not follow these re-exports, so nothing else detects a removed re-export or a
//! re-export behind a wrong feature. This file imports every public module, type, trait,
//! function and constant that version 0.1.2 exposed, at its path, behind the smallest feature
//! that exposes it. Enum variants, fields and methods are not listed: the semver checks of the
//! crates behind the facade cover them.
//!
//! Add a path when you add a public item to the facade. Never remove a path before a major
//! version. The task `features` of `mise.toml` runs this test with no feature and with each
//! feature alone.

// The imports exist only to check that the paths resolve.
#![allow(unused_imports)]

#[test]
fn public_paths_exist() {}

mod always {
    use nanoflash::layout::{
        EspressifAttributes as _, EspressifValue as _, Flash as _, GrownPartition as _,
        ImageSize as _, Layout as _, LayoutChanges as _, LayoutError as _, LayoutErrors as _,
        LinkerAttributes as _, MbrAttributes as _, MovedPartition as _, ParseError as _,
        Partition as _, PartitionReport as _, Report as _, ResolvedLayout as _,
        ResolvedPartition as _, Role as _, Size as _,
    };
    use nanoflash::manifest::{
        Board as _, EraseTarget as _, Image as _, ImageTarget as _, MAXIMUM_RESET_WAIT as _,
        Manifest as _, ManifestError as _, Protocol as _, ResetSequence as _, ResetStep as _,
    };
    use nanoflash::quantity::{QuantityError as _, format as _, parse as _};
    use nanoflash::transport::{
        Clock as _, ControlRequest as _, DeviceFilter as _, Duration as _, InterfaceFilter as _,
        MAXIMUM_CONTROL_LENGTH as _, PortProvider as _, Recipient as _, RequestKind as _,
        SerialPort as _, Signals as _, TransportError as _, UsbDevice as _, UsbFilter as _,
        UsbIdentity as _, UsbInterface as _, UsbProvider as _, check_control_length as _,
    };
    use nanoflash::{layout as _, manifest as _, quantity as _, transport as _};
}

#[cfg(feature = "table-espressif")]
mod feature_table_espressif {
    use nanoflash::table::espressif as _;
    use nanoflash::table::espressif::{TABLE_SIZE as _, write as _};
}

#[cfg(feature = "table-mbr")]
mod feature_table_mbr {
    use nanoflash::table::mbr as _;
    use nanoflash::table::mbr::{TABLE_SIZE as _, write as _};
}

#[cfg(feature = "table-linker")]
mod feature_table_linker {
    use nanoflash::table::linker as _;
    use nanoflash::table::linker::{
        MemoryRegion as _, memory_regions as _, memory_script as _, rust_constants as _,
    };
}

#[cfg(feature = "flash")]
mod feature_flash {
    use nanoflash::backend::{
        Backend as _, BackendOptions as _, Backends as _, ChipInformation as _, Progress as _,
        ProgressEvent as _, ReadSink as _, Region as _, Segment as _, Stage as _,
        deliver_chunk as _,
    };
    use nanoflash::error::{Error as _, ErrorClass as _};
    use nanoflash::flash::{
        BackendOptions as _, ExpectedPartitionTable as _, FlashOptions as _, FlashReport as _,
        Hooks as _, ImagePlacement as _, ImageSource as _, ImageVerifier as _, IntelHexError as _,
        IntelHexImage as _, Prepared as _, PreparedErase as _, PreparedImage as _, ReadHooks as _,
        ReadOptions as _, ReadRange as _, ReadReport as _, Selection as _, SourceFormat as _,
        Warning as _, WrittenImage as _, decode_intel_hex as _, detect as _, flash as _,
        image_build as _, image_build_for_flash as _, is_elf as _, is_elf_image as _,
        is_intel_hex as _, prepare as _, protocol_for_identity as _, read as _, select as _,
    };
    use nanoflash::{Error as _, ErrorClass as _, backend as _, error as _, flash as _};
}

#[cfg(feature = "espressif")]
mod feature_espressif {
    use nanoflash::espressif as _;
    use nanoflash::espressif::{EspressifBackend as _, EspressifOptions as _};
}

// The stubs add no public path: only the backend uses them.
#[cfg(feature = "espressif-stub")]
mod feature_espressif_stub {
    use nanoflash::espressif::{EspressifBackend as _, EspressifOptions as _};
}

#[cfg(feature = "dfu")]
mod feature_dfu {
    use nanoflash::dfu as _;
    use nanoflash::dfu::{
        Alternate as _, AlternateSelector as _, Attributes as _, DFU_CLASS as _, DFU_SUBCLASS as _,
        DescriptorError as _, DfuBackend as _, DfuInterface as _, DfuOptions as _, Functional as _,
        LayoutError as _, MAXIMUM_ALTERNATES as _, MAXIMUM_INTERFACES as _, MAXIMUM_REGIONS as _,
        MAXIMUM_RUNS as _, MemoryLayout as _, MemoryRegion as _, PROTOCOL_DFU_MODE as _,
        PROTOCOL_RUNTIME as _, Page as _, Run as _, VERSION_DFUSE as _, first_language as _,
        parse_configuration as _, parse_memory_layout as _, parse_string as _, total_length as _,
    };
    use nanoflash::flash::{detect_usb as _, flash_usb as _, read_usb as _};
}

#[cfg(feature = "picoboot")]
mod feature_picoboot {
    use nanoflash::flash::{detect_picoboot as _, detect_usb as _, flash_usb as _, read_usb as _};
    use nanoflash::picoboot::{
        FLASH_BASE as _, MAXIMUM_FLASH as _, PICOBOOT_CLASS as _, PICOBOOT_PROTOCOL as _,
        PICOBOOT_SUBCLASS as _, PicobootBackend as _, SECTOR as _,
    };
}

#[cfg(feature = "stm32-serial")]
mod feature_stm32_serial {
    use nanoflash::stm32_serial::{CHIPS as _, Stm32SerialBackend as _, Stm32SerialOptions as _};
}

#[cfg(feature = "flip")]
mod feature_flip {
    use nanoflash::flash::{detect_flip as _, detect_usb as _, flash_usb as _, read_usb as _};
    use nanoflash::flip::FlipBackend as _;
}

#[cfg(all(feature = "picoboot", feature = "testing"))]
mod feature_picoboot_testing {
    use nanoflash::testing::{
        PicobootConfiguration as _, PicobootDevice as _, PicobootFault as _,
        PicobootOperation as _, PicobootProvider as _, PicobootSimulator as _,
    };
}

#[cfg(feature = "uf2")]
mod feature_uf2 {
    use nanoflash::flash::{
        UF2_FILE_NAME as _, Uf2Options as _, flash_uf2 as _, image_build_uf2 as _,
    };
    use nanoflash::uf2 as _;
    use nanoflash::uf2::{
        Addressing as _, BLOCK_SIZE as _, BootloaderInformation as _, Decoded as _,
        DecodedSegment as _, Family as _, INFORMATION_FILE as _, INFORMATION_LIMIT as _,
        PAYLOAD_SIZE as _, Segment as _, Uf2Error as _, Volume as _, VolumeProvider as _,
        decode as _, encode as _, families as _, family_for_chip as _, family_for_identifier as _,
        is_uf2 as _,
    };
}

#[cfg(all(feature = "uf2", feature = "native"))]
mod feature_uf2_native {
    use nanoflash::native::{NativeVolume as _, NativeVolumeProvider as _};
}

#[cfg(all(feature = "dfu", feature = "testing"))]
mod feature_dfu_testing {
    use nanoflash::testing::{
        AlternateSetting as _, DfuConfiguration as _, DfuSimulator as _, Fault as _,
        MemoryMap as _, Operation as _, PageRun as _, SimulatedDevice as _, SimulatedProvider as _,
        Target as _,
    };
}

#[cfg(all(feature = "uf2", feature = "testing"))]
mod feature_uf2_testing {
    use nanoflash::testing::{FakeVolume as _, FakeVolumeProvider as _};
}

#[cfg(feature = "samba")]
mod feature_samba {
    use nanoflash::samba as _;
    use nanoflash::samba::{SambaBackend as _, SambaOptions as _, crc16 as _};
}

#[cfg(feature = "avr")]
mod feature_avr {
    use nanoflash::avr as _;
    use nanoflash::avr::{AvrBackend as _, AvrOptions as _, CHIPS as _, Chip as _};
}

#[cfg(feature = "elf")]
mod feature_elf {
    use nanoflash::flash::{
        ApplicationImageRequest as _, ElfError as _, ElfImage as _, ElfSegment as _,
        ElfWindow as _, decode_elf as _, is_avr_elf as _, validate_elf as _,
    };
}

#[cfg(feature = "testing")]
mod feature_testing {
    use nanoflash::testing as _;
    use nanoflash::testing::{
        Entry as _, Event as _, HostToken as _, OpenFailure as _, RecordingPort as _,
        RecordingProvider as _, ReplayPort as _, ReplayProvider as _, Transcript as _,
        TranscriptError as _, UsbEntry as _, UsbEvent as _, UsbRecordingDevice as _,
        UsbRecordingProvider as _, UsbReplayDevice as _, UsbReplayProvider as _,
        UsbTranscript as _, record as _, record_usb as _, replay as _, replay_usb as _,
    };
}

#[cfg(feature = "native")]
mod feature_native {
    use nanoflash::native as _;
    use nanoflash::native::{
        NativePortProvider as _, NativeSerialPort as _, PortInformation as _, SystemClock as _,
        list_ports as _,
    };
}

#[cfg(feature = "build")]
mod feature_build {
    use nanoflash::build as _;
    use nanoflash::build::{Build as _, BuildError as _, generate as _, generate_into as _};
}

#[cfg(feature = "cargo")]
mod feature_cargo {
    use nanoflash::cargo as _;
    use nanoflash::cargo::{
        PackageBoard as _, PackageError as _, find_manifest as _, layout_of as _,
        manifest_from as _, manifest_from_environment as _, package_manifest as _, read_board as _,
        workspace_root as _,
    };
}

#[cfg(feature = "native-usb")]
mod feature_native_usb {
    use nanoflash::native_usb as _;
    use nanoflash::native_usb::{
        NativeUsbDevice as _, NativeUsbProvider as _, UsbDeviceInformation as _, list_devices as _,
    };
}

#[cfg(feature = "session")]
mod feature_session {
    use nanoflash::session as _;
    use nanoflash::session::{
        DEFAULT_BUFFER_LIMIT as _, EXCERPT_LIMIT as _, Error as _, MAXIMUM_BUFFER_LIMIT as _,
        MINIMUM_BUFFER_LIMIT as _, Match as _, Pattern as _, Receiver as _, Session as _,
        SessionOptions as _,
    };
}

#[cfg(all(feature = "session", feature = "testing"))]
mod feature_session_testing {
    use nanoflash::testing::{TimedPort as _, VirtualClock as _};
}

#[cfg(feature = "web")]
mod feature_web {
    use nanoflash::web as _;
    use nanoflash::web::{
        BrowserClock as _, WebPortProvider as _, WebSerialPort as _, close_port as _,
    };
}

#[cfg(feature = "web-usb")]
mod feature_web_usb {
    use nanoflash::web_usb as _;
    use nanoflash::web_usb::{WebUsbDevice as _, WebUsbProvider as _, close_device as _};
}

#[cfg(any(
    feature = "table-espressif",
    feature = "table-mbr",
    feature = "table-linker"
))]
mod any_table {
    use nanoflash::table as _;
    use nanoflash::table::TableError as _;
}

#[cfg(all(feature = "testing", feature = "flash"))]
mod testing_with_flash {
    use nanoflash::testing::MemorySource as _;
}
