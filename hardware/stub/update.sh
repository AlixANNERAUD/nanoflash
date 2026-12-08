#!/bin/sh
# Downloads the flasher stubs of Espressif's esp-flasher-stub release, checks their SHA-256
# digests, writes the text and the data of each chip to crates/nanoflash-espressif/stub/ and
# their addresses to crates/nanoflash-espressif/src/stub/embedded.rs.
# Usage: hardware/stub/update.sh
# Needs curl, jq, base64 and sha256sum. STUB_DIRECTORY overrides where the downloads go
# (default target/stub).
#
# The script changes no file of the repository until every download has the expected digest
# and every output is written. It writes the outputs into a staging directory first, then moves
# them into place. Each move is a separate step: if a move fails, the binaries and the address
# table can come from different releases, so run the script again until it succeeds, and do not
# commit before that. It uses no pipe: `set -e` sees every failing step and stops it.
#
# The ESP32-P4 has two stubs, one for each chip revision, and nanoflash does not read the
# revision: the P4 stays on the ROM loader, and its stubs are not written.
set -eu

# A new release needs new digests, a new crates/nanoflash-espressif/stub/README.md and a new
# check on the boards in the loop.
RELEASE=v1.4.1

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

download=${STUB_DIRECTORY:-target/stub}
output=crates/nanoflash-espressif/stub
table=crates/nanoflash-espressif/src/stub/embedded.rs
staging=$download/staging

# The release name of each chip, its name in nanoflash, its variant of `Chip`, and the SHA-256
# digest of its release file, as GitHub reports it for the release assets.
chips="
esp32 esp32 Esp32 d615e54e50af5ac7348393cca5d8edb369df9840b2ace5d07a86c40d28e39bea
esp32s2 esp32-s2 Esp32S2 79644275b5db42c70941b69514f2785449fc85c1d6a9c89bc2cc4dc361e8e583
esp32s3 esp32-s3 Esp32S3 767c0ef61d864bb9524c52a2fa7ff5b144598c8df729b2cd31e84d8785e2d65b
esp32c2 esp32-c2 Esp32C2 90ab18ea7df3ff982f399f9bf764668b9187d4c6aad6f071d43e6b7df208a233
esp32c3 esp32-c3 Esp32C3 946b19aa447bd04ad9db232dec074e139c08541abc3f1b3baa279418855e0871
esp32c5 esp32-c5 Esp32C5 b7ca2d6e7acd64fd0a02d99e755b2e29c96df55470bffd294f457a9b22d17f01
esp32c6 esp32-c6 Esp32C6 66a943da9d4ed0da631b2c1fe62d30a64afafcab6202e78de9a82244b7f715d0
esp32h2 esp32-h2 Esp32H2 9d075440137dd7c71ed185bb933b69d54aadf5a08b714e03831cec77d80990f9
"

fail() {
    echo "$1" >&2
    exit 1
}

# An address of a release file as Rust writes it: 0x4038_0000.
address() {
    value=$(jq --exit-status --raw-output ".$2 | numbers" "$1") ||
        fail "$1 has no number $2"
    [ "$value" -ge 0 ] && [ "$value" -le 4294967295 ] ||
        fail "$1 has $2 = $value, outside the 32-bit address space"
    printf '0x%04X_%04X' $((value >> 16)) $((value & 0xFFFF))
}

# Writes the base64 field `$2` of the release file `$1` as the binary file `$3`.
decode() {
    jq --exit-status --raw-output ".$2 | strings" "$1" >"$3.base64" ||
        fail "$1 has no text field $2"
    base64 --decode "$3.base64" >"$3" || fail "the field $2 of $1 is not base64"
    rm -f "$3.base64"
    [ -s "$3" ] || fail "the field $2 of $1 is empty"
}

rm -rf "$staging"
mkdir -p "$download" "$staging/stub"

# 1. Download every release file and check every digest.
while read -r release name variant digest; do
    [ -n "$release" ] || continue
    file=$download/$release.json
    curl --fail --silent --show-error --location --output "$file" \
        "https://github.com/espressif/esp-flasher-stub/releases/download/$RELEASE/$release.json"
    actual=$(sha256sum "$file")
    if [ "${actual%% *}" != "$digest" ]; then
        rm -f "$file"
        fail "$file does not have the SHA-256 digest $digest"
    fi
done <<EOF
$chips
EOF

# 2. Write every output into the staging directory.
while read -r release name variant digest; do
    [ -n "$release" ] || continue
    file=$download/$release.json
    decode "$file" text "$staging/stub/$name.text.bin"
    decode "$file" data "$staging/stub/$name.data.bin"
    entry=$(address "$file" entry)
    text_start=$(address "$file" text_start)
    data_start=$(address "$file" data_start)
    cat >>"$staging/arms.rs" <<ARM
        Chip::$variant => Some(Stub {
            entry: $entry,
            text: Segment {
                address: $text_start,
                bytes: include_bytes!("../../stub/$name.text.bin"),
            },
            data: Segment {
                address: $data_start,
                bytes: include_bytes!("../../stub/$name.data.bin"),
            },
        }),
ARM
done <<EOF
$chips
EOF

cat >"$staging/embedded.rs" <<EOF
// Written by hardware/stub/update.sh from esp-flasher-stub $RELEASE: do not edit.

//! The flasher stubs of esp-flasher-stub $RELEASE (Apache-2.0 OR MIT), from
//! https://github.com/espressif/esp-flasher-stub/releases/tag/$RELEASE. \`stub/README.md\` gives
//! the digests and the licence.

use super::{Segment, Stub};
use crate::Chip;

/// The stub of \`chip\`; \`None\` for the ESP32-P4, which stays on the ROM loader.
pub(crate) fn for_chip(chip: Chip) -> Option<Stub<'static>> {
    match chip {
EOF
cat "$staging/arms.rs" >>"$staging/embedded.rs"
cat >>"$staging/embedded.rs" <<EOF
        Chip::Esp32P4 => None,
    }
}
EOF

# 3. Move the outputs into place.
mkdir -p "$output" "$(dirname "$table")"
mv -f "$staging"/stub/*.bin "$output/"
mv -f "$staging/embedded.rs" "$table"
rm -rf "$staging"
echo "wrote $output and $table from esp-flasher-stub $RELEASE"
