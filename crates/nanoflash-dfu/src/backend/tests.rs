use super::*;
use alloc::string::ToString;
use alloc::vec;
use nanoflash_backend::backend::{ChipInformation, Progress, Segment};
use nanoflash_layout::transport::{
    ControlRequest, Duration, UsbDevice, UsbFilter, UsbIdentity, UsbProvider,
};
use nanoflash_testing::{
    AlternateSetting, DfuConfiguration, DfuSimulator, Fault, MemoryMap, Operation, PageRun,
};
use pollster::block_on;

fn filter(vendor: u16, product: u16) -> DeviceFilter {
    DeviceFilter {
        vendor,
        product: Some(product),
        serial_number: None,
    }
}

/// Connects a backend to `simulator`; returns what `connect` says and the messages.
fn connect(
    simulator: &DfuSimulator,
    reset: Option<ResetSequence>,
    options: DfuOptions,
) -> (Result<ChipInformation, Error>, Vec<String>) {
    let mut provider = simulator.provider();
    let mut backend = DfuBackend::new(simulator.device(), &mut provider, reset, options).unwrap();
    let mut messages: Vec<String> = Vec::new();
    let mut progress = Messages(&mut messages);
    let result = block_on(backend.connect(&mut progress));
    (result, messages)
}

struct Messages<'a>(&'a mut Vec<String>);

impl Progress for Messages<'_> {
    fn report(&mut self, _event: nanoflash_backend::backend::ProgressEvent) {}

    fn message(&mut self, text: &str) {
        self.0.push(text.to_string());
    }
}

fn message(error: &Error) -> String {
    error.to_string()
}

fn run(count: u32, size: u32, attributes: u8) -> PageRun {
    PageRun {
        count,
        size,
        attributes,
    }
}

/// A DfuSe device with one memory at 0x08000000.
fn with_flash(runs: Vec<PageRun>) -> DfuSimulator {
    DfuSimulator::new(flash_configuration(runs))
}

fn flash_configuration(runs: Vec<PageRun>) -> DfuConfiguration {
    let mut configuration = DfuConfiguration::stm32f411();
    configuration.alternates = vec![AlternateSetting::for_memory(
        "Internal Flash",
        MemoryMap {
            address: 0x0800_0000,
            runs,
        },
    )];
    configuration
}

#[test]
fn connects_to_a_dfuse_device_in_the_dfu_mode() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let (result, messages) = connect(&simulator, None, DfuOptions::default());
    let information = result.unwrap();
    assert_eq!(information.protocol, Protocol::Dfu);
    assert_eq!(information.chip, "stm32");
    assert_eq!(information.flash_size, Some(0x8_0000));
    assert_eq!(information.writable_from, None);
    assert_eq!(information.writable_to, None);
    assert!(!information.erases_to_end);
    let usb = information.usb.unwrap();
    assert_eq!((usb.vendor, usb.product), (0x0483, 0xdf11));
    assert!(messages.is_empty());
    assert!(simulator.operations().contains(&Operation::Select {
        interface: 0,
        alternate: 0
    }));
}

#[test]
fn refuses_an_atmega16u2_in_flip_mode() {
    let mut configuration = DfuConfiguration::stm32f411();
    configuration.dfu_identity = UsbIdentity {
        vendor: 0x03eb,
        product: 0x2fef,
        serial_number: None,
    };
    let simulator = DfuSimulator::new(configuration);
    let (result, _) = connect(&simulator, None, DfuOptions::default());
    let error = result.unwrap_err();
    assert_eq!(error.class(), nanoflash_backend::error::ErrorClass::Input);
    let text = error.to_string();
    assert!(text.contains("03eb:2fef"), "{text}");
    assert!(text.contains("protocol flip"), "{text}");
    assert!(simulator.operations().is_empty());
}

