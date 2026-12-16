//! Verify a proposed GPU in a child process before changing service settings.
use super::backend::{config_home, run, status, unit};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Command, thread::sleep,
    time::Duration,
};

const KEY: &str = "NAP_ZLUDA_DIR=";
const SAVED: &str = "# NAP_ZLUDA_DIR=";
const BATTERY: &str = "NAP_BATTERY_ZLUDA_DIR=";
const SAVED_BATTERY: &str = "# NAP_BATTERY_ZLUDA_DIR=";
const ONLINE: &str = "NAP_AC_ONLINE=";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Cuda,
    Zluda,
    Auto,
}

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

fn mode(text: &str) -> Mode {
    if setting(text, KEY).is_some() {
        Mode::Zluda
    } else if setting(text, BATTERY).is_some() && setting(text, ONLINE).is_some() {
        Mode::Auto
    } else {
        Mode::Cuda
    }
}

fn battery_dir(text: &str) -> Option<String> {
    setting(text, BATTERY).or_else(|| setting(text, SAVED_BATTERY))
}

fn on_ac(text: &str) -> bool {
    setting(text, ONLINE)
        .filter(|path| Path::new(path).is_absolute())
        .and_then(|path| fs::read_to_string(path).ok())
        .is_some_and(|value| value.trim() == "1")
}

fn live_status() -> Value {
    status(&run("pw-nap", &["--status"]).unwrap_or_default())
}

// A live fallback after NVIDIA loss takes precedence over a connected charger.
// On unplug, don't let the tuner wake the dGPU while playback is handing off.
fn tune_on_amd(live: &Value, ac: bool) -> bool {
    !ac || live["backend"] == "zluda" || live["nvidia_lost"] == "1"
}

pub fn tuning_path() -> Result<Option<String>> {
    let text = read_config()?;
    if mode(&text) == Mode::Auto && tune_on_amd(&live_status(), on_ac(&text)) {
        return Ok(setting(&text, BATTERY));
    }
    Ok(setting(&text, KEY))
}

fn available(text: &str) -> Option<String> {
    setting(text, KEY)
        .or_else(|| setting(text, SAVED))
        .or_else(|| battery_dir(text))
        .or_else(|| {
            let dir = std::path::PathBuf::from(env::var_os("HOME")?).join(".local/opt/zluda");
            (dir.join("libcuda.so").is_file() && dir.join("libcufft.so").is_file())
                .then(|| dir.to_str().map(String::from))
                .flatten()
        })
}

pub fn describe(view: &mut Value) -> Result<()> {
    let text = read_config()?;
    let automatic = mode(&text) == Mode::Auto;
    let live = &view["live"];
    let amd = if live["rate"].is_string() {
        live["backend"] == "zluda"
    } else {
        mode(&text) == Mode::Zluda || (automatic && !on_ac(&text))
    };
    view["has_zluda"] = json!(available(&text).is_some());
    view["has_auto_gpu"] = json!(battery_dir(&text).is_some() && setting(&text, ONLINE).is_some());
    view["auto_gpu"] = json!(automatic);
    view["backend"] = json!(if amd { "ZLUDA" } else { "CUDA" });
    Ok(())
}

