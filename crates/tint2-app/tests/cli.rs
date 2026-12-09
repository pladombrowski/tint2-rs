use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tint2"))
}

#[test]
fn version_matches_tint2_contract() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.starts_with("tint2 version 17.0.2"), "got: {s}");
    assert!(
        s.starts_with("tint2 version 17.0.2 (tint2-rs "),
        "missing tint2-rs suffix: {s}"
    );
    assert!(
        s.ends_with(")\n"),
        "version line must end with a closing paren"
    );
}

#[test]
fn help_lists_compatible_options() {
    let out = bin().arg("--help").output().unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    for needle in ["-c path_to_config_file", "-v, --version", "-h, --help"] {
        assert!(s.contains(needle), "missing {needle} in: {s}");
    }
    assert!(
        s.contains("https://github.com/pladombrowski/tint2-rs"),
        "help must point at the project repository: {s}"
    );
}

#[test]
fn unknown_option_exits_failure() {
    let out = bin().arg("--bogus").output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn config_flag_requires_value() {
    let out = bin().arg("-c").output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn dump_image_data_requires_two_values() {
    let out = bin()
        .args(["--dump-image-data", "only-one"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn help_and_version_exit_zero() {
    for flag in ["--help", "-h", "--version", "-v"] {
        let out = bin().arg(flag).output().unwrap();
        assert!(out.status.success(), "{flag} exited with {}", out.status);
    }
}
