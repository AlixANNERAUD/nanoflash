//! `nanoflash run --remote` in a build without the feature `remote`.
#![cfg(not(feature = "remote"))]

use std::process::Command;

#[test]
fn the_remote_mode_is_refused_with_a_message_that_names_the_feature() {
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args([
            "run",
            "--remote",
            "http://127.0.0.1:1",
            "--target",
            "board-1",
            "image.elf",
        ])
        .env("NANOFLASH_TOKEN", "token")
        .output()
        .expect("the binary runs");
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        error.contains("no remote mode") && error.contains("\"remote\""),
        "{error}"
    );
}