#[test]
fn refuses_an_atmega16u2_that_appears_after_detaching_the_application() {
    let mut configuration = DfuConfiguration::dfu_1_1().in_runtime_mode();
    configuration.dfu_identity = UsbIdentity {
        vendor: 0x03eb,
        product: 0x2fef,
        serial_number: None,
    };
    let simulator = DfuSimulator::new(configuration);
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x03eb, 0x2fef)],
        ..DfuOptions::default()
    };
    let (result, _) = connect(&simulator, None, options);
    let error = result.unwrap_err();
    assert_eq!(error.class(), nanoflash_backend::error::ErrorClass::Input);
    let text = error.to_string();
    assert!(text.contains("03eb:2fef"), "{text}");
    assert!(text.contains("protocol flip"), "{text}");
    assert!(
        simulator
            .operations()
            .contains(&Operation::Detach { timeout: 1000 })
    );
}

#[test]
fn reports_the_chip_of_the_manifest() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let options = DfuOptions {
        expected_chip: Some("stm32f411".into()),
        ..DfuOptions::default()
    };
    let (result, _) = connect(&simulator, None, options);
    assert_eq!(result.unwrap().chip, "stm32f411");
}

#[test]
fn selects_an_alternate_setting_by_number_and_by_name() {
    for (selector, alternate, size) in [
        (AlternateSelector::Setting(1), 1, 16),
        (AlternateSelector::Name("option".into()), 1, 16),
        (AlternateSelector::Name("OTP".into()), 2, 512 + 16),
    ] {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let options = DfuOptions {
            alternate: Some(selector.clone()),
            ..DfuOptions::default()
        };
        let (result, _) = connect(&simulator, None, options);
        assert_eq!(result.unwrap().flash_size, Some(size), "{selector:?}");
        assert!(simulator.operations().contains(&Operation::Select {
            interface: 0,
            alternate
        }));
    }
}

#[test]
fn refuses_an_alternate_setting_that_is_not_there_or_not_one() {
    for (selector, expected) in [
        (AlternateSelector::Setting(9), "no alternate setting 9"),
        (
            AlternateSelector::Name("zzz".into()),
            "no alternate setting has \"zzz\"",
        ),
        // Every name of the device has a "t".
        (
            AlternateSelector::Name("t".into()),
            "more than one alternate setting",
        ),
    ] {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let options = DfuOptions {
            alternate: Some(selector),
            ..DfuOptions::default()
        };
        let error = connect(&simulator, None, options).0.unwrap_err();
        assert!(message(&error).contains(expected), "{error}");
        // The message lists what the device has.
        assert!(message(&error).contains("Internal Flash"), "{error}");
    }
}

#[test]
fn the_base_address_picks_the_region_and_must_be_its_start() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let options = DfuOptions {
        base_address: Some(0x0800_0000),
        ..DfuOptions::default()
    };
    assert!(connect(&simulator, None, options).0.is_ok());
    let options = DfuOptions {
        base_address: Some(0x0800_4000),
        ..DfuOptions::default()
    };
    let error = connect(&simulator, None, options).0.unwrap_err();
    assert!(
        message(&error).contains("starts at 0x8004000 in the layout"),
        "{error}"
    );
    assert!(message(&error).contains("starts at 0x8000000"), "{error}");
    let options = DfuOptions {
        base_address: Some(0x2000_0000),
        ..DfuOptions::default()
    };
    let error = connect(&simulator, None, options).0.unwrap_err();
    assert!(message(&error).contains("no alternate setting is a flash at 0x20000000"));
}

#[test]
fn reports_the_pages_that_the_host_cannot_write() {
    // Two pages that the host only reads, then pages that it writes, then a page that it reads.
    let simulator = with_flash(vec![
        run(2, 0x4000, 1),
        run(4, 0x4000, 7),
        run(1, 0x4000, 1),
    ]);
    let information = connect(&simulator, None, DfuOptions::default()).0.unwrap();
    assert_eq!(information.flash_size, Some(0x1_C000));
    assert_eq!(information.writable_from, Some(0x8000));
    assert_eq!(information.writable_to, Some(0x18000));
    let simulator = with_flash(vec![run(2, 0x4000, 1)]);
    let error = connect(&simulator, None, DfuOptions::default())
        .0
        .unwrap_err();
    assert!(message(&error).contains("no page"), "{error}");
}

