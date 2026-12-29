#![cfg(unix)]

#[path = "../../../tests/support/process.rs"]
mod process;

#[test]
fn startup_and_shutdown() {
    process::check(env!("CARGO_BIN_EXE_agent-gateway"), env!("CARGO_PKG_NAME"));
}
