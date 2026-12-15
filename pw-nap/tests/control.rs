//! Discovery and socket clients must work even on a CPU-only desktop.
use std::process::Command;

#[test]
fn only_processing_loads_the_gpu() -> anyhow::Result<()> {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pw-nap"))
            .env("NAP_ZLUDA_DIR", "invalid-relative-path")
            .env_remove("XDG_RUNTIME_DIR")
            .env("XDG_CONFIG_HOME", "/dev/null")
            .args(args)
            .output()
    };
    let list = run(&["--list-presets"])?;
    assert!(list.status.success());
    let presets: Vec<serde_json::Value> = serde_json::from_slice(&list.stdout)?;
    assert!(presets.iter().any(|p| p["id"] == "apex-clarity-deep"));

    for cmd in [&["--status"][..], &["--switch", "apex"]] {
        let mut args = vec!["--socket", "/dev/null/nap.sock"];
        args.extend(cmd);
        let reply = run(&args)?;
        assert!(!reply.status.success());
        assert!(String::from_utf8(reply.stderr)?.contains("connecting to /dev/null/nap.sock"));
    }
    let probe = run(&["--check-gpu"])?;
    assert!(!probe.status.success());
    assert!(String::from_utf8(probe.stderr)?.contains("NAP_ZLUDA_DIR must be an absolute path"));
    Ok(())
}
