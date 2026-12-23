//! The errors found while checking a layout.

use super::Role;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::Serialize;

/// One problem found in a layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum LayoutError {
    /// The layout has no partition.
    #[error("the layout has no partition")]
    EmptyLayout,
    /// The flash has a size of zero.
    #[error("the flash size is zero")]
    ZeroFlashSize,
    /// An alignment is zero or not a power of two (`None` is the flash default).
    #[error(fmt = fmt_invalid_alignment)]
    InvalidAlignment {
        /// The partition, or `None` for the flash default.
        partition: Option<String>,
        /// The offending alignment.
        alignment: u64,
    },
    /// The flash size is not a multiple of the default alignment.
    #[error("the flash size {size:#x} is not a multiple of the alignment {alignment:#x}")]
    FlashSizeNotAligned {
        /// The flash size.
        size: u64,
        /// The default alignment.
        alignment: u64,
    },
    /// Two partitions share a name.
    #[error("several partitions are named \"{name}\"")]
    DuplicateName {
        /// The name.
        name: String,
    },
    /// A partition has an empty name.
    #[error("a partition has an empty name")]
    EmptyName,
    /// A partition has a size of zero.
    #[error("partition \"{partition}\" has a size of zero")]
    ZeroSize {
        /// The partition.
        partition: String,
    },
    /// A fixed offset is not a multiple of the alignment.
    #[error(
        "partition \"{partition}\" starts at {offset:#x}, which is not a multiple of its alignment {alignment:#x}"
    )]
    MisalignedOffset {
        /// The partition.
        partition: String,
        /// Its offset.
        offset: u64,
        /// Its alignment.
        alignment: u64,
    },
    /// Two partitions overlap.
    #[error(
        "partitions \"{first}\" and \"{second}\" overlap: \"{first}\" ends at {first_end:#x} but \"{second}\" starts at {second_offset:#x}"
    )]
    Overlap {
        /// The partition that comes first by offset.
        first: String,
        /// The partition that comes second by offset.
        second: String,
        /// The exclusive end of the first partition.
        first_end: u64,
        /// The offset of the second partition.
        second_offset: u64,
    },
    /// A partition ends after the end of the flash.
    #[error(
        "partition \"{partition}\" ends at {end:#x}, past the end of the flash at {flash_size:#x}"
    )]
    ExceedsFlash {
        /// The partition.
        partition: String,
        /// Its exclusive end.
        end: u64,
        /// The flash size.
        flash_size: u64,
    },
    /// A partition taking the remaining space has no space left.
    #[error(fmt = fmt_no_space)]
    NoSpaceForRemaining {
        /// The partition.
        partition: String,
        /// Where it starts.
        offset: u64,
        /// The address where the space ends.
        limit: u64,
        /// The partition that starts at `limit`, or `None` when the flash ends there.
        limited_by: Option<String>,
    },
    /// A partition taking the remaining space shares it with others, and its share rounds down
    /// to zero bytes.
    #[error(fmt = fmt_no_share)]
    NoShareForRemaining {
        /// The partition.
        partition: String,
        /// Where the free space of its segment starts.
        start: u64,
        /// Where the free space of its segment ends.
        limit: u64,
        /// Its share is a multiple of this, the largest alignment of the partitions after it.
        step: u64,
        /// The partition after it whose alignment is `step`, or `None` for a step of one byte.
        set_by: Option<String>,
    },
    /// A fixed offset of a `detect` layout is below an earlier fixed offset.
    #[error(
        "partition \"{partition}\" has a fixed offset of {offset:#x}, below {previous_offset:#x} of \"{previous}\" before it: in a layout with size = \"detect\", fixed offsets ascend in file order"
    )]
    FixedOffsetBelowPrevious {
        /// The partition.
        partition: String,
        /// Its fixed offset.
        offset: u64,
        /// The partition with a fixed offset before it.
        previous: String,
        /// The fixed offset of `previous`.
        previous_offset: u64,
    },
    /// A partition without a fixed offset lies above a partition after it that grows with the flash
    /// of the device.
    #[error(
        "partition \"{partition}\" is placed at {offset:#x}, above \"{growing}\" at {growing_offset:#x}, which grows with the flash of the device: give \"{partition}\" a fixed offset below \"{growing}\", or a smaller alignment"
    )]
    AboveGrowingPartition {
        /// The partition.
        partition: String,
        /// Where the resolution placed it.
        offset: u64,
        /// The partition that grows.
        growing: String,
        /// The offset of `growing`.
        growing_offset: u64,
    },
    /// A partition whose role needs a fixed size grows.
    #[error("partition \"{partition}\" has role {} and cannot grow: give it a fixed size", .role.name())]
    RoleCannotGrow {
        /// The partition.
        partition: String,
        /// Its role.
        role: Role,
    },
    /// A growing partition has a maximum below its minimum.
    #[error(
        "partition \"{partition}\" may grow to a maximum of {maximum:#x} bytes, less than its minimum of {minimum:#x} bytes"
    )]
    InvalidGrowth {
        /// The partition.
        partition: String,
        /// Its minimum.
        minimum: u64,
        /// Its maximum.
        maximum: u64,
    },
    /// A partition whose role needs a known offset would move with the flash of the device.
    #[error(
        "partition \"{partition}\" comes after \"{after}\", which grows with the flash of the device, so its offset would depend on the device: give \"{partition}\" a fixed offset or put it before \"{after}\""
    )]
    OffsetDependsOnFlash {
        /// The partition.
        partition: String,
        /// The first partition before it that grows with the flash.
        after: String,
    },
    /// A layout with a fixed flash size was asked to resolve for another size.
    #[error(
        "the layout has a fixed flash size of {size:#x} bytes and cannot be resolved for {requested:#x}: only a layout with size = \"detect\" can"
    )]
    FlashSizeFixed {
        /// The flash size of the layout.
        size: u64,
        /// The size asked for.
        requested: u64,
    },
    /// The flash is smaller than the minimum of a `detect` layout.
    #[error(
        "the flash of {size:#x} bytes is smaller than the minimum of {minimum:#x} bytes of the layout"
    )]
    FlashBelowMinimum {
        /// The size of the flash.
        size: u64,
        /// The minimum of the layout.
        minimum: u64,
    },
    /// Two update partitions use the same slot.
    #[error("partitions \"{first}\" and \"{second}\" both use update slot {slot}")]
    DuplicateSlot {
        /// The slot number.
        slot: u8,
        /// The first partition.
        first: String,
        /// The second partition.
        second: String,
    },
    /// An offset or a size does not fit in 64 bits.
    #[error("the offset or the size of partition \"{partition}\" does not fit in 64 bits")]
    Overflow {
        /// The partition.
        partition: String,
    },
    /// A partition name that is not in the layout.
    #[error("there is no partition named \"{name}\"")]
    UnknownPartition {
        /// The name.
        name: String,
    },
    /// An image does not fit in its partition.
    #[error(
        "the image of {image_size:#x} bytes does not fit in partition \"{partition}\" of {partition_size:#x} bytes"
    )]
    ImageTooLarge {
        /// The partition.
        partition: String,
        /// The size of the image.
        image_size: u64,
        /// The size of the partition.
        partition_size: u64,
    },
}

