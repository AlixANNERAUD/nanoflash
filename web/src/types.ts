/**
 * A flashing protocol. Each is spoken by a WebAssembly module of its own, except the four AVR
 * protocols (`stk500v1`, `stk500v2`, `avr109` and `jtag2updi`), which share the `avr` module.
 * `dfu` is USB DFU (DfuSe, the system bootloader of an STM32 chip), `stm32-serial` is the serial
 * bootloader in the ROM of an STM32 (AN3155), `picoboot` is the boot ROM of an RP2040 or an RP2350
 * in BOOTSEL mode, and `flip` is FLIP v1, the DFU bootloader of an ATmega16U2 USB bridge: they talk
 * to a USB device over WebUSB, the other protocols to a serial port over Web Serial.
 */
export type Protocol =
  | "espressif"
  | "samba"
  | "stk500v1"
  | "stk500v2"
  | "avr109"
  | "jtag2updi"
  | "stm32-serial"
  | "dfu"
  | "picoboot"
  | "flip";

/** A WebAssembly module that flashes: the one of each protocol, `avr` for the AVR protocols. */
export type ModuleName = "espressif" | "samba" | "avr" | "stm32-serial" | "dfu" | "picoboot" | "flip";

/** How a protocol reaches its board: `serial` is Web Serial, `usb` is WebUSB. */
export type TransportKind = "serial" | "usb";

/** What the package needs from a Web Serial `SerialPort` (a mock fits as well). */
export interface SerialPortLike {
  open(options: { baudRate: number; bufferSize?: number; parity?: "none" | "even" }): Promise<void>;
  close(): Promise<void>;
  readonly readable: ReadableStream<Uint8Array> | null;
  readonly writable: WritableStream<Uint8Array> | null;
  setSignals(signals: { dataTerminalReady?: boolean; requestToSend?: boolean }): Promise<void>;
  getInfo(): { usbVendorId?: number; usbProductId?: number };
}

/** A filter of `navigator.serial.requestPort`. */
export interface SerialPortFilter {
  usbVendorId: number;
  usbProductId?: number;
}

/** What the package needs from a WebUSB `USBDevice` (a mock fits as well). */
export interface UsbDeviceLike {
  readonly vendorId: number;
  readonly productId: number;
  close(): Promise<void>;
}

/** A filter of `navigator.usb.requestDevice`. */
export interface UsbDeviceFilter {
  vendorId: number;
  productId?: number;
}

/** A step of a flash. `done` and `total` are in bytes. */
export interface ProgressEvent {
  stage: "connecting" | "erasing" | "writing" | "verifying" | "resetting";
  offset: number;
  done: number;
  total: number;
}

/** What `flash` does and where it reports. */
export interface FlashOptions {
  /** The port to use; else the user is asked to choose one. For a board that has a serial port. */
  port?: SerialPortLike;
  /**
   * The USB device to use; else the user is asked to choose one. For a board with the protocol
   * `dfu`, `picoboot` or `flip`. A page gets a device from `navigator.usb.requestDevice` in a click
   * handler.
   */
  device?: UsbDeviceLike;
  /** The board of the manifest to flash; else the one the chip is. */
  boardIdentifier?: string;
  /** Erase the whole flash first. */
  eraseAll?: boolean;
  /** Read back and check what was written (default `true`). */
  verify?: boolean;
  /**
   * The partition table that the chip must hold, for an Espressif board. The flash is refused
   * before the first erase when the chip holds another one (`wrong-partition-table`) or when it
   * cannot be compared (`partition-table-unreadable`).
   *
   * Nothing writes or erases the sector of the table. A table that the layout of the board
   * generates must be this one, whatever `0xFF` bytes pad each of the two, and it is not written.
   * The flash is refused with `invalid-expected-partition-table` when that table is another one,
   * when the files write or erase the table, or when the protocol has no partition table.
   */
  expectPartitionTable?: ExpectedPartitionTable;
  /** The baud rate to flash at. A USB device has none: a board with the protocol `dfu`, `picoboot` or `flip` refuses it. */
  baudRate?: number;
  onProgress?: (event: ProgressEvent) => void;
  onMessage?: (text: string) => void;
}

/** The partition table that a flash expects on an Espressif chip. */
export interface ExpectedPartitionTable {
  /**
   * The bytes of a whole table, with its MD5 entry or its end row: at most 4096, a multiple of
   * four. With its padding, the table of ESP-IDF has 3072.
   */
  bytes: Uint8Array;
  /** The flash offset of the table, a multiple of 4096 (default `0x8000`). */
  offset?: number;
}

