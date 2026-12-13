// The grammar of a DfuSe memory layout string comes from STMicroelectronics' application note
// AN3156 (USB DFU protocol used in the STM32 bootloader) and the DfuSe specification, and from
// observing dfu-util (GPL-2.0-or-later) and dfu-core; behaviour references only, no code is taken
// from any of them.

//! The memory layout string of a DfuSe alternate setting, such as
//! `@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg`.
//!
//! A DfuSe device has one alternate setting for each memory. The name of the setting says where
//! the memory starts and how it is divided into pages. The string comes from the device, so the
//! parser treats it as hostile: it checks every number, keeps runs of equal pages and never one
//! entry per page, bounds the number of regions and runs, and never indexes a string.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// The number of regions that the parser keeps (an address with its runs of pages).
pub const MAXIMUM_REGIONS: usize = 8;
/// The number of runs that the parser keeps for one region.
pub const MAXIMUM_RUNS: usize = 64;
/// DfuSe addresses are 32 bits wide: no page ends above this address.
const ADDRESS_LIMIT: u64 = 1 << 32;

/// Why a memory layout string is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutError {
    /// The string does not start with `@`.
    NoPrefix,
    /// The string does not follow the grammar.
    Malformed,
    /// A number is not decimal or hexadecimal, or does not fit in 64 bits.
    Number,
    /// A count or a size is zero.
    Zero,
    /// A page is smaller than 2 bytes, the fewest bytes that a device takes in one block.
    SmallPage,
    /// A region reaches above the 32-bit address space, or the sizes overflow.
    AddressRange,
    /// The string has no region, a region has no run, or a region has more runs than this
    /// crate keeps.
    Count,
    /// Two regions overlap, or they are not in ascending order.
    Overlap,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            LayoutError::NoPrefix => "does not start with @",
            LayoutError::Malformed => "does not follow the DfuSe grammar",
            LayoutError::Number => "has a number that is not valid",
            LayoutError::Zero => "has a count or a size of zero",
            LayoutError::SmallPage => "has a page of 1 byte",
            LayoutError::AddressRange => "reaches above the 32-bit address space",
            LayoutError::Count => "has no region, no run, or too many",
            LayoutError::Overlap => "has regions that overlap or are not in ascending order",
        })
    }
}

/// What the device allows on a page: the letter `a` to `g` of the string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attributes(u8);

impl Attributes {
    /// The attributes of a letter from `a` to `g`.
    fn from_letter(letter: char) -> Option<Attributes> {
        let value = (u32::from(letter).checked_sub(u32::from('a'))?).checked_add(1)?;
        u8::try_from(value)
            .ok()
            .filter(|value| *value <= 7)
            .map(Attributes)
    }

    /// The bit field: bit 0 readable, bit 1 erasable, bit 2 writable.
    pub fn bits(&self) -> u8 {
        self.0
    }

    /// The host can read the page.
    pub fn readable(&self) -> bool {
        self.0 & 1 != 0
    }

    /// The host can erase the page.
    pub fn erasable(&self) -> bool {
        self.0 & 2 != 0
    }

    /// The host can write the page.
    pub fn writable(&self) -> bool {
        self.0 & 4 != 0
    }
}

/// `count` pages of `size` bytes with the same attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// The number of pages.
    pub count: u64,
    /// The size of one page in bytes.
    pub size: u64,
    /// What the host can do with the pages.
    pub attributes: Attributes,
}

/// One page of a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// The address of the first byte.
    pub start: u64,
    /// The address after the last byte.
    pub end: u64,
    /// What the host can do with the page.
    pub attributes: Attributes,
}

/// A part of a memory: an address and the runs of pages from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRegion {
    /// The address of the first page.
    pub address: u64,
    /// The runs of pages, in ascending order of address.
    pub runs: Vec<Run>,
}

impl MemoryRegion {
    /// The size of the region in bytes. The parser checks that it fits in the address space.
    pub fn size(&self) -> u64 {
        self.runs.iter().fold(0u64, |size, run| {
            size.saturating_add(run.count.saturating_mul(run.size))
        })
    }

    /// The address after the last byte of the region.
    pub fn end(&self) -> u64 {
        self.address.saturating_add(self.size())
    }

    /// The page that holds `address`, or `None` when the region does not hold it.
    pub fn page_at(&self, address: u64) -> Option<Page> {
        let mut start = self.address;
        for run in &self.runs {
            let end = start.checked_add(run.count.checked_mul(run.size)?)?;
            if address >= start && address < end {
                let index = address.checked_sub(start)?.checked_div(run.size)?;
                let page_start = start.checked_add(index.checked_mul(run.size)?)?;
                return Some(Page {
                    start: page_start,
                    end: page_start.checked_add(run.size)?,
                    attributes: run.attributes,
                });
            }
            start = end;
        }
        None
    }

