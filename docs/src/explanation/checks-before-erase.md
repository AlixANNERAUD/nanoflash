# Checks before the first erase

A flash that stops halfway leaves a board that does not boot. Most failures come from the inputs:
an image that is too large, a wrong offset, a partition that overlaps another, a file that is not
the expected one. nanoflash therefore reads and checks every input before it erases a byte. A
mistake in a manifest costs an error message, not a board in its bootloader.

## The order of the checks

1. **Before connecting**, when the board is known: every image and erase entry is read and
   checked. The checks are the digest, the alignment, the overlap, the partition, the layout and
   the address range of the protocol.
2. **After `connect`**, before the first erase: everything is checked again against the flash that
   the chip reports. Every image and erase entry must start at or after `writable_from` and end at
   or before `writable_to`. When the bootloader erases to the end of flash, every erase entry must
   end at the end of flash. The backend's `check_plan` must accept the whole flash in the order in
   which it is sent (the erase order of the Mega 2560).

Every error message names the partitions and the addresses involved. Addresses print as `0x`
hexadecimal. See [Errors and warnings](../reference/errors.md).

## Keep the partition table of the chip

A tool can write only a new application to an Espressif device in use, and keep the data of the
user. This is safe only when the partition table on the chip is the table that the application was
made for. Give `flash` that table: `--expect-partition-table <file>`, `expectPartitionTable` in
the browser API, or `FlashOptions::expect_partition_table` in the library. The offset is `0x8000`
unless you give another one.

- After the connection and the chip check, and before the first erase or write, nanoflash asks the
  chip for the MD5 digest of the bytes at the offset (`SPI_FLASH_MD5`), over the length of the
  given table, and compares it with the digest of the given bytes.
- The given bytes are a whole table: rows of 32 bytes that start with `AA 50`, one for each
  partition, then the MD5 entry (`EB EB`) or an end row (`FF FF`). After the MD5 entry, the bytes
  end, or hold more partition rows and an end row. Other bytes are
  `invalid-expected-partition-table`, before nanoflash connects. Without this, the first rows of a
  table would be the same as a chip that holds another one.
- The bootloader of ESP-IDF does not stop at the MD5 entry: it takes the rows after it as
  partitions too, up to an end row. So when the given bytes end at the MD5 entry, the chip must
  hold a row of `0xFF` after it, and the comparison includes this row.
- A different table is the error `wrong-partition-table`. A flash that cannot be compared is the
  error `partition-table-unreadable`: a ROM loader that refuses or gives no digest, secure
  download mode, flash encryption (the chip holds encrypted bytes) or a table past the end of the
  flash. A loader that does not answer in time gives `no-response`. In all these cases nothing was
  erased or written, and the board restarts its application.
- nanoflash does not write or erase the 4 KiB sector of the table. It refuses an image or an
  erase entry in the sector, and `--erase-all`, before it connects
  (`invalid-expected-partition-table`). An image that the manifest lists for the table is such a
  write, even when its bytes are the expected ones.
- A layout with a `partition-table` partition can keep it: the same board description writes a new
  device and updates a device in use. nanoflash compares the table that it generates from the
  layout with the given bytes, and then does not write it. The write would give no other bytes,
  and a power failure during it would leave the device without a table. The report does not list
  the table as written.
- The two tables are the same when they have the same entries and the same MD5 entry, at the same
  offset. The `0xFF` bytes after the MD5 entry do not count: the given bytes can be the table
  without padding, the 3 KiB table of ESP-IDF or a dump of the 4 KiB sector.
- A generated table that differs, or is at another offset, is
  `invalid-expected-partition-table`, before nanoflash connects. With `size = "detect"`, the table
  can depend on the flash of the chip, for example with a partition of the size `remaining`. It is
  then compared after the connection, before the first erase. The same applies to a manifest with
  several candidate boards.
- nanoflash compares the table only. The caller makes sure that the images suit it: an image at a
  wrong offset is written there.
- The other protocols have no partition table and refuse the option
  (`invalid-expected-partition-table`).

## What `flash` writes