/** What `buildUf2` builds and where it reports. */
export interface Uf2Options {
  /** The board of the manifest to build the file for, when it has several. */
  boardIdentifier?: string;
  /** Build a layout with `size = "detect"` for this flash size, such as "16 MiB". */
  flashSize?: string | number;
}

/** A UF2 file built for a board: copy it to the drive of the UF2 bootloader of the board. */
export interface Uf2File {
  /** The content of the file. */
  readonly bytes: Uint8Array;
  /** A name for the file: the identifier of the board, then `.uf2`. */
  readonly fileName: string;
}

/** What the device on a port is. */
export interface ChipInformation {
  protocol: Protocol;
  chip: string;
  flashSize: number | null;
  secureDownloadMode: boolean;
  usb: { vendor: number; product: number; serialNumber: string | null } | null;
  /** The lowest flash offset the bootloader writes, when it protects the flash below it. */
  writableFrom: number | null;
  /** The end of the flash the bootloader writes, when it sits at the top of the flash. */
  writableTo: number | null;
  /** Whether the bootloader erases from an offset to the end of flash, never a region alone. */
  erasesToEnd: boolean;
}

/** Something to know, which did not stop the flash. `message` is what to show. */
export type FlashWarning =
  | { kind: "partition-table-differs"; partition: string; message: string }
  | { kind: "partition-table-not-checked"; partition: string; message: string }
  | { kind: "not-verified-in-secure-download-mode"; message: string }
  /** The DFU device cannot send its flash back, so what was written was not read back. */
  | { kind: "not-verified-dfu"; message: string }
  /** The board stayed in its bootloader after the flash: the user has to reset it. */
  | { kind: "reset-failed"; message: string }
  /**
   * The bootloader (SAMD21) erased from the lowest image, `from`, to the end of flash, `to`;
   * `partitions` are those of the layout in that range that no image is written to.
   */
  | { kind: "erases-to-end"; from: number; to: number; partitions: string[]; message: string }
  /**
   * The chip has `flashSize` bytes of flash, more than the `minimumFlashSize` of its layout
   * (`size = "detect"`): `partitions` grew from their size on the minimum flash. On `espressif`,
   * the bootloader image must be built for this flash size or with flash size detection.
   */
  | {
      kind: "partitions-grew";
      flashSize: number;
      minimumFlashSize: number;
      partitions: { name: string; sizeAtMinimum: number; size: number }[];
      protocol: Protocol;
      message: string;
    }
  /** As `partitions-grew`: `partitions` start at another offset than on the minimum flash. */
  | {
      kind: "partitions-moved";
      flashSize: number;
      minimumFlashSize: number;
      partitions: { name: string; offsetAtMinimum: number; offset: number }[];
      message: string;
    }
  /** The chip did not tell its flash size: the layout stays resolved for its minimum. */
  | { kind: "flash-size-not-detected"; minimumFlashSize: number; message: string };

/** What `flash` did. */
export interface FlashReport {
  board: string;
  chip: ChipInformation;
  images: { label: string; offset: number; size: number }[];
  verified: boolean;
  warnings: FlashWarning[];
}

/** The space used and left in one partition. */
export interface PartitionReport {
  name: string;
  role: string;
  offset: number;
  end: number;
  size: number;
  /**
   * The minimum size the layout declares, for a partition that grows with the flash (`0` for
   * `remaining`); its size on the minimum flash may be larger.
   */
  minimumSize: number | null;
  /** The bytes above `minimumSize`, for a partition that grows with the flash. */
  growth: number | null;
  /** Whether its size depends on the flash of the chip (a layout with `size = "detect"`). */
  growsWithFlash: boolean;
  /** Whether its offset depends on the flash of the chip. */
  movesWithFlash: boolean;
  imageSize: number | null;
  headroom: number | null;
  headroomPercent: number | null;
}

/** The space used and left in every partition of a layout. */
export interface LayoutReport {
  flashSize: number;
  /** The minimum flash size of a layout with `size = "detect"`, else `null`. */
  minimumFlashSize: number | null;
  unallocated: number;
  partitions: PartitionReport[];
}

/** How `checkLayout` and `writeLayout` resolve a layout. */
export interface LayoutOptions {
  /** The flash size to resolve a layout with size = "detect" for, such as 16777216 or "16 MiB"; its minimum by default. */
  flashSize?: number | string;
}

/** What `writeLayout` writes. */
export type LayoutFormat = "espressif" | "mbr" | "linker" | "constants";