#[test]
fn refuses_a_layout_string_that_is_not_valid() {
    let mut configuration = DfuConfiguration::stm32f411();
    configuration.alternates = vec![AlternateSetting::named(
        "@Internal Flash /0x08000000/zz*016Kg",
    )];
    let simulator = DfuSimulator::new(configuration);
    let error = connect(&simulator, None, DfuOptions::default())
        .0
        .unwrap_err();
    assert!(
        message(&error).contains("no alternate setting is a flash"),
        "{error}"
    );
    let options = DfuOptions {
        alternate: Some(AlternateSelector::Setting(0)),
        ..DfuOptions::default()
    };
    let error = connect(&simulator, None, options).0.unwrap_err();
    assert!(
        message(&error).contains("layout string of the alternate setting 0"),
        "{error}"
    );
    assert!(
        message(&error).contains("number that is not valid"),
        "{error}"
    );
}

#[test]
fn refuses_a_device_that_takes_no_download() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().with_attributes(0x0a));
    let error = connect(&simulator, None, DfuOptions::default())
        .0
        .unwrap_err();
    assert!(
        message(&error).contains("does not accept a download"),
        "{error}"
    );
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().with_transfer_size(0));
    let error = connect(&simulator, None, DfuOptions::default())
        .0
        .unwrap_err();
    assert!(message(&error).contains("transfer size of 0"), "{error}");
}

#[test]
fn connects_to_a_dfu_1_1_device() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let information = connect(&simulator, None, DfuOptions::default()).0.unwrap();
    assert_eq!(information.chip, "dfu");
    assert_eq!(information.flash_size, None);
    assert_eq!(information.writable_from, None);
    assert_eq!(information.writable_to, None);
}

#[test]
fn detaches_an_application_that_detaches_itself() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let (result, messages) = connect(&simulator, Some(ResetSequence::DfuDetach), options);
    assert_eq!(result.unwrap().protocol, Protocol::Dfu);
    // The device lists 255 ms, which is under the limit.
    assert!(
        simulator
            .operations()
            .contains(&Operation::Detach { timeout: 255 })
    );
    // `bitWillDetach`: the host does not reset the bus.
    assert!(!simulator.operations().contains(&Operation::Reset));
    assert!(simulator.is_in_dfu_mode());
    assert_eq!(messages.len(), 1);
}

#[test]
fn a_base_address_that_no_flash_holds_names_the_one_to_set() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let options = DfuOptions {
        base_address: Some(0),
        ..DfuOptions::default()
    };
    let error = connect(&simulator, Some(ResetSequence::None), options)
        .0
        .unwrap_err();
    let text = message(&error);
    assert!(
        text.contains("no alternate setting is a flash at 0x0"),
        "{text}"
    );
    assert!(
        text.contains("\"base-address\" in the layout to 0x8000000"),
        "{text}"
    );
}

#[test]
fn a_detached_device_that_the_options_do_not_suit_is_sent_back_to_its_application() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
    let options = DfuOptions {
        base_address: Some(0),
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let (result, messages) = connect(&simulator, Some(ResetSequence::DfuDetach), options);
    assert!(message(&result.unwrap_err()).contains("base-address"));
    assert!(simulator.application_started());
    // Only the detach is told: the start of the application worked.
    assert_eq!(messages.len(), 1, "{messages:?}");
}

/// A DFU 1.1 application that detaches itself (`bitWillDetach`) and is not manifestation tolerant.
fn detaching_application() -> DfuConfiguration {
    DfuConfiguration::dfu_1_1()
        .in_runtime_mode()
        .with_attributes(0x0b)
}