- It writes exactly the images that the manifest lists, plus the partition table generated from
  the layout when the layout has a `partition-table` partition and no manifest image targets it.
- A manifest image that targets that partition wins, and `layout check` warns when it differs from
  the generated table. In a layout whose partitions grow or move with the flash, such an image is
  refused (`partition-table-image-for-detected-flash`): no fixed table fits every chip.
- It does not initialise `otadata` and does not patch the Espressif bootloader header (flash size,
  mode, frequency). Both are image formats, which nanoflash leaves to the caller. A manifest that
  wants `otadata` reset lists an image for it, or an `erase` entry for its partition.

## What `flash` erases

It erases only the regions that it writes, rounded to the erase unit, except on the SAMD21 (see
below). `--erase-all` (and `eraseAll: true` in the browser API) erases the flash first, from the
lowest offset that the bootloader writes (`writable_from`, which `connect` reports) to the end. A
bootloader that the chip protects, such as SAM-BA's, is never erased. Data partitions such as NVS
or storage are not touched unless an image or an erase entry targets them, again except on the
SAMD21.

### SAM-BA

Arduino's `X` command depends on the chip:

- **nRF52840 (Nano 33 BLE):** `X` erases nothing. Each write erases the 4 KiB pages that it
  programs. An erase entry or `--erase-all` writes `0xFF` over its pages.
- **SAMD21:** `X` erases from its address to the end of flash. A write erases from the lowest
  written address to the end of flash, so everything stored after the lowest image is gone, data
  partitions included. nanoflash says so in its progress messages and adds an `erases-to-end`
  warning to the report, which names the partitions of the layout that it erased and that no image
  is written to. Erase entries must end at the end of flash, and images are written in order of
  offset.

### AVR

Before accepting a session the backend checks the signature against the protocol: ATmega328P
for STK500v1, ATmega2560 for STK500v2, ATmega32U4 for AVR109 and ATmega4809 for JTAG2UPDI.
Recognising a different AVR chip is not enough: addressing and erase rules depend on the pair.

The STK500v1, STK500v2 and AVR109 bootloaders have no usable chip erase: Optiboot ignores it, and
Arduino never sends it. On these bootloaders, "erased" means "programmed with `0xFF`".

- Optiboot, ATmegaBOOT and Caterina erase each page as they program it. An erase entry or
  `--erase-all` programs `0xFF` over its pages.
- The bootloader sits at the top of the flash, which `connect` reports as `writable_to` (`0x7E00`
  on an Uno with Optiboot). Nothing at or above it is written. `--erase-all` stops at
  `writable_to`, or at the bootloader partition of the layout above the application when that
  partition starts lower. The layout of the Nano keeps 2 KiB for the old bootloader, while
  Optiboot takes 512 bytes.
- The Nano Every has no bootloader: JTAG2UPDI programs its ATmega4809 over UPDI, so `writable_to`
  is the whole 48 KiB. The bridge writes a page without erasing it, so the backend erases each page
  (`CMND_XMEGA_ERASE`) before it writes it. An erase of the whole flash is one chip erase, which
  also erases the EEPROM unless the EESAVE fuse is set; any other erase entry erases its pages.
- The wiring bootloader of the Mega 2560 (STK500v2) erases one page per page programmed. Its erase
  address starts at `0x0` and moves on by one page each time, wherever the programmed page goes. It
  erases nothing from its `APP_END`, `0x3C000` (16 KiB under the end of flash, twice its 8 KiB). So
  `writable_to` is `0x3C000`. Before the first erase or write, the backend replays that address over
  the whole flash (`--erase-all`, the erase entries, then the images in order of offset). Images
  must start at `0x0` and follow each other, and an erase entry must start at `0x0`, unless
  `--erase-all` erased every page first. A flash that breaks the order is refused before anything
  is written.

### STM32 serial bootloader

The bootloader erases pages: 1 KiB or 2 KiB on the STM32F1, sectors of 16 KiB to 128 KiB on the
STM32F4. nanoflash erases the pages of each image, the last one whole, and refuses a layout in
which another partition starts in that last page. It never sends the mass erase. The bootloader
reports no error for a page with a write protection, so nanoflash reads the first 256 bytes of
each erased page and checks that they are blank.

