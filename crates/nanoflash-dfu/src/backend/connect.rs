//! Connecting: the detach of an application, the choice of the alternate setting and the memory
//! that the session writes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::backend::{ChipInformation, Progress};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::{
    DeviceFilter, Duration, InterfaceFilter, TransportError, UsbDevice, UsbFilter, UsbIdentity,
    UsbProvider,
};

use super::dfuse::set_pointer;
use super::download::leave;
use super::{
    AlternateSelector, DEFAULT_FLASH_ADDRESS, DETACH_LIMIT, DfuBackend, Memory, REAPPEAR_TIMEOUT,
    REOPEN_STEP, Session, contains_ignoring_case, input_error,
};
use crate::descriptor::{DFU_CLASS, DFU_SUBCLASS, DfuInterface, PROTOCOL_DFU_MODE};
use crate::fetch::{buffer_for, read_interfaces, read_language, read_name};
use crate::layout::{LayoutError, MemoryLayout, MemoryRegion, parse_memory_layout};
use crate::request::{detach, device_error, download, get_status, to_idle, transport_error};

/// Refuses an ATmega16U2 in FLIP mode, which shares the DFU interface protocol with an STM32 in
/// the DFU mode.
fn refuse_flip(identity: &UsbIdentity) -> Result<(), Error> {
    if (identity.vendor, identity.product) != (0x03eb, 0x2fef) {
        return Ok(());
    }
    Err(input_error(format!(
        "the USB device {:04x}:{:04x} is an ATmega16U2 in FLIP DFU mode: it speaks the protocol flip, not dfu; set protocol = \"flip\" in the board manifest",
        identity.vendor, identity.product
    )))
}

/// One alternate setting with its name and, on a DfuSe device, its memory layout.
struct Candidate {
    setting: u8,
    name: Option<String>,
    /// `None` on a DFU 1.1 device.
    layout: Option<Result<MemoryLayout, LayoutError>>,
}

impl Candidate {
    fn describe(&self) -> String {
        match &self.name {
            Some(name) => format!("{} \"{name}\"", self.setting),
            None => format!("{}", self.setting),
        }
    }
}

/// The alternate settings for a message: `0 "Internal Flash", 1 "Option Bytes"`.
fn list(candidates: &[Candidate]) -> String {
    let mut text = String::new();
    for (index, candidate) in candidates.iter().enumerate() {
        if index > 0 {
            text.push_str(", ");
        }
        text.push_str(&candidate.describe());
    }
    text
}

