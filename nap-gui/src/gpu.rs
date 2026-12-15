//! Verify a proposed GPU in a child process before changing service settings.
use super::backend::{config_home, run, unit};
use anyhow::{Context, Result, ensure};
use std::{
    env, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Command, thread::sleep,
    time::Duration,
};

const KEY: &str = "NAP_ZLUDA_DIR=";
const SAVED: &str = "# NAP_ZLUDA_DIR=";

fn read_config() -> Result<String> {
    let path = config_home()?.join("nap/gpu.conf");
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

fn setting(text: &str, key: &str) -> Option<String> {
    text.lines()
        .rev()
        .find_map(|line| {
            line.trim()
                .strip_prefix(key)
                .map(|value| value.trim().trim_matches(['\'', '"']).to_owned())
        })
        .filter(|p| !p.is_empty())
}

pub fn configured() -> Result<Option<String>> {
    Ok(setting(&read_config()?, KEY))
}

fn available(text: &str) -> Option<String> {
    setting(text, KEY)
        .or_else(|| setting(text, SAVED))
        .or_else(|| {
            let dir = std::path::PathBuf::from(env::var_os("HOME")?).join(".local/opt/zluda");
            (dir.join("libcuda.so").is_file() && dir.join("libcufft.so").is_file())
                .then(|| dir.to_str().map(String::from))
                .flatten()
        })
}

pub fn selectable() -> Result<bool> {
    Ok(available(&read_config()?).is_some())
}

fn updated(text: &str, dir: &str, zluda: bool) -> Result<String> {
    ensure!(
        Path::new(dir).is_absolute() && !dir.contains(['\r', '\n', '\\', '"', '\'']),
        "Invalid ZLUDA library path"
    );
    let mut out = String::new();
    for line in text.lines() {
        if !line.trim().starts_with(KEY) && !line.trim().starts_with(SAVED) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(if zluda { KEY } else { SAVED });
    out.push_str(dir);
    out.push('\n');
    Ok(out)
}

fn write(text: &str) -> Result<()> {
    let dir = config_home()?.join("nap");
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".gpu.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, dir.join("gpu.conf"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

fn restart(zluda: bool, active: bool) -> Result<()> {
    run("systemctl", &["--user", "restart", unit()?])?;
    if active {
        for _ in 0..120 {
            sleep(Duration::from_millis(100));
            if let Ok(line) = run("pw-nap", &["--status"])
                && line.contains(" backend=zluda ") == zluda
            {
                return Ok(());
            }
        }
        anyhow::bail!("The new audio engine did not come online.");
    }
    Ok(())
}

pub fn switch(zluda: bool) -> Result<()> {
    let old = read_config()?;
    let path = available(&old).context("Install ZLUDA in ~/.local/opt/zluda first.")?;
    let new = updated(&old, &path, zluda)?;
    let mut probe = Command::new(env::current_exe()?.with_file_name("pw-nap"));
    probe.env_remove("NAP_ZLUDA_DIR");
    if zluda {
        probe.env("NAP_ZLUDA_DIR", &path);
    }
    let result = probe.arg("--check-gpu").output()?;
    ensure!(
        result.status.success(),
        "GPU check failed. {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let running = run("systemctl", &["--user", "is-active", unit()?]).is_ok();
    let active = running && run("pw-nap", &["--status"]).is_ok();
    ensure!(
        read_config()? == old,
        "GPU settings have changed. Try again."
    );
    write(&new)?;
    if running && let Err(e) = restart(zluda, active) {
        write(&old)?;
        restart(setting(&old, KEY).is_some(), active)
            .context("Failed to restart the previous audio service")?;
        return Err(e).context("Restored the previous GPU configuration");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remembers_custom_location_and_preserves_other_settings() -> Result<()> {
        let initial = "OTHER=keep\nNAP_ZLUDA_DIR=/custom/path\n";
        let off = updated(initial, "/custom/path", false)?;
        assert!(setting(&off, KEY).is_none());
        let path = available(&off).unwrap();
        assert_eq!(path, "/custom/path");
        assert_eq!(updated(&off, &path, true)?, initial);
        assert!(updated("", "/custom/\nOTHER=value", true).is_err());
        Ok(())
    }
}
