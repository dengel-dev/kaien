use std::process::Command;

#[test]
fn registration_supports_both_forms_and_rejects_mixed_inputs_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    // An invalid local config prevents any connection to a host controller.
    std::fs::write(dir.path().join("kaien.toml"), "invalid = [").unwrap();
    let check = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kaien"))
            .current_dir(dir.path())
            .args(["services", "create"])
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(check(&["postgres:16.6", "db"]), Some(1));
    assert_eq!(
        check(&["--template", "valkey:8.0.2", "--name", "cache"]),
        Some(1)
    );
    for args in [
        &["db"][..],
        &["--template", "postgres:16.6"],
        &["postgres:16.6", "db", "--name", "extra"],
    ] {
        assert_eq!(check(args), Some(2));
    }
}

#[test]
fn start_still_validates_config_and_all_arguments() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("kaien.toml"), "invalid = [").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kaien"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &["start"][..],
        &["--view", "developer", "start"],
        &["start", "--view", "guided"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("parsing kaien.toml"));
    }
    assert!(run(&["start", "--help"]).status.success());
    assert_eq!(run(&["start", "--bad-option"]).status.code(), Some(2));
    assert_eq!(run(&["start", "extra"]).status.code(), Some(2));
}
