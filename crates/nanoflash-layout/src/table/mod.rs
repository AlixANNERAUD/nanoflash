//! Writers of the partition table each family needs, and of the linker script and constants.

#[cfg(feature = "table-espressif")]
pub mod espressif;
#[cfg(feature = "table-linker")]
pub mod linker;
#[cfg(feature = "table-mbr")]
pub mod mbr;

use alloc::string::String;
use core::fmt;
use serde::Serialize;

/// A layout that a partition table writer cannot express.
///
/// Shared by every writer, so a variant may only be produced by some of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum TableError {
    /// An attribute the writer needs is neither given nor implied by the role.
    MissingAttribute {
        /// The partition.
        partition: String,
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The attribute, such as `subtype`.
        attribute: &'static str,
    },
    /// An attribute holds a name or number the writer does not know.
    UnknownValue {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
        /// The attribute, such as `subtype`.
        attribute: &'static str,
        /// The value as given.
        value: String,
    },
    /// A partition name is longer than the table allows.
    LabelTooLong {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// A partition name holds characters outside ASCII.
    NotAscii {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// An offset or a size is not a multiple of what the table requires.
    Misaligned {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
        /// What is misaligned, `offset` or `size`.
        what: &'static str,
        /// Its value.
        value: u64,
        /// The required alignment.
        required: u64,
    },
    /// An entry starts inside the first sector, which the table itself occupies.
    CoversFirstSector {
        /// The writer, such as `mbr`.
        writer: &'static str,
        /// The partition.
        partition: String,
        /// Its offset.
        offset: u64,
        /// The first offset an entry may use.
        minimum: u64,
    },
    /// A partition has a size the table does not allow.
    WrongSize {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
        /// Its size.
        size: u64,
        /// The size the table requires.
        required: u64,
        /// What the partition is, such as `otadata`.
        what: &'static str,
    },
    /// Two partitions turn into the same identifier.
    NameCollision {
        /// The writer, such as `linker`.
        writer: &'static str,
        /// The first partition.
        first: String,
        /// The second partition.
        second: String,
        /// The identifier both turn into.
        identifier: String,
    },
    /// An offset, size or number does not fit the field of the table.
    OutOfRange {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// The layout has more partitions than the table holds.
    TooManyPartitions {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The number of partitions to write.
        count: usize,
        /// The number the table holds.
        maximum: usize,
    },
    /// A partition the table depends on is missing.
    MissingPartition {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// What is missing.
        role: &'static str,
        /// The partition that needs it, when one does.
        required_by: Option<String>,
    },
    /// The partition meant to hold the table is too small for it.
    TableDoesNotFit {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
        /// Its size.
        size: u64,
        /// The size the table needs.
        required: u64,
    },
    /// Two partitions both claim to be the firmware.
    SeveralFirmware {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The first partition.
        first: String,
        /// The second partition.
        second: String,
    },
    /// A writer that describes what a firmware can count on with any flash was given a layout
    /// resolved for a larger flash.
    NotAtMinimum {
        /// The writer, such as `linker`.
        writer: &'static str,
        /// The flash size the layout was resolved for.
        flash_size: u64,
        /// The minimum flash size of the layout.
        minimum_flash_size: u64,
    },
    /// A memory region given to the linker writer has the name of a region of the layout.
    DuplicateRegion {
        /// The name of the region.
        name: String,
    },
    /// A memory region given to the linker writer has a name that a linker script cannot hold.
    InvalidRegionName {
        /// The name of the region as given.
        name: String,
    },
    /// Two memory regions given to the linker writer have the same name.
    RepeatedRegion {
        /// The name of the region.
        name: String,
    },
}

impl fmt::Display for TableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TableError::MissingAttribute {
                partition,
                writer,
                attribute,
            } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": it needs the \"{attribute}\" attribute, set under [partition.{writer}]"
            ),
            TableError::UnknownValue {
                partition,
                writer,
                attribute,
                value,
            } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": \"{value}\" is not a known {attribute}"
            ),
            TableError::LabelTooLong { partition, writer } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": its name is longer than 16 bytes"
            ),
            TableError::NotAscii { partition, writer } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": its name is not ASCII"
            ),
            TableError::Misaligned {
                partition,
                writer,
                what,
                value,
                required,
            } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": {what} {value:#x} is not a multiple of {required:#x}"
            ),
            TableError::CoversFirstSector {
                writer,
                partition,
                offset,
                minimum,
            } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": its offset {offset:#x} is below {minimum:#x}, so it covers the first sector, which holds the table"
            ),
            TableError::WrongSize {
                writer,
                partition,
                size,
                required,
                what,
            } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": {what} must be exactly {required:#x} bytes but it is {size:#x}"
            ),
            TableError::NameCollision {
                writer,
                first,
                second,
                identifier,
            } => write!(
                formatter,
                "the {writer} writer cannot place partitions \"{first}\" and \"{second}\": both become \"{identifier}\""
            ),
            TableError::OutOfRange { partition, writer } => write!(
                formatter,
                "the {writer} writer cannot place partition \"{partition}\": its offset, size, slot or number is out of range"
            ),
            TableError::TooManyPartitions {
                writer,
                count,
                maximum,
            } => write!(
                formatter,
                "the {writer} writer holds at most {maximum} partitions but the layout has {count}"
            ),
            TableError::MissingPartition {
                writer,
                role,
                required_by,
            } => {
                write!(
                    formatter,
                    "the {writer} writer needs a partition for {role}, and the layout has none"
                )?;
                if let Some(partition) = required_by {
                    write!(formatter, " (required by partition \"{partition}\")")?;
                }
                Ok(())
            }
            TableError::TableDoesNotFit {
                partition,
                writer,
                size,
                required,
            } => write!(
                formatter,
                "the {writer} writer cannot fit its table in partition \"{partition}\": it is {size:#x} bytes and the table needs {required:#x}"
            ),
            TableError::SeveralFirmware {
                writer,
                first,
                second,
            } => write!(
                formatter,
                "the {writer} writer cannot place partitions \"{first}\" and \"{second}\": both are the factory application"
            ),
            TableError::NotAtMinimum {
                writer,
                flash_size,
                minimum_flash_size,
            } => write!(
                formatter,
                "the {writer} writer describes what a firmware can count on with any flash, so it needs the layout resolved for its minimum flash of {minimum_flash_size:#x} bytes, not for {flash_size:#x}"
            ),
            TableError::DuplicateRegion { name } => write!(
                formatter,
                "the region {name} is both a partition of the layout and a memory region given to the build: rename one"
            ),
            TableError::InvalidRegionName { name } => write!(
                formatter,
                "the memory region \"{name}\" given to the build has a name that the linker cannot read: use ASCII letters, digits and _, and do not start with a digit"
            ),
            TableError::RepeatedRegion { name } => write!(
                formatter,
                "the memory region {name} is given to the build more than once: give each region once"
            ),
        }
    }
}

impl core::error::Error for TableError {}
