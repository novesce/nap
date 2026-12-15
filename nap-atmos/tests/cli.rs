use std::{fs, process::Command};

const TOOL: &str = env!("CARGO_BIN_EXE_nap-atmos");

#[test]
fn usage_errors_are_distinct_from_decode_errors() {
    let help = Command::new(TOOL).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("INPUT OUTPUT.wav"));
    assert!(help.stderr.is_empty());
    let missing = Command::new(TOOL).output().unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
}

#[test]
fn failed_import_leaves_only_original_files() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("bad.ec3"), [0u8; 4096])?;
    fs::write(dir.path().join("old.wav"), b"preserve")?;
    for (name, expected) in [
        ("no/file.wav", "Output folder"),
        ("wrong.ext", ".wav"),
        ("old.wav", "already exists"),
        ("out.wav", "nap-atmos:"),
    ] {
        let output = Command::new(TOOL)
            .current_dir(dir.path())
            .args(["bad.ec3", name])
            .output()?;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
    assert_eq!(fs::read(dir.path().join("old.wav"))?, b"preserve");
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn command_line_backend_takes_precedence_over_environment() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let invoke = |args: &[&str]| {
        Command::new(TOOL)
            .current_dir(dir.path())
            .env("NAP_ATMOS_BACKEND", "invalid")
            .args(args)
            .args(["missing.ec3", "song.wav"])
            .output()
    };
    assert_eq!(invoke(&[])?.status.code(), Some(2));
    for mode in ["auto", "cpu", "cuda"] {
        let output = invoke(&["--backend", mode])?;
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("local audio file"));
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[test]
fn missing_zluda_fails_when_forced_but_auto_falls_back_to_cpu() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    for mode in ["zluda", "auto", "cpu"] {
        let output = Command::new(TOOL)
            .current_dir(dir.path())
            .env("NAP_ZLUDA_DIR", dir.path().join("missing"))
            .args(["--backend", mode, "missing.ec3", "song.wav"])
            .output()?;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(if mode == "zluda" {
            "ZLUDA"
        } else {
            "local audio file"
        }));
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}