fn updated(text: &str, dir: &str, next: Mode) -> Result<String> {
    ensure!(
        Path::new(dir).is_absolute() && !dir.contains(['\r', '\n', '\\', '"', '\'']),
        "Invalid ZLUDA library path"
    );
    let mut out = String::new();
    for line in text.lines() {
        if ![KEY, SAVED, BATTERY, SAVED_BATTERY]
            .iter()
            .any(|key| line.trim().starts_with(key))
        {
            out.push_str(line);
            out.push('\n');
        }
    }
    // Retain the battery directory when pinning either GPU, and vice
    // versa, so returning to Automatic never depends on the default path.
    if let Some(battery) = battery_dir(text) {
        out.push_str(if next == Mode::Auto {
            BATTERY
        } else {
            SAVED_BATTERY
        });
        out.push_str(&battery);
        out.push('\n');
    }
    if let Some(path) = if next == Mode::Auto {
        setting(text, KEY).or_else(|| setting(text, SAVED))
    } else {
        Some(dir.to_owned())
    } {
        out.push_str(if next == Mode::Zluda { KEY } else { SAVED });
        out.push_str(&path);
        out.push('\n');
    }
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

fn restart(expected: Mode, active: bool) -> Result<()> {
    run("systemctl", &["--user", "restart", unit()?])?;
    if active {
        let attempts = if expected == Mode::Cuda { 120 } else { 1250 };
        for _ in 0..attempts {
            sleep(Duration::from_millis(100));
            let live = live_status();
            if live["rate"].is_string()
                && match expected {
                    Mode::Auto => live["auto"] == "1",
                    Mode::Cuda => live["auto"] != "1" && live["backend"] != "zluda",
                    Mode::Zluda => live["auto"] != "1" && live["backend"] == "zluda",
                }
            {
                return Ok(());
            }
        }
        anyhow::bail!("The new audio engine did not come online.");
    }
    Ok(())
}

pub fn switch(zluda: bool, automatic: bool) -> Result<()> {
    let old = read_config()?;
    let next = if automatic {
        Mode::Auto
    } else if zluda {
        Mode::Zluda
    } else {
        Mode::Cuda
    };
    let path = if automatic {
        ensure!(
            setting(&old, ONLINE).is_some(),
            "Configure an AC power source first."
        );
        battery_dir(&old).context("Configure a battery ZLUDA directory first.")?
    } else {
        available(&old).context("Install ZLUDA in ~/.local/opt/zluda first.")?
    };
    let new = updated(&old, &path, next)?;
    if next == Mode::Cuda {
        ensure!(
            live_status()["nvidia_lost"] != "1",
            "NVIDIA is unavailable until reboot."
        );
    }
    let mut probe = Command::new(env::current_exe()?.with_file_name("pw-nap"));
    probe
        .env_remove("NAP_ZLUDA_DIR")
        .env_remove("NAP_BATTERY_ZLUDA_DIR");
    if next != Mode::Cuda {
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
    if running && let Err(e) = restart(next, active) {
        write(&old)?;
        restart(mode(&old), active).context("Failed to restart the previous audio service")?;
        return Err(e).context("Restored the previous GPU configuration");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_preserves_both_locations_when_pinning_and_restoring() -> Result<()> {
        let old = "NAP_AC_ONLINE=/power/online\nNAP_BATTERY_ZLUDA_DIR=/battery\n# NAP_ZLUDA_DIR=/manual\nOTHER=keep\n";
        assert_eq!(mode(old), Mode::Auto);
        for choice in [Mode::Cuda, Mode::Zluda] {
            let pinned = updated(old, "/manual", choice)?;
            assert_eq!(mode(&pinned), choice);
            assert!(setting(&pinned, BATTERY).is_none());
            assert_eq!(battery_dir(&pinned).as_deref(), Some("/battery"));
            let auto = updated(&pinned, "/battery", Mode::Auto)?;
            assert_eq!(mode(&auto), Mode::Auto);
            assert_eq!(setting(&auto, BATTERY).as_deref(), Some("/battery"));
            assert_eq!(setting(&auto, ONLINE).as_deref(), Some("/power/online"));
            assert_eq!(setting(&auto, SAVED).as_deref(), Some("/manual"));
            assert_eq!(setting(&auto, "OTHER=").as_deref(), Some("keep"));
        }
        Ok(())
    }

    #[test]
    fn tuner_respects_battery_and_live_nvidia_loss() {
        let normal = status("ok rate=48000 auto=1 preset=path backend=zluda");
        assert!(tune_on_amd(&normal, false));
        assert!(!tune_on_amd(&normal, true));
        assert!(tune_on_amd(
            &status("ok auto=1 backend=zluda preset=apex"),
            true
        ));
        assert!(tune_on_amd(
            &status("ok auto=1 nvidia_lost=1 preset=apex"),
            true
        ));
    }
    #[test]
    fn remembers_custom_location_and_preserves_other_settings() -> Result<()> {
        let initial = "OTHER=keep\nNAP_ZLUDA_DIR=/custom/path\n";
        let off = updated(initial, "/custom/path", Mode::Cuda)?;
        assert!(setting(&off, KEY).is_none());
        let path = available(&off).unwrap();
        assert_eq!(path, "/custom/path");
        assert_eq!(updated(&off, &path, Mode::Zluda)?, initial);
        assert!(updated("", "/custom/\nOTHER=value", Mode::Zluda).is_err());
        Ok(())
    }
}
