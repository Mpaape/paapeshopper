//! The program as the system starts it: without a terminal, only its file tells.

use std::process::Command;

#[test]
fn the_file_says_why_the_program_ended() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("aparelho.log");
    let done = Command::new(env!("CARGO_BIN_EXE_paapeshopper-aparelho"))
        .env("PAAPESHOPPER_APARELHOS", folder.path().join("none.json"))
        .env_remove("RUST_LOG")
        .arg("--registro")
        .arg(&log)
        .arg("rodar")
        .output()
        .unwrap();
    assert!(!done.status.success());
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told.contains("nenhum aparelho pareado"), "{told:?}");
}
