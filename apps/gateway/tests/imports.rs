//! Exercise the offline converter against the production registry validator.
#[test]
fn local_imports() {
    assert!(
        std::process::Command::new("python3")
            .arg("../../tests/import_draft.py")
            .arg(env!("CARGO_BIN_EXE_gateway"))
            .status()
            .unwrap()
            .success()
    );
}