fn missing_setting() -> DfuOptions {
    DfuOptions {
        alternate: Some(AlternateSelector::Setting(9)),
        bootloader_devices: vec![filter(0x1209, 0x0002)],
        ..DfuOptions::default()
    }
}

#[test]
fn a_dfu_1_1_device_that_detaches_itself_gets_the_bus_reset_when_connect_fails() {
    // Before a download the device does not detach by itself: it waits for a bus reset.
    let simulator = DfuSimulator::new(detaching_application());
    let (result, messages) = connect(&simulator, None, missing_setting());
    assert!(message(&result.unwrap_err()).contains("no alternate setting 9"));
    let resets = simulator
        .operations()
        .iter()
        .filter(|operation| **operation == Operation::Reset)
        .count();
    // The simulator keeps a device that gets a bus reset without a download in its bootloader,
    // so only the request is checked.
    assert_eq!(resets, 1);
    assert_eq!(messages.len(), 1, "{messages:?}");
}

#[test]
fn a_host_that_cannot_reset_the_bus_is_asked_to_unplug_the_board_when_connect_fails() {
    let simulator = DfuSimulator::new(detaching_application().without_reset());
    let (result, messages) = connect(&simulator, None, missing_setting());
    assert!(message(&result.unwrap_err()).contains("no alternate setting 9"));
    assert!(
        messages
            .iter()
            .any(|text| text.contains("unplug the board and plug it in again")),
        "{messages:?}"
    );
}

#[test]
fn a_device_that_was_in_the_dfu_mode_stays_there_when_the_options_do_not_suit_it() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let options = DfuOptions {
        base_address: Some(0),
        ..DfuOptions::default()
    };
    assert!(
        connect(&simulator, Some(ResetSequence::None), options)
            .0
            .is_err()
    );
    assert!(!simulator.application_started());
}

#[test]
fn a_failed_start_of_the_application_is_a_message_and_the_first_error_stays() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::Stall { request: 1 }),
    );
    let options = DfuOptions {
        base_address: Some(0),
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let (result, messages) = connect(&simulator, Some(ResetSequence::DfuDetach), options);
    assert!(message(&result.unwrap_err()).contains("base-address"));
    assert!(
        messages
            .iter()
            .any(|text| text.contains("could not start the application")),
        "{messages:?}"
    );
}

#[test]
fn resets_the_bus_after_a_detach_when_the_device_does_not_detach_itself() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().in_runtime_mode());
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x1209, 0x0002)],
        ..DfuOptions::default()
    };
    let result = connect(&simulator, None, options).0;
    assert!(result.is_ok(), "{result:?}");
    let operations = simulator.operations();
    assert!(operations.contains(&Operation::Detach { timeout: 1000 }));
    assert!(operations.contains(&Operation::Reset));
    assert!(simulator.is_in_dfu_mode());
}

#[test]
fn a_device_that_resets_while_it_takes_the_detach_is_not_an_error() {
    // `bitWillDetach`: the device leaves the bus before the host sees the end of the request.
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::DetachDropsDevice),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let result = connect(&simulator, Some(ResetSequence::DfuDetach), options).0;
    assert!(result.is_ok(), "{result:?}");
    assert!(simulator.is_in_dfu_mode());
}

#[test]
fn a_stall_of_the_detach_is_an_error() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::Stall { request: 0 }),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, Some(ResetSequence::DfuDetach), options)
        .0
        .unwrap_err();
    assert!(message(&error).contains("DFU_DETACH"), "{error}");
}

/// A device that refuses `DFU_DETACH` with `error`, as a host does that cannot send it.
struct RefusesDetach<D>(D, TransportError);