    /// The first stretch of pages that the host can write, as the address of its start and the
    /// address after its end. Consecutive writable runs are one stretch.
    pub fn first_writable_stretch(&self) -> Option<(u64, u64)> {
        let mut address = self.address;
        let mut stretch: Option<(u64, u64)> = None;
        for run in &self.runs {
            let end = address.saturating_add(run.count.saturating_mul(run.size));
            if run.attributes.writable() {
                stretch = Some((stretch.map_or(address, |(start, _)| start), end));
            } else if stretch.is_some() {
                break;
            }
            address = end;
        }
        stretch
    }
}

/// The layout of one memory of a DfuSe device: the name of the alternate setting and its regions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryLayout {
    /// The name, such as `Internal Flash`, without the `@` and the surrounding spaces.
    pub name: String,
    /// The regions, in ascending order of address, without overlap.
    pub regions: Vec<MemoryRegion>,
}

impl MemoryLayout {
    /// The region that holds `address`.
    pub fn region_at(&self, address: u64) -> Option<&MemoryRegion> {
        self.regions
            .iter()
            .find(|region| address >= region.address && address < region.end())
    }
}

/// Reads a decimal number, or a hexadecimal one with the prefix `0x`. Signs and spaces are not
/// accepted.
fn number(text: &str) -> Result<u64, LayoutError> {
    let text = text.trim();
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hexadecimal) => (hexadecimal, 16),
        None => (text, 10),
    };
    if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
        return Err(LayoutError::Number);
    }
    u64::from_str_radix(digits, radix).map_err(|_| LayoutError::Number)
}

/// Reads a run: `<count>*<size><unit><attribute>`, with the unit ` `, `B`, `K` or `M`.
fn run(text: &str) -> Result<Run, LayoutError> {
    let (count, rest) = text.trim().split_once('*').ok_or(LayoutError::Malformed)?;
    let digits_end = rest
        .char_indices()
        .find_map(|(index, character)| (!character.is_ascii_digit()).then_some(index))
        .ok_or(LayoutError::Malformed)?;
    let size = rest.get(..digits_end).ok_or(LayoutError::Malformed)?;
    let mut tail = rest
        .get(digits_end..)
        .ok_or(LayoutError::Malformed)?
        .chars();
    let (Some(unit), Some(letter), None) = (tail.next(), tail.next(), tail.next()) else {
        return Err(LayoutError::Malformed);
    };
    let unit: u64 = match unit {
        ' ' | 'B' => 1,
        'K' => 1 << 10,
        'M' => 1 << 20,
        _ => return Err(LayoutError::Malformed),
    };
    let attributes = Attributes::from_letter(letter).ok_or(LayoutError::Malformed)?;
    let (count, size) = (number(count)?, number(size)?);
    if count == 0 || size == 0 {
        return Err(LayoutError::Zero);
    }
    let size = size.checked_mul(unit).ok_or(LayoutError::AddressRange)?;
    // A block of data holds at least 2 bytes, and a read or a write of a last byte uses its
    // neighbour in the same page, so a page holds at least 2 bytes.
    if size < 2 {
        return Err(LayoutError::SmallPage);
    }
    // A run that is longer than the address space cannot be valid.
    if count
        .checked_mul(size)
        .is_none_or(|length| length > ADDRESS_LIMIT)
    {
        return Err(LayoutError::AddressRange);
    }
    Ok(Run {
        count,
        size,
        attributes,
    })
}

