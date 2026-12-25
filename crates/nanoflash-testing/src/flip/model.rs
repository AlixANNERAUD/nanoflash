// Behaviour follows Atmel doc7618 (FLIP v1), USB DFU 1.1 and a capture of the Arduino DFU
// bootloader of an ATmega16U2 on a Mega 2560 Rev3. No bootloader code is copied.
//! The model of a FLIP v1 device: descriptors, state machine, flash and faults.
//!
//! The default [`FlipConfiguration::atmega16u2`] is the Arduino bootloader of the capture, not
//! the one of Atmel doc7618; [`FlipConfiguration::atmega16u2_atmel`] is the Atmel one.
//!
//! Stricter than the Arduino bootloader: a page write only clears bits (the bootloader erases the
//! page before it programs it), and an odd range length stalls (the bootloader works with 2-byte
//! words and drops the last byte of an odd range). The erase busy state is an assumption kept to
//! exercise the waits; no board or document gives its 10 ms or `errNOTDONE`.
use super::{
    FlipConfiguration, FlipFault as Fault, FlipOperation as Operation, FlipTarget as Target,
};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use nanoflash_layout::transport::{
    ControlRequest, Recipient, RequestKind, TransportError, UsbIdentity, UsbInterface,
};
const PAGE_SIZE: usize = 128;
const WRITE_HEADER: usize = 32;
const DFU_SUFFIX: usize = 16;
// An assumption of the simulator, to exercise the bounded wait of an erase. doc7618 section 4.9.2
// gives only OK and errWRITE after an erase, and the Arduino capture has no erase command: the
// Arduino bootloader finishes the erase before it ends the DFU_DNLOAD and reports dfuIDLE with a
// poll time of 0.
const ERASE_MILLISECONDS: u32 = 10;
const IDLE: u8 = 2;
const DOWNLOAD_BUSY: u8 = 4;
const DOWNLOAD_IDLE: u8 = 5;
const UPLOAD_IDLE: u8 = 9;
const ERROR: u8 = 10;
const OK: u8 = 0x00;
const NOT_DONE: u8 = 0x09;
const ERR_STALLED_PACKET: u8 = 0x0f;
const GET_DESCRIPTOR: u8 = 6;
const DOWNLOAD: u8 = 1;
const UPLOAD: u8 = 2;
const GET_STATUS: u8 = 3;
const CLEAR_STATUS: u8 = 4;
const ABORT: u8 = 6;
const COMMAND_PROG_START: u8 = 0x01;
const COMMAND_DISPLAY_DATA: u8 = 0x03;
const COMMAND_WRITE: u8 = 0x04;
const MEMORY_FLASH: u8 = 0x00;
const ERASE_ALL: u8 = 0xFF;
const START_APP: u8 = 0x03;
const START_JUMP: u8 = 0x01;
pub(super) struct Model {
    pub(super) configuration: FlipConfiguration,
    pub(super) on_bus: bool,
    pub(super) generation: u32,
    pub(super) flash: Vec<u8>,
    pub(super) operations: Vec<Operation>,
    pub(super) application_started: bool,
    pub(super) now: u64,
    state: u8,
    status: u8,
    busy_until: Option<u64>,
    busy_forever: bool,
    upload: Option<(usize, Vec<u8>)>,
    protected: bool,
    start_pending: bool,
}
fn stall() -> TransportError {
    TransportError::Stall
}
fn be16(bytes: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]))
}
impl Model {
    pub(super) fn new(configuration: FlipConfiguration) -> Model {
        let protected = configuration.protected
            || configuration
                .faults
                .iter()
                .any(|fault| matches!(fault, Fault::ReadBlocked));
        let flash = vec![0xff; configuration.flash_size];
        Model {
            configuration,
            on_bus: true,
            generation: 0,
            flash,
            operations: Vec::new(),
            application_started: false,
            now: 0,
            state: IDLE,
            status: OK,
            busy_until: None,
            busy_forever: false,
            upload: None,
            protected,
            start_pending: false,
        }
    }
    pub(super) fn identity(&self) -> Option<UsbIdentity> {
        self.on_bus.then(|| self.configuration.identity.clone())
    }
    pub(super) fn interfaces(&self) -> [UsbInterface; 1] {
        [UsbInterface::new(0xfe, 0x01, self.configuration.protocol)]
    }
    /// The configuration descriptor: one interface (`fe/01/<protocol>`) and a DFU functional
    /// descriptor.
    fn configuration_descriptor(&self) -> Vec<u8> {
        vec![
            9,
            2,
            27,
            0,
            1,
            1,
            0,
            0x80,
            50,
            9,
            4,
            0,
            0,
            0,
            0xfe,
            1,
            self.configuration.protocol,
            0,
            9,
            0x21,
            0x03,
            0,
            0,
            0,
            0x0c,
            0,
            0x01,
        ]
    }
    fn device_descriptor(&self) -> Vec<u8> {
        let identity = &self.configuration.identity;
        let [version_low, version_high] = self.configuration.usb_version.to_le_bytes();
        let [class, subclass, protocol] = self.configuration.device_class;
        let mut descriptor = vec![
            18,
            1,
            version_low,
            version_high,
            class,
            subclass,
            protocol,
            0x20,
        ];
        descriptor.extend_from_slice(&identity.vendor.to_le_bytes());
        descriptor.extend_from_slice(&identity.product.to_le_bytes());
        descriptor.extend_from_slice(&[0, 0, 0, self.configuration.product_string, 0, 1]);
        descriptor
    }
    fn take_fault(&mut self, wanted: impl Fn(&Fault) -> bool) -> Option<Fault> {
        let index = self.configuration.faults.iter().position(wanted)?;
        Some(self.configuration.faults.remove(index))
    }
    fn injected_failure(&mut self, target: Target) -> Option<u8> {
        match self.take_fault(
            |fault| matches!(fault, Fault::Fail { target: label, .. } if *label == target),
        )? {
            Fault::Fail { status, .. } => Some(status),
            _ => None,
        }
    }
    fn busy(&self) -> bool {
        self.busy_forever || self.busy_until.is_some()
    }
    fn tick(&mut self) {
        if let Some(deadline) = self.busy_until
            && self.now >= deadline
        {
            self.busy_until = None;
            self.state = IDLE;
            self.status = OK;
        }
    }
    fn fail_status(&mut self, status: u8) {
        self.state = ERROR;
        self.status = status;
        self.busy_until = None;
        self.busy_forever = false;
        self.upload = None;
    }
    /// A refused class request stalls and puts the device in `dfuERROR` with `errSTALLEDPKT`.
    fn refuse(&mut self) -> TransportError {
        self.fail_status(ERR_STALLED_PACKET);
        TransportError::Stall
    }
    fn status_bytes(&self, poll_milliseconds: u32) -> Vec<u8> {
        let [low, middle, high, _] = poll_milliseconds.to_le_bytes();
        vec![self.status, low, middle, high, self.state, 0]
    }
    fn is_interface(request: &ControlRequest) -> bool {
        request.kind == RequestKind::Class
            && request.recipient == Recipient::Interface
            && request.index == 0
    }
    fn take_stall(&mut self, request: u8) -> bool {
        self.take_fault(|fault| matches!(fault, Fault::Stall { request: code } if *code == request))
            .is_some()
    }
    fn get_status(&self) -> Vec<u8> {
        if self.busy_forever {
            return self.status_bytes(ERASE_MILLISECONDS);
        }
        if let Some(deadline) = self.busy_until
            && self.now < deadline
        {
            let poll = u32::try_from(deadline - self.now)
                .unwrap_or(0x00ff_ffff)
                .min(0x00ff_ffff);
            return self.status_bytes(poll);
        }
        self.status_bytes(0)
    }
    pub(super) fn control_in(
        &mut self,
        request: ControlRequest,
        length: usize,
    ) -> Result<Vec<u8>, TransportError> {
        self.tick();
        if (request.kind, request.recipient, request.request)
            == (RequestKind::Standard, Recipient::Device, GET_DESCRIPTOR)
        {
            let mut descriptor = match request.value {
                0x0100 => self.device_descriptor(),
                0x0200 => self.configuration_descriptor(),
                value
                    if value >> 8 == 3
                        && value & 0xff == 0
                        && self.configuration.product_string != 0 =>
                {
                    vec![4, 3, 0x09, 0x04]
                }
                _ => return Err(stall()),
            };
            descriptor.truncate(length);
            return Ok(descriptor);
        }
        if !Self::is_interface(&request) {
            return Err(stall());
        }
        if self.take_stall(request.request) {
            return Err(self.refuse());
        }
        match request.request {
            GET_STATUS => {
                self.operations.push(Operation::Status);
                Ok(self.get_status())
            }
            UPLOAD => {
                self.operations.push(Operation::Upload {
                    block: request.value,
                    length,
                });
                self.upload(length)
            }
            _ => Err(self.refuse()),
        }
    }
    pub(super) fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
    ) -> Result<(), TransportError> {
        self.tick();
        if !Self::is_interface(&request) {
            return Err(stall());
        }
        if self.take_stall(request.request) {
            return Err(self.refuse());
        }
        match request.request {
            DOWNLOAD => {
                self.operations.push(Operation::Download {
                    block: request.value,
                    data: data.to_vec(),
                });
                self.download(data)
            }
            CLEAR_STATUS => {
                self.operations.push(Operation::ClearStatus);
                self.clear_status()
            }
            ABORT => {
                self.operations.push(Operation::Abort);
                self.abort()
            }
            _ => Err(self.refuse()),
        }
    }
    fn upload(&mut self, length: usize) -> Result<Vec<u8>, TransportError> {
        if self.state == ERROR {
            return Err(stall());
        }
        if self.busy() {
            return Err(self.refuse());
        }
        let Some((start, mut data)) = self.upload.take() else {
            return Err(self.refuse());
        };
        let count = length.min(data.len());
        data.truncate(count);
        let end = start.saturating_add(count);
        let mismatch = self.configuration.faults.iter().position(|fault| {
            matches!(fault, Fault::Mismatch { offset } if usize::try_from(*offset).is_ok_and(|offset| offset >= start && offset < end))
        });
        if let Some(position) = mismatch
            && let Fault::Mismatch { offset } = self.configuration.faults.remove(position)
            && let Ok(offset) = usize::try_from(offset)
            && let Some(relative) = offset.checked_sub(start)
            && let Some(byte) = data.get_mut(relative)
        {
            *byte ^= 0xff;
        }
        // One upload sends the whole displayed range, then the bootloader is idle.
        self.state = IDLE;
        Ok(data)
    }
    fn download(&mut self, data: &[u8]) -> Result<(), TransportError> {
        if self.state == ERROR {
            return Err(stall());
        }
        if self.busy() {
            return Err(self.refuse());
        }
        if data.is_empty() {
            if self.start_pending {
                self.start_pending = false;
                if self
                    .take_fault(|fault| matches!(fault, Fault::StartStalls))
                    .is_some()
                {
                    return Err(self.refuse());
                }
                self.application_started = true;
                self.leave();
            } else {
                self.state = IDLE;
                self.status = OK;
                self.upload = None;
            }
            return Ok(());
        }
        match data.first().copied() {
            Some(COMMAND_PROG_START) => self.write_frame(data),
            Some(COMMAND_DISPLAY_DATA) => self.display(data),
            Some(COMMAND_WRITE) => self.write_command(data),
            _ => Err(self.refuse()),
        }
    }
    fn display(&mut self, data: &[u8]) -> Result<(), TransportError> {
        if self.protected || data.len() != 6 || data.get(1) != Some(&MEMORY_FLASH) {
            return Err(self.refuse());
        }
        let Some(start) = data.get(2..4).and_then(be16) else {
            return Err(self.refuse());
        };
        let Some(end) = data.get(4..6).and_then(be16) else {
            return Err(self.refuse());
        };
        if start > end || (u32::from(end) - u32::from(start) + 1) % 2 != 0 {
            return Err(self.refuse());
        }
        let bytes = self
            .flash
            .get(usize::from(start)..=usize::from(end))
            .map(<[u8]>::to_vec);
        let Some(bytes) = bytes else {
            return Err(self.refuse());
        };
        self.upload = Some((usize::from(start), bytes));
        self.state = UPLOAD_IDLE;
        self.status = OK;
        Ok(())
    }
    fn write_command(&mut self, data: &[u8]) -> Result<(), TransportError> {
        match (data.len(), data.get(1).copied(), data.get(2).copied()) {
            (3, Some(MEMORY_FLASH), Some(ERASE_ALL)) => self.erase(),
            (5, Some(START_APP), Some(START_JUMP)) => {
                if self
                    .take_fault(|fault| matches!(fault, Fault::LeaveOnStart))
                    .is_some()
                {
                    self.application_started = true;
                    self.leave();
                } else {
                    self.start_pending = true;
                }
                Ok(())
            }
            _ => Err(self.refuse()),
        }
    }
    fn erase(&mut self) -> Result<(), TransportError> {
        if let Some(status) = self.injected_failure(Target::Erase) {
            self.fail_status(status);
            return Ok(());
        }
        let application = self.configuration.application_size.min(self.flash.len());
        let Some(target) = self.flash.get_mut(..application) else {
            return Err(self.refuse());
        };
        target.fill(0xff);
        self.upload = None;
        self.protected = false;
        self.start_pending = false;
        self.state = DOWNLOAD_BUSY;
        self.status = NOT_DONE;
        if self
            .take_fault(|fault| matches!(fault, Fault::StayBusy))
            .is_some()
        {
            self.busy_forever = true;
            self.busy_until = None;
        } else {
            self.busy_forever = false;
            self.busy_until = Some(self.now.saturating_add(u64::from(ERASE_MILLISECONDS)));
        }
        Ok(())
    }
    fn write_frame(&mut self, data: &[u8]) -> Result<(), TransportError> {
        if self.protected
            || data.len() < WRITE_HEADER + DFU_SUFFIX
            || data.first() != Some(&COMMAND_PROG_START)
            || data.get(1) != Some(&MEMORY_FLASH)
        {
            return Err(self.refuse());
        }
        let Some(start) = data.get(2..4).and_then(be16) else {
            return Err(self.refuse());
        };
        let Some(end) = data.get(4..6).and_then(be16) else {
            return Err(self.refuse());
        };
        if end < start {
            return Err(self.refuse());
        }
        let started = usize::from(start);
        let length = usize::from(end - start) + 1;
        let alignment = started % 32;
        let expected = WRITE_HEADER
            .checked_add(alignment)
            .and_then(|size| size.checked_add(length))
            .and_then(|size| size.checked_add(DFU_SUFFIX));
        if expected != Some(data.len())
            || started % PAGE_SIZE != 0
            || length > PAGE_SIZE
            || length % 2 != 0
            || started.saturating_add(length) > self.configuration.application_size
        {
            return Err(self.refuse());
        }
        let data_start = WRITE_HEADER + alignment;
        let source = data
            .get(data_start..data_start.saturating_add(length))
            .map(<[u8]>::to_vec);
        let Some(source) = source else {
            return Err(self.refuse());
        };
        if let Some(status) = self.injected_failure(Target::Write) {
            self.fail_status(status);
            return Ok(());
        }
        let Some(target) = self.flash.get_mut(started..started + length) else {
            return Err(self.refuse());
        };
        // The Arduino bootloader erases the page before it writes, so a write replaces the bytes.
        // The model only clears bits, which is stricter: it catches a backend that forgot to erase.
        for (byte, value) in target.iter_mut().zip(&source) {
            *byte &= *value;
        }
        self.upload = None;
        self.state = DOWNLOAD_IDLE;
        self.status = OK;
        Ok(())
    }
    fn clear_status(&mut self) -> Result<(), TransportError> {
        if self.state != ERROR {
            return Err(self.refuse());
        }
        self.state = IDLE;
        self.status = OK;
        self.busy_until = None;
        self.busy_forever = false;
        self.upload = None;
        self.start_pending = false;
        Ok(())
    }
    fn abort(&mut self) -> Result<(), TransportError> {
        match self.state {
            IDLE | DOWNLOAD_IDLE | UPLOAD_IDLE => {
                self.state = IDLE;
                self.status = OK;
                self.busy_until = None;
                self.busy_forever = false;
                self.upload = None;
                self.start_pending = false;
                Ok(())
            }
            _ => Err(self.refuse()),
        }
    }
    pub(super) fn select(&mut self, interface: u8, alternate: u8) -> Result<(), TransportError> {
        if interface != 0 || alternate != 0 {
            return Err(TransportError::Io {
                message: String::from("the interface or its alternate setting does not exist"),
            });
        }
        self.operations.push(Operation::Select {
            interface,
            alternate,
        });
        Ok(())
    }
    pub(super) fn leave(&mut self) {
        self.on_bus = false;
        self.generation = self.generation.wrapping_add(1);
        self.state = IDLE;
        self.status = OK;
        self.busy_until = None;
        self.busy_forever = false;
        self.upload = None;
        self.start_pending = false;
    }
    pub(super) fn enter_dfu_mode(&mut self) {
        self.leave();
        self.on_bus = true;
        self.application_started = false;
        // The protection starts again with each connection (doc7618, section 5).
        self.protected = self.configuration.protected
            || self
                .configuration
                .faults
                .iter()
                .any(|fault| matches!(fault, Fault::ReadBlocked));
    }
}
