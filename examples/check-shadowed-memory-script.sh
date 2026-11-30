#!/bin/sh
# Checks that the linker refuses a memory.x that appears after a build.
#
# Cargo does not rerun the build script when a file that it never listed appears, so the check
# of the build script does not see the file. The guard script of nanoflash must fail the link.
# Run it after a successful build of the package in the directory of the first argument, with
# the build command in the remaining arguments.
#
# Usage: check-shadowed-memory-script.sh <package directory> <build command...>
set -eu

directory=$1
shift
shadow=$directory/memory.x
if [ -e "$shadow" ]; then
    echo "error: $shadow exists, remove it first" >&2
    exit 1
fi
trap 'rm -f "$shadow"' EXIT INT TERM

# A memory.x with other regions.
cat > "$shadow" <<'END'
MEMORY
{
  FLASH : ORIGIN = 0x00000000, LENGTH = 0x00001000
  RAM : ORIGIN = 0x20000000, LENGTH = 0x00001000
}
END
# Cargo links again only when the package changed.
touch "$directory/src/main.rs"

if output=$(cd "$directory" && "$@" 2>&1); then
    echo "error: the link succeeded with a memory.x in $directory" >&2
    exit 1
fi
case $output in
    *"nanoflash_memory_guard.x"*"__nanoflash_memory_x"*) ;;
    *)
        echo "error: the link failed, but not with the message of the guard:" >&2
        echo "$output" >&2
        exit 1
        ;;
esac
echo "ok: the link refuses a memory.x in $directory"