/// Reads the memory layout string of an alternate setting of a DfuSe device.
pub fn parse_memory_layout(text: &str) -> Result<MemoryLayout, LayoutError> {
    let text = text.strip_prefix('@').ok_or(LayoutError::NoPrefix)?;
    let mut parts = text.split('/');
    let name = parts
        .next()
        .ok_or(LayoutError::Malformed)?
        .trim()
        .to_string();
    let mut regions: Vec<MemoryRegion> = Vec::new();
    while let Some(address) = parts.next() {
        let runs = parts.next().ok_or(LayoutError::Malformed)?;
        let address = number(address)?;
        if regions.len() >= MAXIMUM_REGIONS || runs.split(',').count() > MAXIMUM_RUNS {
            return Err(LayoutError::Count);
        }
        let runs = runs.split(',').map(run).collect::<Result<Vec<_>, _>>()?;
        let region = MemoryRegion { address, runs };
        // The sizes do not overflow, and the region stays in the address space. `size` and `end`
        // of the region rely on this check.
        region
            .runs
            .iter()
            .try_fold(address, |end, run| {
                end.checked_add(run.count.checked_mul(run.size)?)
            })
            .filter(|end| *end <= ADDRESS_LIMIT)
            .ok_or(LayoutError::AddressRange)?;
        // The regions go up, and do not touch each other's pages.
        if regions.last().is_some_and(|last| last.end() > address) {
            return Err(LayoutError::Overlap);
        }
        regions.push(region);
    }
    if regions.is_empty() {
        return Err(LayoutError::Count);
    }
    Ok(MemoryLayout { name, regions })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;
    use proptest::prelude::*;

    const F411_FLASH: &str = "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg";

    fn run_of(count: u64, size: u64, bits: u8) -> Run {
        Run {
            count,
            size,
            attributes: Attributes(bits),
        }
    }

    #[test]
    fn reads_the_internal_flash_of_an_stm32f411() {
        let layout = parse_memory_layout(F411_FLASH).unwrap();
        assert_eq!(layout.name, "Internal Flash");
        assert_eq!(layout.regions.len(), 1);
        let region = &layout.regions[0];
        assert_eq!(region.address, 0x0800_0000);
        assert_eq!(
            region.runs,
            vec![
                run_of(4, 16 * 1024, 7),
                run_of(1, 64 * 1024, 7),
                run_of(3, 128 * 1024, 7)
            ]
        );
        assert_eq!(region.size(), 512 * 1024);
        assert_eq!(region.end(), 0x0808_0000);
        assert!(layout.region_at(0x0807_ffff).is_some());
        assert!(layout.region_at(0x0808_0000).is_none());
        assert!(layout.region_at(0x07ff_ffff).is_none());
    }

    #[test]
    fn reads_the_other_memories_of_an_stm32() {
        // The unit is a space, so the attribute follows it: `016 e` is 16 bytes, readable and
        // writable but not erasable.
        let option_bytes = parse_memory_layout("@Option Bytes  /0x1FFFC000/01*016 e").unwrap();
        assert_eq!(option_bytes.regions[0].address, 0x1fff_c000);
        assert_eq!(option_bytes.regions[0].runs, vec![run_of(1, 16, 5)]);
        let otp = parse_memory_layout("@OTP Memory /0x1FFF7800/01*512 e,01*016 e").unwrap();
        assert_eq!(
            otp.regions[0].runs,
            vec![run_of(1, 512, 5), run_of(1, 16, 5)]
        );
        let feature = parse_memory_layout("@Device Feature/0xFFFF0000/01*004 e").unwrap();
        assert_eq!(feature.regions[0].address, 0xffff_0000);
        assert_eq!(feature.regions[0].end(), 0xffff_0004);
    }

    #[test]
    fn reads_several_regions_and_every_unit() {
        let layout =
            parse_memory_layout("@Flash/0x08000000/02*1Kg/0x08010000/1*1Mg/0x20000000/8*64Be")
                .unwrap();
        assert_eq!(layout.regions.len(), 3);
        assert_eq!(layout.regions[1].runs, vec![run_of(1, 1 << 20, 7)]);
        assert_eq!(layout.regions[2].runs, vec![run_of(8, 64, 5)]);
        assert_eq!(layout.regions[2].address, 0x2000_0000);
        // The decimal form of an address is accepted too.
        assert_eq!(
            parse_memory_layout("@x/134217728/1*1Ka").unwrap().regions[0].address,
            0x0800_0000
        );
    }

    #[test]
    fn the_attribute_letters_are_a_bit_field() {
        let attributes = |letter| Attributes::from_letter(letter).unwrap();
        assert_eq!(attributes('a').bits(), 1);
        assert!(attributes('a').readable() && !attributes('a').erasable());
        assert!(attributes('b').erasable() && !attributes('b').readable());
        assert!(attributes('d').writable() && !attributes('d').erasable());
        assert_eq!(attributes('g').bits(), 7);
        assert!(Attributes::from_letter('h').is_none());
        assert!(Attributes::from_letter('A').is_none());
        assert!(Attributes::from_letter('\u{0}').is_none());
    }

    #[test]
    fn finds_the_page_of_an_address() {
        let layout = parse_memory_layout(F411_FLASH).unwrap();
        let region = &layout.regions[0];
        let page = region.page_at(0x0800_0001).unwrap();
        assert_eq!((page.start, page.end), (0x0800_0000, 0x0800_4000));
        let page = region.page_at(0x0800_c000).unwrap();
        assert_eq!((page.start, page.end), (0x0800_c000, 0x0801_0000));
        // The 64 KiB page, then the first 128 KiB page.
        let page = region.page_at(0x0801_0000).unwrap();
        assert_eq!((page.start, page.end), (0x0801_0000, 0x0802_0000));
        let page = region.page_at(0x0803_ffff).unwrap();
        assert_eq!((page.start, page.end), (0x0802_0000, 0x0804_0000));
        let page = region.page_at(0x0807_ffff).unwrap();
        assert_eq!(page.end, 0x0808_0000);
        assert_eq!(region.page_at(0x0808_0000), None);
        assert_eq!(region.page_at(0x07ff_ffff), None);
    }

    #[test]
    fn finds_the_first_writable_stretch() {
        let stretch =
            |text: &str| parse_memory_layout(text).unwrap().regions[0].first_writable_stretch();
        assert_eq!(stretch(F411_FLASH), Some((0x0800_0000, 0x0808_0000)));
        // A bootloader of 8 KiB that is only readable, then two writable runs, then a read-only
        // page and a writable one: the first stretch ends at the read-only page.
        assert_eq!(
            stretch("@Flash/0x08000000/01*8Ka,02*4Kg,01*4Kg,01*4Ka,01*4Kg"),
            Some((0x0800_2000, 0x0800_5000))
        );
        assert_eq!(stretch("@Flash/0x08000000/01*8Ka"), None);
    }

    #[test]
    fn refuses_strings_that_do_not_follow_the_grammar() {
        let error = |text: &str| parse_memory_layout(text).unwrap_err();
        assert_eq!(error(""), LayoutError::NoPrefix);
        assert_eq!(error("Flash/0x0/1*1Ka"), LayoutError::NoPrefix);
        assert_eq!(error("@"), LayoutError::Count);
        assert_eq!(error("@Flash"), LayoutError::Count);
        assert_eq!(error("@Flash/0x08000000"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*1K"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*1Kgg"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*1Xg"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*1Kh"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/0x08000000/*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/0x08000000/1*1Kg,"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x08000000/1*1Kg/"), LayoutError::Malformed);
        assert_eq!(error("@Flash/0x/1*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/-1/1*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/+1/1*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/0xg/1*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/0x08000000/-1*1Kg"), LayoutError::Number);
        assert_eq!(error("@Flash/0x08000000/0*1Kg"), LayoutError::Zero);
        assert_eq!(error("@Flash/0x08000000/1*0Kg"), LayoutError::Zero);
        assert_eq!(error("@Flash/0x00000000/1*001Ba"), LayoutError::SmallPage);
        assert_eq!(error("@Flash/0x08000000/4*1 g"), LayoutError::SmallPage);
        assert!(parse_memory_layout("@Flash/0x08000000/4*2Bg").is_ok());
        // Multi-byte characters never split a string.
        assert_eq!(
            error("@Flash/0x08000000/1*1\u{e9}g"),
            LayoutError::Malformed
        );
        assert_eq!(
            error("@Flash/0x08000000/1*1K\u{e9}"),
            LayoutError::Malformed
        );
        assert_eq!(error("@Flash/0x08000000/\u{e9}*1Kg"), LayoutError::Number);
    }

    #[test]
    fn refuses_sizes_that_overflow() {
        let error = |text: &str| parse_memory_layout(text).unwrap_err();
        // More digits than 64 bits hold, and products that overflow.
        assert_eq!(
            error("@F/0x0/99999999999999999999999*1Kg"),
            LayoutError::Number
        );
        assert_eq!(
            error("@F/0x0/18446744073709551615*18446744073709551615Kg"),
            LayoutError::AddressRange
        );
        assert_eq!(error("@F/0x0/4294967296*1Kg"), LayoutError::AddressRange);
        assert_eq!(
            error("@F/0x0/1*18446744073709551615Mg"),
            LayoutError::AddressRange
        );
        // The 32-bit address space: a region may end at 2^32 but not above it.
        assert!(parse_memory_layout("@F/0xFFFFF000/1*4Kg").is_ok());
        assert_eq!(error("@F/0xFFFFF000/1*5Kg"), LayoutError::AddressRange);
        assert_eq!(error("@F/0x100000000/1*1Kg"), LayoutError::AddressRange);
        assert_eq!(
            error("@F/0xFFFFFFFFFFFFFFFF/1*1Kg"),
            LayoutError::AddressRange
        );
        assert_eq!(
            error("@F/0x0/1*4Mg,1*1Mg,4096*1Mg"),
            LayoutError::AddressRange
        );
    }

    #[test]
    fn bounds_the_regions_and_the_runs() {
        let runs = |count: usize| vec!["1*1Kg"; count].join(",");
        assert!(parse_memory_layout(&format!("@F/0x0/{}", runs(MAXIMUM_RUNS))).is_ok());
        assert_eq!(
            parse_memory_layout(&format!("@F/0x0/{}", runs(MAXIMUM_RUNS + 1))),
            Err(LayoutError::Count)
        );
        let regions = |count: usize| {
            (0..count)
                .map(|index| format!("/{}/1*1Kg", 0x1000 * index))
                .collect::<String>()
        };
        assert!(parse_memory_layout(&format!("@F{}", regions(MAXIMUM_REGIONS))).is_ok());
        assert_eq!(
            parse_memory_layout(&format!("@F{}", regions(MAXIMUM_REGIONS + 1))),
            Err(LayoutError::Count)
        );
        // A text with a million commas allocates one run at most before it fails.
        let hostile = format!("@F/0x0/{}", ",".repeat(1_000_000));
        assert_eq!(parse_memory_layout(&hostile), Err(LayoutError::Count));
    }

    #[test]
    fn refuses_regions_that_overlap_or_go_down() {
        let error = |text: &str| parse_memory_layout(text).unwrap_err();
        assert_eq!(
            error("@F/0x08000000/2*1Kg/0x08000400/1*1Kg"),
            LayoutError::Overlap
        );
        assert_eq!(
            error("@F/0x08001000/1*1Kg/0x08000000/1*1Kg"),
            LayoutError::Overlap
        );
        assert!(parse_memory_layout("@F/0x08000000/2*1Kg/0x08000800/1*1Kg").is_ok());
    }

    #[test]
    fn a_huge_page_count_does_not_allocate_pages() {
        // 2^20 pages of two bytes: the parser keeps one run.
        let layout = parse_memory_layout("@F/0x0/1048576*2 g").unwrap();
        assert_eq!(layout.regions[0].runs.len(), 1);
        assert_eq!(layout.regions[0].size(), 1 << 21);
        assert_eq!(
            layout.regions[0].page_at((1 << 21) - 1).unwrap().start,
            (1 << 21) - 2
        );
    }

    proptest! {
        // No text makes the parser panic.
        #[test]
        fn no_text_makes_the_parser_panic(text in "\\PC*") {
            let _ = parse_memory_layout(&text);
        }

        // Texts made of the characters of the grammar come nearer to a valid string.
        #[test]
        fn no_near_valid_text_makes_the_parser_panic(text in "@[A-Za-z /0-9x*,KMBa-h]{0,120}") {
            if let Ok(layout) = parse_memory_layout(&text) {
                for region in &layout.regions {
                    prop_assert!(region.end() <= ADDRESS_LIMIT);
                    prop_assert!(region.runs.len() <= MAXIMUM_RUNS);
                    // A page of the region is found for its first and last byte.
                    prop_assert!(region.page_at(region.address).is_some());
                    prop_assert!(region.page_at(region.end() - 1).is_some());
                    prop_assert!(region.page_at(region.end()).is_none());
                }
            }
        }

        // A string built from numbers gives the numbers back.
        #[test]
        fn a_built_string_gives_its_numbers_back(
            address in 0u64..0x8000_0000,
            runs in proptest::collection::vec((1u64..16, 2u64..16, 0usize..3, 0u8..7), 1..8),
        ) {
            let units = [(' ', 1u64), ('K', 1024), ('M', 1 << 20)];
            let body = runs
                .iter()
                .map(|(count, size, unit, letter)| {
                    format!("{count}*{size}{}{}", units[*unit].0, char::from(b'a' + letter))
                })
                .collect::<Vec<_>>()
                .join(",");
            let layout = parse_memory_layout(&format!("@Test/{address:#x}/{body}")).unwrap();
            let region = &layout.regions[0];
            prop_assert_eq!(region.address, address);
            prop_assert_eq!(region.runs.len(), runs.len());
            let size: u64 = runs
                .iter()
                .map(|(count, size, unit, _)| count * size * units[*unit].1)
                .sum();
            prop_assert_eq!(region.size(), size);
            prop_assert_eq!(region.end(), address + size);
        }
    }
}
