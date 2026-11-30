//! Writes the constants of the layout and the whole `memory.x` that `cortex-m-rt` includes, from
//! the board that `[package.metadata.nanoflash]` names.

fn main() {
    // The RAM is not a partition: it is given here. The firmware has no `memory.x` of its own,
    // and `generate` refuses one.
    nanoflash::build::Build::package()
        .memory("RAM", 0x2000_0000, 256 * 1024)
        .generate()
        .unwrap();
    // The runtime of the firmware chooses its linker script.
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
}