impl<P: UsbProvider> DfuBackend<'_, P> {
    /// Brings the device to the DFU mode, picks the alternate setting and reads the memory. An
    /// application with a DFU run-time interface gets `DFU_DETACH`, then a bus reset when it does
    /// not detach by itself, and the backend waits for the device in the DFU mode. An ATmega16U2
    /// in FLIP mode (`03eb:2fef`) is refused with an error that names the protocol `flip`.
    pub async fn connect(&mut self, progress: &mut dyn Progress) -> Result<ChipInformation, Error> {
        self.session = None;
        refuse_flip(&self.device()?.identity())?;
        let mut interfaces = read_interfaces(self.device()?).await?;
        let mut detached = false;
        if !interfaces.iter().any(DfuInterface::is_dfu_mode) {
            let runtime = interfaces
                .iter()
                .find(|interface| interface.is_runtime())
                .cloned()
                .ok_or_else(|| device_error("the device has no DFU interface".into()))?;
            if self.reset == Some(ResetSequence::None) {
                return Err(device_error(
                    "the device runs its application, and the reset of the board is none: put it in the DFU mode"
                        .into(),
                ));
            }
            progress.message("the device runs its application: detaching it into the DFU mode");
            self.detach_application(&runtime).await?;
            detached = true;
            refuse_flip(&self.device()?.identity())?;
            interfaces = read_interfaces(self.device()?).await?;
        }
        let interface = interfaces
            .into_iter()
            .find(DfuInterface::is_dfu_mode)
            .ok_or_else(|| {
                device_error("the device has no DFU interface in the DFU mode".into())
            })?;
        let functional = interface.functional;
        if !functional.can_download() {
            return Err(device_error("the device does not accept a download".into()));
        }
        if functional.transfer_size == 0 {
            return Err(device_error(
                "the device has a transfer size of 0 bytes".into(),
            ));
        }
        let candidates = self.read_candidates(&interface).await?;
        let picked = self.pick(&candidates, functional.is_dfuse());
        let (chosen, memory) = match picked {
            Ok(picked) => picked,
            Err(error) => {
                // The device is in the DFU mode because this call put it there: the options do
                // not suit it, and it would stay in the bootloader. Try to start its application.
                if detached {
                    self.abandon(&interface, &candidates, progress).await;
                }
                return Err(error);
            }
        };
        let device = self.device()?;
        device
            .select_interface(interface.number, chosen.setting)
            .await
            .map_err(|error| transport_error(error, "selecting the alternate setting"))?;
        to_idle(device, interface.number).await?;
        let usb = Some(device.identity());
        let chip = self
            .options
            .expected_chip
            .clone()
            .unwrap_or_else(|| String::from(if memory.is_some() { "stm32" } else { "dfu" }));
        let (flash_size, writable_from, writable_to) = match &memory {
            Some(memory) => {
                let start = memory.region.address;
                let size = memory.region.size();
                let from = memory.writable_from.saturating_sub(start);
                let to = memory.writable_to.saturating_sub(start);
                (
                    Some(size),
                    (from > 0).then_some(from),
                    (to < size).then_some(to),
                )
            }
            None => (None, None, None),
        };
        self.session = Some(Session {
            interface: interface.number,
            functional,
            memory,
            blank: Default::default(),
            detached,
            downloaded: false,
        });
        Ok(ChipInformation {
            protocol: Protocol::Dfu,
            chip,
            flash_size,
            secure_download_mode: false,
            usb,
            writable_from,
            writable_to,
            erases_to_end: false,
        })
    }

    /// The alternate setting that the options pick and its memory.
    fn pick<'a>(
        &self,
        candidates: &'a [Candidate],
        dfuse: bool,
    ) -> Result<(&'a Candidate, Option<Memory>), Error> {
        let chosen = self.choose(candidates, dfuse)?;
        let memory = match &chosen.layout {
            Some(Ok(layout)) => Some(self.memory(chosen, layout)?),
            Some(Err(error)) => {
                return Err(device_error(format!(
                    "the layout string of the alternate setting {} {error}",
                    chosen.describe()
                )));
            }
            None => None,
        };
        Ok((chosen, memory))
    }

    /// Tries to start the application of a device that `connect` detached and cannot use. The
    /// attempt is bounded, as every request is, and its failure is a message: the error of
    /// `connect` is the one to fix.
    async fn abandon(
        &mut self,
        interface: &DfuInterface,
        candidates: &[Candidate],
        progress: &mut dyn Progress,
    ) {
        if let Err(error) = self.start_application(interface, candidates).await {
            progress.message(&format!(
                "could not start the application of the device: {error}; unplug the board or press its reset button"
            ));
        }
    }

    /// Leaves the DFU mode without a session: a DfuSe device gets the address pointer at the
    /// start of its first memory, then a download of no bytes. A DFU 1.1 device gets the bus reset
    /// of `leave`.
    async fn start_application(
        &mut self,
        interface: &DfuInterface,
        candidates: &[Candidate],
    ) -> Result<(), Error> {
        // The memory named `Flash`, as `choose` looks for it, without the base address that the
        // options gave and no memory holds. A device whose memories have no such name gets its
        // first memory.
        let first = |named: bool| {
            candidates.iter().find_map(|candidate| {
                let flash = candidate
                    .name
                    .as_deref()
                    .is_some_and(|name| contains_ignoring_case(name, "flash"));
                match &candidate.layout {
                    Some(Ok(layout)) if flash || !named => layout
                        .regions
                        .first()
                        .map(|region| (candidate.setting, region.address)),
                    _ => None,
                }
            })
        };
        let start = first(true).or_else(|| first(false));
        let device = self.device()?;
        let Some((setting, address)) = start else {
            let session = Session {
                interface: interface.number,
                functional: interface.functional,
                memory: None,
                blank: Default::default(),
                detached: true,
                downloaded: false,
            };
            return leave(device, &session).await;
        };
        device
            .select_interface(interface.number, setting)
            .await
            .map_err(|error| transport_error(error, "selecting the alternate setting"))?;
        to_idle(device, interface.number).await?;
        set_pointer(device, interface.number, address).await?;
        download(device, interface.number, 0, &[]).await?;
        // The device resets while it answers, or before: an error here means that it left.
        let _ = get_status(device, interface.number).await;
        Ok(())
    }

    /// Sends `DFU_DETACH` and opens the device again in the DFU mode.
    ///
    /// A device without `bitWillDetach` needs a bus reset from the host. A host that cannot send
    /// one (Windows) gets an error that asks for a manual start of the DFU mode: the backend never
    /// loops on it.
    ///
    /// The backend finds the board again by its USB identity. It refuses to detach when a device
    /// that matches is in the DFU mode already: it could open that device instead of the board.
    async fn detach_application(&mut self, runtime: &DfuInterface) -> Result<(), Error> {
        let identity = self.device()?.identity();
        let filters = self.bootloader_filters(&identity)?;
        for filter in &filters {
            if let Ok(other) = self.provider.open(filter, Duration::ZERO).await {
                let found = other.identity();
                return Err(device_error(format!(
                    "a device {:04x}:{:04x} is in the DFU mode already: the backend could not tell it from the board after DFU_DETACH. Unplug it, or put the board in the DFU mode by hand",
                    found.vendor, found.product
                )));
            }
        }
        let device = self.device()?;
        let timeout = runtime.functional.detach_timeout.min(DETACH_LIMIT);
        match detach(device, runtime.number, timeout).await {
            Ok(()) => {}
            // A device with `bitWillDetach` resets while it takes the request: the request may
            // fail for that reason. A stall is an answer of the device, and it is an error.
            Err(Error::Transport {
                error: TransportError::Disconnected | TransportError::Io { .. },
                ..
            }) if runtime.functional.will_detach() => {}
            Err(error) => return Err(error),
        }
        if !runtime.functional.will_detach() {
            self.device()?.reset().await.map_err(|error| {
                device_error(format!(
                    "the application needs a bus reset after DFU_DETACH, and the host cannot send it ({error}): put the board in the DFU mode by hand, then flash again"
                ))
            })?;
        }
        // The handle is of the application, which is away now.
        self.device = None;
        self.reopen(&filters).await
    }

    /// The filters of the device in the DFU mode: the `bootloader_devices` of the board, else the
    /// identity of the application. The interface is the DFU mode of DFU 1.1.
    fn bootloader_filters(&self, identity: &UsbIdentity) -> Result<Vec<UsbFilter>, Error> {
        let fallback = DeviceFilter {
            vendor: identity.vendor,
            product: Some(identity.product),
            serial_number: None,
        };
        let listed = self.options.bootloader_devices.as_slice();
        let devices = if listed.is_empty() {
            core::slice::from_ref(&fallback)
        } else {
            listed
        };
        // The list comes from the manifest: the allocation can fail.
        let mut filters = buffer_for(devices.len(), "bootloader devices")?;
        for device in devices {
            filters.push(
                UsbFilter::new(device.clone()).with_interface(
                    InterfaceFilter::new(DFU_CLASS)
                        .with_subclass(DFU_SUBCLASS)
                        .with_protocol(PROTOCOL_DFU_MODE),
                ),
            );
        }
        Ok(filters)
    }

    /// Waits for a device that one of the `filters` selects. The wait has one deadline of
    /// `REAPPEAR_TIMEOUT` for all the filters together: each call of `open` waits for
    /// `REOPEN_STEP` at most and counts for that time, and the filters take turns.
    ///
    /// An error other than `NotFound` (a device that appeared and has no permission yet, as on
    /// Linux before udev has finished) is kept, and the wait goes on: the next call can succeed.
    /// The transport paces itself, because it retries inside `open` until the step is over.
    async fn reopen(&mut self, filters: &[UsbFilter]) -> Result<(), Error> {
        let mut left = REAPPEAR_TIMEOUT;
        let mut failure = None;
        while !left.is_zero() && !filters.is_empty() {
            for filter in filters {
                let step = REOPEN_STEP.min(left);
                if step.is_zero() {
                    break;
                }
                match self.provider.open(filter, step).await {
                    Ok(device) => {
                        self.device = Some(device);
                        return Ok(());
                    }
                    Err(TransportError::NotFound { .. }) => {}
                    Err(error) => failure = Some(error),
                }
                left = left.saturating_sub(step);
            }
        }
        if let Some(error) = failure {
            return Err(transport_error(error, "waiting for the DFU device"));
        }
        let mut wanted = String::new();
        for (index, filter) in filters.iter().enumerate() {
            if index > 0 {
                wanted.push_str(" or ");
            }
            wanted.push_str(&format!("{filter}"));
        }
        Err(device_error(format!(
            "no DFU device matching {wanted} appeared within {} s after DFU_DETACH: list its USB identity in \"bootloader-devices\" of the board",
            REAPPEAR_TIMEOUT.as_secs()
        )))
    }

    /// The alternate settings of the interface, with their names and their layouts.
    async fn read_candidates(&mut self, interface: &DfuInterface) -> Result<Vec<Candidate>, Error> {
        let dfuse = interface.functional.is_dfuse();
        let device = self.device()?;
        let language = read_language(device).await?;
        let mut candidates = Vec::new();
        for alternate in &interface.alternates {
            let name = read_name(device, language, alternate.name_index).await?;
            let layout = dfuse.then(|| match &name {
                Some(text) => parse_memory_layout(text),
                None => Err(LayoutError::NoPrefix),
            });
            candidates.push(Candidate {
                setting: alternate.setting,
                name,
                layout,
            });
        }
        Ok(candidates)
    }

    /// The region of a DfuSe memory that the flash offsets start in.
    fn flash_region<'a>(&self, layout: &'a MemoryLayout) -> Option<&'a MemoryRegion> {
        match self.options.base_address {
            Some(address) => layout.region_at(address),
            None => layout
                .region_at(DEFAULT_FLASH_ADDRESS)
                .or_else(|| layout.regions.first()),
        }
    }

    /// Picks the alternate setting: the one that the options name, else the first flash of a
    /// DfuSe device that holds the base address, else the first setting of a DFU 1.1 device.
    fn choose<'a>(&self, candidates: &'a [Candidate], dfuse: bool) -> Result<&'a Candidate, Error> {
        let none = || {
            input_error(format!(
                "the device has no alternate setting: {}",
                list(candidates)
            ))
        };
        match &self.options.alternate {
            Some(AlternateSelector::Setting(number)) => candidates
                .iter()
                .find(|candidate| candidate.setting == *number)
                .ok_or_else(|| {
                    input_error(format!(
                        "the device has no alternate setting {number}; it has {}",
                        list(candidates)
                    ))
                }),
            Some(AlternateSelector::Name(text)) => {
                let mut named = candidates.iter().filter(|candidate| {
                    candidate
                        .name
                        .as_deref()
                        .is_some_and(|name| contains_ignoring_case(name, text))
                });
                match (named.next(), named.next()) {
                    (Some(candidate), None) => Ok(candidate),
                    (None, _) => Err(input_error(format!(
                        "no alternate setting has \"{text}\" in its name; the device has {}",
                        list(candidates)
                    ))),
                    (Some(_), Some(_)) => Err(input_error(format!(
                        "more than one alternate setting has \"{text}\" in its name; the device has {}",
                        list(candidates)
                    ))),
                }
            }
            None if dfuse => candidates
                .iter()
                .find(|candidate| {
                    let flash = candidate
                        .name
                        .as_deref()
                        .is_some_and(|name| contains_ignoring_case(name, "flash"));
                    let held = matches!(&candidate.layout, Some(Ok(layout)) if self.flash_region(layout).is_some());
                    flash && held
                })
                .ok_or_else(|| {
                    // The first memory that has a region: the flash of an STM32.
                    let hint = candidates
                        .iter()
                        .find_map(|candidate| match &candidate.layout {
                            Some(Ok(layout)) => layout.regions.first().map(|region| region.address),
                            _ => None,
                        })
                        .map_or_else(String::new, |address| {
                            format!(
                                ". Set \"base-address\" in the layout to 0x{address:x} (the start of the flash region)"
                            )
                        });
                    input_error(format!(
                        "no alternate setting is a flash at 0x{:x}: choose one of {}{hint}",
                        self.options.base_address.unwrap_or(DEFAULT_FLASH_ADDRESS),
                        list(candidates)
                    ))
                }),
            None => candidates.first().ok_or_else(none),
        }
    }

    /// The memory of the chosen setting: its flash region, and the first stretch of pages that the
    /// host writes.
    fn memory(&self, chosen: &Candidate, layout: &MemoryLayout) -> Result<Memory, Error> {
        let region = self.flash_region(layout).ok_or_else(|| {
            input_error(format!(
                "the alternate setting {} has no region at 0x{:x}",
                chosen.describe(),
                self.options.base_address.unwrap_or(DEFAULT_FLASH_ADDRESS)
            ))
        })?;
        if let Some(address) = self.options.base_address
            && region.address != address
        {
            return Err(input_error(format!(
                "the flash starts at 0x{address:x} in the layout, and the region of the alternate setting {} starts at 0x{:x}: set the base address of the layout to 0x{:x}",
                chosen.describe(),
                region.address,
                region.address
            )));
        }
        let (writable_from, writable_to) = region.first_writable_stretch().ok_or_else(|| {
            device_error(format!(
                "no page of the alternate setting {} can be written",
                chosen.describe()
            ))
        })?;
        Ok(Memory {
            region: region.clone(),
            writable_from,
            writable_to,
        })
    }
}