impl<D: UsbDevice> UsbDevice for RefusesDetach<D> {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.0.control_in(request, buffer, timeout).await
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        if request.request == 0 {
            return Err(self.1.clone());
        }
        self.0.control_out(request, data, timeout).await
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        self.0.select_interface(interface, alternate).await
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        self.0.reset().await
    }

    async fn sleep(&mut self, duration: Duration) {
        self.0.sleep(duration).await;
    }

    fn identity(&self) -> UsbIdentity {
        self.0.identity()
    }
}

struct RefusesDetachProvider<P>(P, TransportError);

impl<P: UsbProvider> UsbProvider for RefusesDetachProvider<P> {
    type Device = RefusesDetach<P::Device>;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        timeout: Duration,
    ) -> Result<Self::Device, TransportError> {
        let device = self.0.open(filter, timeout).await?;
        Ok(RefusesDetach(device, self.1.clone()))
    }
}

#[test]
fn a_detach_that_the_host_cannot_send_is_an_error_even_with_bit_will_detach() {
    // `Io` is what a device that resets while it takes the request gives, and the backend waits
    // for the DFU device then. `Unsupported` is not that: the request never left the host.
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
    let refusal = TransportError::Unsupported {
        message: "no claimed interface".to_string(),
    };
    let mut provider = RefusesDetachProvider(simulator.provider(), refusal.clone());
    let device = RefusesDetach(simulator.device(), refusal);
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let mut backend = DfuBackend::new(
        device,
        &mut provider,
        Some(ResetSequence::DfuDetach),
        options,
    )
    .unwrap();
    let mut messages: Vec<String> = Vec::new();
    let error = block_on(backend.connect(&mut Messages(&mut messages))).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Transport {
                error: TransportError::Unsupported { .. },
                ..
            }
        ),
        "{error:?}"
    );
    assert!(message(&error).contains("DFU_DETACH"), "{error}");
}

#[test]
fn refuses_to_detach_when_another_device_is_in_the_dfu_mode() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::OtherDeviceInDfuMode),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, Some(ResetSequence::DfuDetach), options)
        .0
        .unwrap_err();
    assert!(message(&error).contains("0483:df11"), "{error}");
    assert!(
        message(&error).contains("in the DFU mode already"),
        "{error}"
    );
    // The backend asks before it detaches.
    assert!(
        !simulator
            .operations()
            .iter()
            .any(|operation| matches!(operation, Operation::Detach { .. }))
    );
}

#[test]
fn an_open_that_fails_once_does_not_end_the_wait_for_the_dfu_device() {
    // A device that appeared and has no permission yet: the next open works. This holds with
    // one filter and with two.
    for filters in [
        vec![filter(0x0483, 0xdf11)],
        vec![filter(0x0483, 0xdf12), filter(0x0483, 0xdf11)],
    ] {
        let simulator = DfuSimulator::new(
            DfuConfiguration::stm32f411()
                .in_runtime_mode()
                .with_fault(Fault::OpenFails(1)),
        );
        let options = DfuOptions {
            bootloader_devices: filters,
            ..DfuOptions::default()
        };
        let result = connect(&simulator, Some(ResetSequence::DfuDetach), options).0;
        assert!(result.is_ok(), "{result:?}");
    }
}

#[test]
fn an_open_that_always_fails_gives_its_error_at_the_end() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::OpenFails(1000)),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, Some(ResetSequence::DfuDetach), options)
        .0
        .unwrap_err();
    assert!(message(&error).contains("permission denied"), "{error}");
}

#[test]
fn waits_for_any_of_the_bootloader_devices() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf12), filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let result = connect(&simulator, Some(ResetSequence::DfuDetach), options).0;
    assert!(result.is_ok(), "{result:?}");
    // None of them appears: the message names both.
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::NeverReappears),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf12), filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, Some(ResetSequence::DfuDetach), options)
        .0
        .unwrap_err();
    assert!(message(&error).contains("0483:df12"), "{error}");
    assert!(message(&error).contains("0483:df11"), "{error}");
}

