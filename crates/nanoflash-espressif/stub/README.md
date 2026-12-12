# Espressif flasher stubs

These files are the flasher stubs of Espressif's esp-flasher-stub. A flasher stub is a small
program that the Espressif backend loads into the RAM of the chip through the ROM loader. It then
replaces the ROM loader for the rest of the session. The read of the backend uses it (writes and
erases stay on the ROM loader), unless the option `no_stub` is set. The feature `stub` of
`nanoflash-espressif` (`espressif-stub` of `nanoflash`) embeds them.

nanoflash does not build the stubs. They need the Xtensa and RISC-V GCC toolchains. The files
come from the release JSON files, unchanged.

## Source

- Project: <https://github.com/espressif/esp-flasher-stub>
- Release: [v1.4.1](https://github.com/espressif/esp-flasher-stub/releases/tag/v1.4.1), commit
  `c79b242586695bd7b199de6499f0ca89b32a3071`, with the library esp-stub-lib at commit
  `26e5798f1d9ab335072fa87102ec3314f87024a7`. espflash 4.7.0 uses the same release.
- Script: `hardware/stub/update.sh` downloads the release files, checks their SHA-256 digests,
  and writes `<chip>.text.bin`, `<chip>.data.bin` and `src/stub/embedded.rs` (the load addresses
  and the entry point of each chip).

| Chip | Release file | SHA-256 digest of the release file | Text (bytes) | Data (bytes) |
| --- | --- | --- | --- | --- |
| ESP32 | `esp32.json` | `d615e54e50af5ac7348393cca5d8edb369df9840b2ace5d07a86c40d28e39bea` | 6456 | 212 |
| ESP32-S2 | `esp32s2.json` | `79644275b5db42c70941b69514f2785449fc85c1d6a9c89bc2cc4dc361e8e583` | 6600 | 212 |
| ESP32-S3 | `esp32s3.json` | `767c0ef61d864bb9524c52a2fa7ff5b144598c8df729b2cd31e84d8785e2d65b` | 8668 | 264 |
| ESP32-C2 | `esp32c2.json` | `90ab18ea7df3ff982f399f9bf764668b9187d4c6aad6f071d43e6b7df208a233` | 5816 | 204 |
| ESP32-C3 | `esp32c3.json` | `946b19aa447bd04ad9db232dec074e139c08541abc3f1b3baa279418855e0871` | 5880 | 204 |
| ESP32-C5 | `esp32c5.json` | `b7ca2d6e7acd64fd0a02d99e755b2e29c96df55470bffd294f457a9b22d17f01` | 8104 | 216 |
| ESP32-C6 | `esp32c6.json` | `66a943da9d4ed0da631b2c1fe62d30a64afafcab6202e78de9a82244b7f715d0` | 7412 | 216 |
| ESP32-H2 | `esp32h2.json` | `9d075440137dd7c71ed185bb933b69d54aadf5a08b714e03831cec77d80990f9` | 5864 | 204 |

Limits:

- The ESP32-P4 has two stubs, one for each chip revision. nanoflash does not read the revision,
  so the ESP32-P4 stays on the ROM loader and has no file here.
- The ESP32-S3 release file also has a NAND flash plugin. It is not written: nanoflash does not
  load it.
- The stub clears its own uninitialised data (BSS), so the BSS address of the release file is
  not used.

## Licence

esp-flasher-stub and esp-stub-lib are licensed under the Apache License, Version 2.0 or the MIT
License, at your option. nanoflash distributes these files under the MIT License. The notice of
both projects is the following:

```text
MIT License

Copyright (c) 2025 Espressif Systems (Shanghai) CO LTD

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
