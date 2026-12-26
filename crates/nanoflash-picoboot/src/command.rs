//! The commands of PICOBOOT and the status that the device gives for each.

/// The first word of every command.
const MAGIC: u32 = 0x431f_d10b;

/// The identifier of a command, `bCmdId`. Bit 7 set means that the data goes from the device to
/// the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandId {
    ExclusiveAccess = 0x01,
    Reboot = 0x02,
    FlashErase = 0x03,
    ExitXip = 0x06,
    Read = 0x84,
    Write = 0x05,
    Reboot2 = 0x0a,
    GetInfo = 0x8b,
}

impl CommandId {
    pub(crate) fn name(self) -> &'static str {
        match self {
            CommandId::ExclusiveAccess => "EXCLUSIVE_ACCESS",
            CommandId::Reboot => "REBOOT",
            CommandId::FlashErase => "FLASH_ERASE",
            CommandId::ExitXip => "EXIT_XIP",
            CommandId::Read => "READ",
            CommandId::Write => "WRITE",
            CommandId::Reboot2 => "REBOOT2",
            CommandId::GetInfo => "GET_INFO",
        }
    }

    /// Whether the data of the command goes from the device to the host.
    pub(crate) fn reads(self) -> bool {
        (self as u8) & 0x80 != 0
    }
}

/// One command: its identifier, its arguments and the length of its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Command {
    pub id: CommandId,
    /// `bCmdSize`: the bytes of `arguments` that the command uses.
    size: u8,
    arguments: [u32; 4],
    /// `dTransferLength`.
    pub transfer: u32,
}

impl Command {
    /// `EXCLUSIVE_ACCESS`: 1 keeps the BOOTSEL drive from writing the flash at the same time, and
    /// 0 lets it write again.
    pub(crate) fn exclusive_access(mode: u8) -> Command {
        Command::new(CommandId::ExclusiveAccess, 1, [u32::from(mode), 0, 0, 0], 0)
    }

    /// `FLASH_ERASE` of `size` bytes at the address `address`, both multiples of 4096.
    pub(crate) fn erase(address: u32, size: u32) -> Command {
        Command::new(CommandId::FlashErase, 8, [address, size, 0, 0], 0)
    }

    /// `EXIT_XIP`: it ends an abort of the flash. The datasheet says that it does nothing on the
    /// RP2350, but the boot ROM of both chips connects the flash again for it.
    pub(crate) fn exit_xip() -> Command {
        Command::new(CommandId::ExitXip, 0, [0; 4], 0)
    }

    /// `READ` of `size` bytes at `address`.
    pub(crate) fn read(address: u32, size: u32) -> Command {
        Command::new(CommandId::Read, 8, [address, size, 0, 0], size)
    }

    /// `WRITE` of `size` bytes at `address`, a multiple of 256 in flash.
    pub(crate) fn write(address: u32, size: u32) -> Command {
        Command::new(CommandId::Write, 8, [address, size, 0, 0], size)
    }

    /// `REBOOT` of the RP2040 into the application in flash (`dPC` 0), after `delay` milliseconds.
    pub(crate) fn reboot(delay: u32) -> Command {
        Command::new(CommandId::Reboot, 12, [0, 0, delay, 0], 0)
    }

    /// `REBOOT2` of the RP2350 with its flags, its delay in milliseconds and its two parameters.
    pub(crate) fn reboot2(flags: u32, delay: u32, parameters: [u32; 2]) -> Command {
        let [first, second] = parameters;
        Command::new(CommandId::Reboot2, 16, [flags, delay, first, second], 0)
    }

    /// `GET_INFO` of the RP2350, of the kind `INFO_SYS` (1) with the items `flags`, into `transfer` bytes.
    pub(crate) fn system_information(flags: u32, transfer: u32) -> Command {
        Command::new(CommandId::GetInfo, 16, [1, flags, 0, 0], transfer)
    }

    fn new(id: CommandId, size: u8, arguments: [u32; 4], transfer: u32) -> Command {
        Command {
            id,
            size,
            arguments,
            transfer,
        }
    }

    /// The address of a command that has one.
    pub(crate) fn address(&self) -> Option<u32> {
        matches!(
            self.id,
            CommandId::FlashErase | CommandId::Read | CommandId::Write
        )
        .then_some(self.arguments[0])
    }

