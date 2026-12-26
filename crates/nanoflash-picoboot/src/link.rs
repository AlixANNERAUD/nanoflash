//! One command on the bulk endpoints, its status, and the recovery after an error.
//!
//! A command that fails halts both endpoints of the interface. The engine then asks the device
//! for the status of the command with `GET_COMMAND_STATUS`, clears the halts and resets the
//! interface with `INTERFACE_RESET`. A status other than `PICOBOOT_OK` is the error of the
//! command, also when the reset fails. A transfer that failed with a good status (a timeout, a
//! short transfer) is tried again, at most three times: each command of the engine gives the same
//! result when it runs twice.
//!
//! A host that cannot cancel a transfer (a browser) keeps it on the endpoint after its timeout,
//! and that transfer would take the end of the next try. The engine then reports the timeout and
//! does not try again.
//!
//! A reset of the interface has two effects on the flash. It drops the exclusive access, and it
//! aborts the flash when a command was in progress (the configuration of the device aborts it
//! too). The boot ROM then does not do the erases and the writes, or does a part of them, and
//! reports success, and a read gives zeros, until `EXIT_XIP` (or `GET_INFO` on the RP2350) ends the abort. The first command after a reset thus
//! sends `EXIT_XIP`, and `EXCLUSIVE_ACCESS` when the engine had it.

use alloc::format;
use alloc::string::{String, ToString};

use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, TransportError, UsbDevice,
};

use crate::command::{Command, CommandStatus, status_hint, status_name};
use crate::interface::PicobootInterface;

/// How long the device has to take a command.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the device has for the data and the end of a command. An erase of 64 KiB takes less
/// than one second.
const DATA_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the device has to answer a control request.
pub(crate) const STATUS_TIMEOUT: Duration = Duration::from_secs(1);
/// The tries of a command whose transfer failed with a good status.
const ATTEMPTS: u32 = 3;
/// The size of a packet of the bulk endpoints, at full speed.
const PACKET: usize = 64;

const INTERFACE_RESET: u8 = 0x41;
const GET_COMMAND_STATUS: u8 = 0x42;

/// The PICOBOOT interface of an open device, and the token of the last command.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    pub interface: PicobootInterface,
    token: u32,
    /// Whether the engine wants the exclusive access.
    exclusive: bool,
    /// Whether the interface had a reset since the last command: the flash may be aborted, and
    /// the device has no exclusive access.
    after_reset: bool,
    /// The status that ended the last command, 0 without one.
    pub last_status: u32,
}

impl Link {
    pub(crate) fn new(interface: PicobootInterface) -> Link {
        Link {
            interface,
            token: 0,
            exclusive: false,
            after_reset: true,
            last_status: 0,
        }
    }

    fn request(&self, request: u8) -> ControlRequest {
        ControlRequest {
            kind: RequestKind::Vendor,
            recipient: Recipient::Interface,
            request,
            value: 0,
            index: u16::from(self.interface.number),
        }
    }

    /// Clears the halts of both endpoints and resets the interface: it ends the command in
    /// progress and drops the exclusive access.
    pub(crate) async fn reset<D: UsbDevice>(&mut self, device: &mut D) -> Result<(), Error> {
        self.after_reset = true;
        device.clear_halt(self.interface.into).await?;
        device.clear_halt(self.interface.out).await?;
        device
            .control_out(self.request(INTERFACE_RESET), &[], STATUS_TIMEOUT)
            .await
            .map_err(Error::from)
    }

    /// Whether the device does not answer any more, `wait` after it took a command that starts the
    /// application.
    pub(crate) async fn left<D: UsbDevice>(&self, device: &mut D, wait: Duration) -> bool {
        device.sleep(wait).await;
        self.status(device).await.is_err()
    }

    /// The status of the last command.
    async fn status<D: UsbDevice>(&self, device: &mut D) -> Result<CommandStatus, TransportError> {
        let mut answer = [0u8; 16];
        let length = device
            .control_in(
                self.request(GET_COMMAND_STATUS),
                &mut answer,
                STATUS_TIMEOUT,
            )
            .await?;
        answer
            .get(..length)
            .and_then(CommandStatus::parse)
            .ok_or_else(|| TransportError::Io {
                message: format!("the command status has {length} bytes, not 16"),
            })
    }