#[test]
fn limits_the_detach_timeout_that_the_device_lists() {
    let mut configuration = DfuConfiguration::dfu_1_1().in_runtime_mode();
    configuration.detach_timeout = 60_000;
    let simulator = DfuSimulator::new(configuration);
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x1209, 0x0002)],
        ..DfuOptions::default()
    };
    assert!(connect(&simulator, None, options).0.is_ok());
    assert!(
        simulator
            .operations()
            .contains(&Operation::Detach { timeout: 1000 })
    );
}

#[test]
fn waits_for_the_vendor_and_the_product_of_the_application_by_default() {
    // The simulated application and its DFU mode have different products: without
    // "bootloader-devices" the backend does not find the DFU mode and says what it waited for.
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().in_runtime_mode());
    let error = connect(&simulator, None, DfuOptions::default())
        .0
        .unwrap_err();
    assert!(message(&error).contains("1209:0001"), "{error}");
    assert!(message(&error).contains("bootloader-devices"), "{error}");
}

#[test]
fn a_host_that_cannot_reset_the_bus_asks_for_the_dfu_mode_by_hand() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .in_runtime_mode()
            .without_reset(),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x1209, 0x0002)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, None, options).0.unwrap_err();
    assert!(message(&error).contains("cannot send it"), "{error}");
    assert!(message(&error).contains("by hand"), "{error}");
    // One detach, no loop.
    let detaches = simulator
        .operations()
        .into_iter()
        .filter(|operation| matches!(operation, Operation::Detach { .. }))
        .count();
    assert_eq!(detaches, 1);
}

#[test]
fn a_device_that_does_not_appear_gives_an_error_with_the_time_waited() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_fault(Fault::NeverReappears),
    );
    let options = DfuOptions {
        bootloader_devices: vec![filter(0x0483, 0xdf11)],
        ..DfuOptions::default()
    };
    let error = connect(&simulator, None, options).0.unwrap_err();
    assert!(
        message(&error).contains("within 10 s after DFU_DETACH"),
        "{error}"
    );
}

#[test]
fn the_reset_none_does_not_detach() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
    let error = connect(&simulator, Some(ResetSequence::None), DfuOptions::default())
        .0
        .unwrap_err();
    assert!(
        message(&error).contains("put it in the DFU mode"),
        "{error}"
    );
    assert!(simulator.operations().is_empty());
    // A device in the DFU mode needs no detach, whatever the reset.
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let result = connect(
        &simulator,
        Some(ResetSequence::DfuDetach),
        DfuOptions::default(),
    )
    .0;
    assert!(result.is_ok());
    assert!(!simulator.operations().contains(&Operation::Reset));
}

#[test]
fn refuses_the_reset_sequences_that_do_not_apply() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    for reset in [ResetSequence::Touch1200, ResetSequence::Uf2Touch1200] {
        let mut provider = simulator.provider();
        let result = DfuBackend::new(
            simulator.device(),
            &mut provider,
            Some(reset),
            DfuOptions::default(),
        );
        assert!(matches!(
            result,
            Err(Error::UnsupportedReset {
                protocol: Protocol::Dfu,
                ..
            })
        ));
    }
}
/// A connected backend over `simulator`.
fn connected<'p>(
    simulator: &DfuSimulator,
    provider: &'p mut nanoflash_testing::SimulatedProvider,
) -> DfuBackend<'p, nanoflash_testing::SimulatedProvider> {
    let mut backend =
        DfuBackend::new(simulator.device(), provider, None, DfuOptions::default()).unwrap();
    block_on(backend.connect(&mut ())).unwrap();
    backend
}

fn segment<'a>(label: &'a str, offset: u64, data: &'a [u8]) -> Segment<'a> {
    Segment {
        label,
        offset,
        data,
    }
}

mod download;
mod erase;
mod plan;
mod upload;
mod write;