    /// The second argument: the size of a command that has an address.
    pub(crate) fn size_argument(&self) -> u32 {
        self.arguments[1]
    }

    /// The 32 bytes of the command, little endian, with the token that the status gives back.
    pub(crate) fn encode(&self, token: u32) -> [u8; 32] {
        let [first, second, third, fourth] = self.arguments;
        let words = [
            MAGIC,
            token,
            u32::from(self.id as u8) | u32::from(self.size) << 8,
            self.transfer,
            first,
            second,
            third,
            fourth,
        ];
        let mut packet = [0u8; 32];
        for (target, word) in packet.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *target = word.to_le_bytes();
        }
        packet
    }
}

/// The answer to `GET_COMMAND_STATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommandStatus {
    /// `dToken` of the last command.
    pub token: u32,
    /// `dStatusCode`: 0 is `PICOBOOT_OK`.
    pub code: u32,
    /// `bInProgress`.
    pub in_progress: bool,
}

impl CommandStatus {
    /// Reads the 16 bytes of the answer; `None` when it is shorter.
    pub(crate) fn parse(bytes: &[u8]) -> Option<CommandStatus> {
        let word = |offset: usize| -> Option<u32> {
            let bytes: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
            Some(u32::from_le_bytes(bytes))
        };
        if bytes.len() < 16 {
            return None;
        }
        Some(CommandStatus {
            token: word(0)?,
            code: word(4)?,
            in_progress: bytes.get(9).copied()? != 0,
        })
    }
}

/// The status of a command that the chip does not permit, `PICOBOOT_NOT_PERMITTED`.
pub(crate) const NOT_PERMITTED: u32 = 10;

/// The name of a status code, as the datasheet gives it.
pub(crate) fn status_name(code: u32) -> &'static str {
    match code {
        0 => "PICOBOOT_OK",
        1 => "PICOBOOT_UNKNOWN_CMD",
        2 => "PICOBOOT_INVALID_CMD_LENGTH",
        3 => "PICOBOOT_INVALID_TRANSFER_LENGTH",
        4 => "PICOBOOT_INVALID_ADDRESS",
        5 => "PICOBOOT_BAD_ALIGNMENT",
        6 => "PICOBOOT_INTERLEAVED_WRITE",
        7 => "PICOBOOT_REBOOTING",
        8 => "PICOBOOT_UNKNOWN_ERROR",
        9 => "PICOBOOT_INVALID_STATE",
        NOT_PERMITTED => "PICOBOOT_NOT_PERMITTED",
        11 => "PICOBOOT_INVALID_ARG",
        12 => "PICOBOOT_BUFFER_TOO_SMALL",
        13 => "PICOBOOT_PRECONDITION_NOT_MET",
        14 => "PICOBOOT_MODIFIED_DATA",
        15 => "PICOBOOT_INVALID_DATA",
        16 => "PICOBOOT_NOT_FOUND",
        17 => "PICOBOOT_UNSUPPORTED_MODIFICATION",
        _ => "an unknown status",
    }
}

/// What a status means for the user, when there is more to say than its name.
pub(crate) fn status_hint(code: u32) -> &'static str {
    match code {
        6 => {
            ": the BOOTSEL drive wrote at the same time; do not copy files to it while nanoflash writes"
        }
        NOT_PERMITTED => {
            ": the address is after the end of the flash that FLASH_DEVINFO in the OTP gives (16 MiB by default), or the partition table of the chip, its OTP or its secure boot does not permit the access"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_has_the_magic_number_the_token_and_its_arguments() {
        let packet = Command::read(0x1000_0100, 0x200).encode(7);
        assert_eq!(&packet[0..4], &[0x0b, 0xd1, 0x1f, 0x43]);
        assert_eq!(&packet[4..8], &[7, 0, 0, 0]);
        assert_eq!(&packet[8..12], &[0x84, 8, 0, 0]);
        assert_eq!(&packet[12..16], &[0, 2, 0, 0]);
        assert_eq!(&packet[16..24], &[0, 1, 0, 0x10, 0, 2, 0, 0]);
        assert_eq!(&packet[24..32], &[0; 8]);
        assert!(CommandId::Read.reads());
        assert!(!CommandId::ExclusiveAccess.reads());
        assert_eq!(CommandStatus::parse(&[0; 15]), None);
        assert_eq!(status_name(99), "an unknown status");
    }
}
