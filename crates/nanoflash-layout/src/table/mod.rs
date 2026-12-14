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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum TableError {
    /// An attribute the writer needs is neither given nor implied by the role.
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": it needs the \"{attribute}\" attribute, set under [partition.{writer}]"
    )]
    MissingAttribute {
        /// The partition.
        partition: String,
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The attribute, such as `subtype`.
        attribute: &'static str,
    },
    /// An attribute holds a name or number the writer does not know.
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": \"{value}\" is not a known {attribute}"
    )]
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
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": its name is longer than 16 bytes"
    )]
    LabelTooLong {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// A partition name holds characters outside ASCII.
    #[error("the {writer} writer cannot place partition \"{partition}\": its name is not ASCII")]
    NotAscii {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// An offset or a size is not a multiple of what the table requires.
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": {what} {value:#x} is not a multiple of {required:#x}"
    )]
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
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": its offset {offset:#x} is below {minimum:#x}, so it covers the first sector, which holds the table"
    )]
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
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": {what} must be exactly {required:#x} bytes but it is {size:#x}"
    )]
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
    #[error(
        "the {writer} writer cannot place partitions \"{first}\" and \"{second}\": both become \"{identifier}\""
    )]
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
    #[error(
        "the {writer} writer cannot place partition \"{partition}\": its offset, size, slot or number is out of range"
    )]
    OutOfRange {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The partition.
        partition: String,
    },
    /// The layout has more partitions than the table holds.
    #[error("the {writer} writer holds at most {maximum} partitions but the layout has {count}")]
    TooManyPartitions {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// The number of partitions to write.
        count: usize,
        /// The number the table holds.
        maximum: usize,
    },
    /// A partition the table depends on is missing.
    #[error(fmt = fmt_missing_partition)]
    MissingPartition {
        /// The writer, such as `espressif`.
        writer: &'static str,
        /// What is missing.
        role: &'static str,
        /// The partition that needs it, when one does.
        required_by: Option<String>,
    },
    /// The partition meant to hold the table is too small for it.
    #[error(
        "the {writer} writer cannot fit its table in partition \"{partition}\": it is {size:#x} bytes and the table needs {required:#x}"
    )]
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
    #[error(
        "the {writer} writer cannot place partitions \"{first}\" and \"{second}\": both are the factory application"
    )]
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
    #[error(
        "the {writer} writer describes what a firmware can count on with any flash, so it needs the layout resolved for its minimum flash of {minimum_flash_size:#x} bytes, not for {flash_size:#x}"
    )]
    NotAtMinimum {
        /// The writer, such as `linker`.
        writer: &'static str,
        /// The flash size the layout was resolved for.
        flash_size: u64,
        /// The minimum flash size of the layout.
        minimum_flash_size: u64,
    },
    /// A memory region given to the linker writer has the name of a region of the layout.
    #[error(
        "the region {name} is both a partition of the layout and a memory region given to the build: rename one"
    )]
    DuplicateRegion {
        /// The name of the region.
        name: String,
    },
    /// A memory region given to the linker writer has a name that a linker script cannot hold.
    #[error(
        "the memory region \"{name}\" given to the build has a name that the linker cannot read: use ASCII letters, digits and _, and do not start with a digit"
    )]
    InvalidRegionName {
        /// The name of the region as given.
        name: String,
    },
    /// Two memory regions given to the linker writer have the same name.
    #[error("the memory region {name} is given to the build more than once: give each region once")]
    RepeatedRegion {
        /// The name of the region.
        name: String,
    },
}

/// The message of a table that lacks a partition for a role.
fn fmt_missing_partition(
    writer: &str,
    role: &str,
    required_by: &Option<String>,
    formatter: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    write!(
        formatter,
        "the {writer} writer needs a partition for {role}, and the layout has none"
    )?;
    if let Some(partition) = required_by {
        write!(formatter, " (required by partition \"{partition}\")")?;
    }
    Ok(())
}