    /// Sends the command, then its data: `output` to the device, or into `input` from it.
    pub(crate) async fn send<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
        output: &[u8],
        input: &mut [u8],
    ) -> Result<(), TransportError> {
        self.token = self.token.wrapping_add(1);
        let (out, into) = (self.interface.out, self.interface.into);
        device
            .bulk_out(out, &command.encode(self.token), COMMAND_TIMEOUT)
            .await?;
        if command.id.reads() {
            let length = device.bulk_in(into, input, DATA_TIMEOUT).await?;
            if length != input.len() {
                return Err(TransportError::Io {
                    message: format!(
                        "the device sent {length} bytes of data, not {}",
                        input.len()
                    ),
                });
            }
        } else if !output.is_empty() {
            device.bulk_out(out, output, DATA_TIMEOUT).await?;
        }
        Ok(())
    }

    /// Ends the command: a packet without data in the direction opposite to the data.
    pub(crate) async fn finish<D: UsbDevice>(
        &self,
        device: &mut D,
        command: &Command,
    ) -> Result<(), TransportError> {
        if command.id.reads() {
            return device.bulk_out(self.interface.out, &[], DATA_TIMEOUT).await;
        }
        let mut end = [0u8; PACKET];
        match device
            .bulk_in(self.interface.into, &mut end, DATA_TIMEOUT)
            .await?
        {
            0 => Ok(()),
            length => Err(TransportError::Io {
                message: format!("the device sent {length} bytes where a command ends"),
            }),
        }
    }

    /// Asks for the status of the command that failed, then resets the interface. It gives the
    /// error of a status other than `PICOBOOT_OK`, also when the reset fails.
    async fn recover<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
    ) -> Result<Option<Error>, Error> {
        let status = self.status(device).await;
        let reset = self.reset(device).await;
        match status {
            Ok(status) if status.token == self.token && status.code != 0 => {
                self.last_status = status.code;
                Ok(Some(command_failed(command, status.code)))
            }
            _ => reset.map(|()| None),
        }
    }

    /// The error of a command that is not tried again: the error of its status, else `error`.
    pub(crate) async fn failure<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
        error: TransportError,
    ) -> Error {
        match self.recover(device, command).await {
            Ok(Some(failure)) | Err(failure) => failure,
            Ok(None) => Error::from(error).during(|| {
                format!(
                    "running the PICOBOOT command {}{}",
                    command.id.name(),
                    at(command)
                )
            }),
        }
    }

    /// Runs a command until it ends, after the commands that a reset of the interface makes
    /// necessary. An error comes with the command that it stopped.
    async fn attempt<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
        output: &[u8],
        input: &mut [u8],
    ) -> Result<(), (Command, TransportError)> {
        if self.after_reset {
            let claim = self.exclusive.then(|| Command::exclusive_access(1));
            for command in [Command::exit_xip()].into_iter().chain(claim) {
                self.transfer(device, &command, &[], &mut [])
                    .await
                    .map_err(|error| (command, error))?;
            }
            self.after_reset = false;
        }
        self.transfer(device, command, output, input)
            .await
            .map_err(|error| (*command, error))
    }

    /// Sends a command and its data, and ends it.
    async fn transfer<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
        output: &[u8],
        input: &mut [u8],
    ) -> Result<(), TransportError> {
        self.send(device, command, output, input).await?;
        self.finish(device, command).await
    }

    /// Runs a command until it ends, and recovers from an error as the module says.
    pub(crate) async fn run<D: UsbDevice>(
        &mut self,
        device: &mut D,
        command: &Command,
        output: &[u8],
        input: &mut [u8],
    ) -> Result<(), Error> {
        let mut last = String::new();
        self.last_status = 0;
        for _ in 0..ATTEMPTS {
            let (failed, error) = match self.attempt(device, command, output, input).await {
                Ok(()) => return Ok(()),
                Err((_, TransportError::Disconnected)) => {
                    return Err(Error::from(TransportError::Disconnected));
                }
                Err(stopped) => stopped,
            };
            if device.has_pending_transfer() {
                return Err(self.failure(device, &failed, error).await);
            }
            if let Some(failure) = self.recover(device, &failed).await? {
                return Err(failure);
            }
            last = error.to_string();
        }
        Err(Error::Picoboot {
            message: format!(
                "the PICOBOOT command {}{} did not end after {ATTEMPTS} tries: {last}",
                command.id.name(),
                at(command)
            ),
            class: ErrorClass::Device,
        })
    }

    /// Takes the exclusive access to the flash: the BOOTSEL drive refuses each write until the
    /// engine releases it or the interface has a reset.
    pub(crate) async fn claim<D: UsbDevice>(&mut self, device: &mut D) -> Result<(), Error> {
        let claim = Command::exclusive_access(1);
        self.run(device, &claim, &[], &mut []).await?;
        self.exclusive = true;
        Ok(())
    }

    /// Releases the exclusive access, so that the BOOTSEL drive takes files again.
    pub(crate) async fn release<D: UsbDevice>(&mut self, device: &mut D) -> Result<(), Error> {
        let held = self.exclusive && !self.after_reset;
        self.exclusive = false;
        if held {
            let release = Command::exclusive_access(0);
            self.run(device, &release, &[], &mut []).await?;
        }
        Ok(())
    }
}

/// The address and the size of a command, as an error says them.
fn at(command: &Command) -> String {
    match command.address() {
        Some(address) => format!(" at 0x{address:08x} ({} bytes)", command.size_argument()),
        None => String::new(),
    }
}

/// The error of a command that the device ended with a status other than `PICOBOOT_OK`.
pub(crate) fn command_failed(command: &Command, code: u32) -> Error {
    Error::Picoboot {
        message: format!(
            "the PICOBOOT command {}{} failed with the status {code}, {}{}",
            command.id.name(),
            at(command),
            status_name(code),
            status_hint(code)
        ),
        class: ErrorClass::Device,
    }
}