### PICOBOOT

The boot ROM of the RP2040 and of the RP2350 erases sectors of 4 KiB. nanoflash erases the sectors of each image, the last one whole,
and refuses a layout in which another partition starts in that last sector. The boot ROM does not
tell the size of the flash, so `--erase-all` and the checks use the size of the layout. `connect`
reports the end of the flash that PICOBOOT can use as `writable_to`, and `--erase-all` stops there. It
is 16 MiB on the RP2040, and the limit of the boot ROM on the RP2350 (16 MiB by default). `connect`
also tells the chip from the version of the boot ROM, and a board entry with the other chip is
refused. nanoflash refuses a UF2 file of another chip too. A binary, Intel HEX or ELF file does not
tell its chip, so nanoflash cannot check it.

After these checks and before the first erase, the backend reads the flash and compares it with
itself. A chip that repeats itself before the end of the plan is smaller than the layout says, and
the flash is refused. The guide [Flash an RP2350 board](../how-to/flash-an-rp2350-board.md#the-size-of-the-flash)
has the limits of this check.

## Layouts that detect the flash size

A layout with `size = "detect"` describes partitions that grow or move with the flash of the chip.
[Growable partitions](growable-partitions.md) explains the rules. For flashing, they add these
steps:

- **Resolution at connect.** Before connecting, the layout is resolved for its minimum, and every
  input is checked against it, image sizes included. An image larger than its partition on the
  minimum is refused, even for a chip with more flash. Every prepared image remembers how it was
  placed (by partition, by offset, or the generated table), and every erase entry the partition
  that it names. Right after `connect`, before any check against the chip and any erase, the layout
  is resolved again for the flash that the chip reports:
  - a chip below the minimum fails with `flash-too-small`;
  - a chip that reports no size (secure download mode, an unknown flash identifier) keeps the
    minimum with a `flash-size-not-detected` warning;
  - a chip of exactly the minimum changes nothing;
  - a larger chip moves the images and erase entries that name a partition to where it now is,
    generates the partition table again for that size, and runs the checks of the plan again.

  Then come the checks against the chip (`writable_from`, `writable_to`, erases to the end of
  flash) and the backend's `check_plan`, on the new places.
- **Inputs tied to an offset.** An image or an erase entry given by offset, an Intel HEX image, an
  ELF image decoded into flat segments and a manifest image of the partition table cannot follow
  the chip. The addresses of Intel HEX and ELF images are in the file, even when the manifest names
  their partition. Such an input may not overlap a partition that moves with the flash
  (`fixed-offset-on-moving-partition`): it would stay where the partition was on the minimum. This
  is checked before connecting against the minimum, and again after the resolution for the chip,
  because a partition that moves by a whole step can cover what was the unallocated end of the
  flash on the minimum. Images and erase entries that name a partition follow it.
- **Warnings.** `partitions-grew` names each partition that is larger than on the minimum, with
  both sizes. On the Espressif protocol it adds that the bootloader image must be built for that
  flash size or with flash size detection, because ESP-IDF applications use the flash size of the
  bootloader header, which nanoflash does not patch. The chip refuses a bootloader header that
  names more flash than it has. `partitions-moved` names each partition that starts elsewhere than
  on the minimum: data that a firmware wrote for another flash size is not where the layout now
  puts it. `flash-size-not-detected` says that the minimum was kept. Each warning is also sent as a
  progress message when it happens. The report lists the warnings of the image preparation, then
  these, then `erases-to-end`, then `not-verified-in-secure-download-mode`.
- **The bootloaders.** The layout describes the whole flash that the chip reports. On AVR that size
  includes the bootloader at the top, so a partition that grows to the end of the flash covers it.
  An erase entry or an image that reaches into it is refused by the `writable_to` check, before
  any erase. On the SAMD21, erase entries must end at the end of flash. A partition that grows in
  steps or up to a `maximum` may stop short of it on a larger chip, and an erase entry for it is
  then refused before any erase. A lone `remaining` partition at the end of the layout fills to the
  end of the flash on every chip.
