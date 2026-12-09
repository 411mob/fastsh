use std::process::Command;

#[test]
fn root_requires_value() {
    for args in [vec!["--root"], vec!["--root", ""]] {
        let output = Command::new(env!("CARGO_BIN_EXE_fastsh-lite"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--root requires a non-empty value")
        );
    }
}

#[test]
fn empty_fastsh_root_requires_value() {
    let output = Command::new(env!("CARGO_BIN_EXE_fastsh-lite"))
        .env("FASTSH_ROOT", "")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--root requires a non-empty value"));
}
