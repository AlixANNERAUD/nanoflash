//! The chips by their device identifier, with the pages of their flash.

/// A page of the flash: the smallest part that an erase changes. The reference manual of the
/// STM32F4 calls it a sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// The number of the page in an erase command.
    pub number: u16,
    /// The flash offset of its first byte.
    pub offset: u64,
    /// Its size in bytes.
    pub size: u64,
}

/// The pages of the flash of a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pages {
    /// Pages of one size.
    Uniform(u64),
    /// The sectors of the STM32F4: four of 16 KiB, one of 64 KiB, then sectors of 128 KiB.
    Sectors,
}

/// What the backend knows about the chips that share a device identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Chip {
    /// The device identifier that the bootloader gives (`Get ID`).
    pub identifier: u16,
    /// The name of the chip in a manifest.
    pub name: &'static str,
    /// Every chip with this identifier, the one of `name` included. The bootloader does not tell
    /// them apart.
    pub names: &'static [&'static str],
    /// The size of the largest flash of these chips.
    pub maximum_flash: u64,
    pages: Pages,
    /// The address of the register with the size of the flash in KiB, on 16 bits.
    pub(crate) flash_size_register: u32,
}

const KIB: u64 = 1024;

const fn f1(
    identifier: u16,
    names: &'static [&'static str],
    name: &'static str,
    maximum: u64,
    page: u64,
) -> Chip {
    Chip {
        identifier,
        name,
        names,
        maximum_flash: maximum * KIB,
        pages: Pages::Uniform(page * KIB),
        flash_size_register: 0x1fff_f7e0,
    }
}

const fn f4(
    identifier: u16,
    names: &'static [&'static str],
    name: &'static str,
    maximum: u64,
) -> Chip {
    Chip {
        identifier,
        name,
        names,
        maximum_flash: maximum * KIB,
        pages: Pages::Sectors,
        flash_size_register: 0x1fff_7a22,
    }
}

/// The chips that the backend knows: the STM32F1, and the STM32F4 with one bank of flash. The
/// STM32F42x, F43x, F469 and F479 are not here: their second bank numbers its sectors in another
/// way.
pub const CHIPS: &[Chip] = &[
    // Low, medium, high and XL density (RM0008).
    f1(
        0x412,
        &["stm32f101", "stm32f102", "stm32f103"],
        "stm32f103",
        32,
        1,
    ),
    f1(
        0x410,
        &["stm32f101", "stm32f102", "stm32f103"],
        "stm32f103",
        128,
        1,
    ),
    f1(0x414, &["stm32f101", "stm32f103"], "stm32f103", 512, 2),
    f1(0x430, &["stm32f101", "stm32f103"], "stm32f103", 1024, 2),
    // The connectivity line (RM0008).
    f1(0x418, &["stm32f105", "stm32f107"], "stm32f105", 256, 2),
    // The value line, medium and high density (RM0041).
    f1(0x420, &["stm32f100"], "stm32f100", 128, 1),
    f1(0x428, &["stm32f100"], "stm32f100", 512, 2),
    f4(
        0x413,
        &["stm32f405", "stm32f407", "stm32f415", "stm32f417"],
        "stm32f407",
        1024,
    ),
    f4(0x423, &["stm32f401"], "stm32f401", 256),
    f4(0x433, &["stm32f401"], "stm32f401", 512),
    f4(0x458, &["stm32f410"], "stm32f410", 128),
    f4(0x431, &["stm32f411"], "stm32f411", 512),
    f4(0x441, &["stm32f412"], "stm32f412", 1024),
    f4(0x421, &["stm32f446"], "stm32f446", 512),
    f4(0x463, &["stm32f413", "stm32f423"], "stm32f413", 1536),
];

impl Chip {
    /// The chip with this device identifier.
    pub fn from_identifier(identifier: u16) -> Option<&'static Chip> {
        CHIPS.iter().find(|chip| chip.identifier == identifier)
    }

    /// Whether `name`, the chip of a board, is one of these chips: `stm32f103` or a part number
    /// such as `STM32F103C8T6`.
    pub fn includes(&self, name: &str) -> bool {
        self.names.iter().any(|chip| {
            name.get(..chip.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(chip))
        })
    }

    /// The address and the length of the read that holds the flash size register. The STM32F4 gives
    /// the register only with the whole block of 256 bytes around it.
    pub(crate) fn flash_size_read(&self) -> (u32, usize) {
        match self.pages {
            Pages::Uniform(_) => (self.flash_size_register, 2),
            Pages::Sectors => (self.flash_size_register & !0xff, 256),
        }
    }

    /// The page that holds a flash offset below `maximum_flash`.
    pub fn page_at(&self, offset: u64) -> Option<Page> {
        if offset >= self.maximum_flash {
            return None;
        }
        // The number and the start of the first page of this size, and the size.
        let (first, start, size) = match self.pages {
            Pages::Uniform(size) => (0, 0, size),
            Pages::Sectors if offset < 64 * KIB => (0, 0, 16 * KIB),
            Pages::Sectors if offset < 128 * KIB => (4, 64 * KIB, 64 * KIB),
            Pages::Sectors => (5, 128 * KIB, 128 * KIB),
        };
        let index = offset.checked_sub(start)?.checked_div(size)?;
        Some(Page {
            number: u16::try_from(index).ok()?.checked_add(first)?,
            offset: index.checked_mul(size)?.checked_add(start)?,
            size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pages_of_every_chip_cover_its_flash() {
        for chip in CHIPS {
            assert!(chip.includes(chip.name), "{chip:?}");
            let mut offset = 0;
            let mut number = 0;
            while let Some(page) = chip.page_at(offset) {
                assert_eq!((page.number, page.offset), (number, offset), "{chip:?}");
                assert_eq!(chip.page_at(offset + page.size - 1), Some(page));
                offset += page.size;
                number += 1;
            }
            assert_eq!(offset, chip.maximum_flash, "{chip:?}");
        }
    }

    #[test]
    fn the_sectors_of_an_stm32f411() {
        let chip = Chip::from_identifier(0x431).unwrap();
        for (offset, number, start, size) in [
            (0xffff, 3, 0xc000, 0x4000),
            (0x1_0000, 4, 0x1_0000, 0x1_0000),
            (0x2_0000, 5, 0x2_0000, 0x2_0000),
            (0x7_ffff, 7, 0x6_0000, 0x2_0000),
        ] {
            let page = chip.page_at(offset).unwrap();
            assert_eq!((page.number, page.offset, page.size), (number, start, size));
        }
        assert_eq!(chip.page_at(0x8_0000), None);
    }

    #[test]
    fn a_chip_includes_its_part_numbers() {
        let chip = Chip::from_identifier(0x410).unwrap();
        for name in ["stm32f103", "STM32F103C8T6", "stm32f101"] {
            assert!(chip.includes(name), "{name}");
        }
        for name in [
            "stm32f10",
            "stm32f411",
            "",
            "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
        ] {
            assert!(!chip.includes(name), "{name}");
        }
        assert_eq!(Chip::from_identifier(0x419), None);
    }
}