/// The message of an alignment that is not a power of two.
fn fmt_invalid_alignment(
    partition: &Option<String>,
    alignment: &u64,
    formatter: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    match partition {
        Some(partition) => write!(
            formatter,
            "the alignment {alignment:#x} of partition \"{partition}\" is not a power of two"
        ),
        None => write!(
            formatter,
            "the default flash alignment {alignment:#x} is not a power of two"
        ),
    }
}

/// The message of a partition that takes the remaining space and has none.
fn fmt_no_space(
    partition: &str,
    offset: &u64,
    limit: &u64,
    limited_by: &Option<String>,
    formatter: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    write!(
        formatter,
        "partition \"{partition}\" uses the remaining space but starts at {offset:#x}, and "
    )?;
    match limited_by {
        Some(next) => write!(
            formatter,
            "the next partition \"{next}\" starts at {limit:#x}"
        ),
        None => write!(formatter, "the flash ends at {limit:#x}"),
    }?;
    formatter.write_str(", so no space is left")
}

/// The message of a partition whose share of the remaining space rounds down to zero.
fn fmt_no_share(
    partition: &str,
    start: &u64,
    limit: &u64,
    step: &u64,
    set_by: &Option<String>,
    formatter: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    write!(
        formatter,
        "partition \"{partition}\" uses the remaining space, but its share of the free space from {start:#x} to {limit:#x} rounds down to zero bytes in steps of {step:#x}"
    )?;
    match set_by {
        Some(set_by) => write!(
            formatter,
            ", the alignment of partition \"{set_by}\" after it"
        ),
        None => Ok(()),
    }
}

/// Every problem found in a layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayoutErrors(pub Vec<LayoutError>);

impl fmt::Display for LayoutErrors {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            write!(formatter, "{error}")?;
        }
        Ok(())
    }
}

impl core::error::Error for LayoutErrors {}
