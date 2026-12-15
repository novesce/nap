//! Keep the existing systemd EnvironmentFile readable. Read it directly too,
//! since the daemon's inherited environment is a snapshot taken at login.
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub selected: String,
    pub preset: String,
    pub overrides: BTreeMap<String, String>,
}

pub fn directory() -> Result<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let base = match config {
        Some(path) => path,
        None => PathBuf::from(env::var_os("HOME").context("set HOME or XDG_CONFIG_HOME")?)
            .join(".config"),
    };
    Ok(base.join("nap"))
}

pub fn lock(filename: &str) -> Result<File> {
    let dir = directory()?;
    fs::create_dir_all(&dir)?;
    Ok(OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join(filename))?)
}

pub fn settings_lock() -> Result<File> {
    let settings = lock("settings.lock")?;
    settings.lock()?;
    Ok(settings)
}

fn read_text() -> Result<String> {
    let path = directory()?.join("headphones.conf");
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn field(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let value = value.trim();
    let value = ['\'', '"']
        .into_iter()
        .find_map(|q| value.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(value);
    Some((key.trim(), value))
}

impl Config {
    pub fn read() -> Result<Self> {
        Self::parse(&read_text()?)
    }

    fn parse(text: &str) -> Result<Self> {
        let fields: BTreeMap<_, _> = text.lines().filter_map(field).collect();
        let value = |key: &str, legacy: &str, default: &str| {
            fields
                .get(key)
                .or_else(|| fields.get(legacy))
                .map(|s| s.to_string())
                .or_else(|| env::var(key).ok())
                .or_else(|| env::var(legacy).ok())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        Ok(Self {
            selected: value("NAP_DEVICE", "GPUDAP_DEVICE", "auto"),
            preset: value("NAP_PRESET", "GPUDAP_PRESET", "apex-clarity-deep"),
            overrides: serde_json::from_str(fields.get("NAP_OVERRIDES").copied().unwrap_or("{}"))
                .context("invalid NAP_OVERRIDES in headphones.conf")?,
        })
    }

    pub fn effective(&self, device: &str) -> &str {
        self.overrides.get(device).unwrap_or(&self.preset)
    }

    fn update(&self, text: &str) -> Result<String> {
        let mut result = String::new();
        for line in text.lines() {
            if !matches!(
                field(line),
                Some(("NAP_DEVICE" | "NAP_PRESET" | "NAP_OVERRIDES", _))
            ) {
                result.push_str(line);
                result.push('\n');
            }
        }
        for (key, value) in [
            ("NAP_DEVICE", self.selected.clone()),
            ("NAP_PRESET", self.preset.clone()),
            ("NAP_OVERRIDES", serde_json::to_string(&self.overrides)?),
        ] {
            ensure!(
                !value.contains(['\'', '\n', '\r']),
                "unsupported character in {key}"
            );
            let simple = value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-./:+@%".contains(&b));
            let quote = if simple { "" } else { "'" };
            result.push_str(&format!("{key}={quote}{value}{quote}\n"));
        }
        Ok(result)
    }

    pub fn save(&self) -> Result<()> {
        let dir = directory()?;
        let text = self.update(&read_text()?)?;
        let tmp = dir.join(format!(".headphones.conf.{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, dir.join("headphones.conf"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result.context("saving headphones.conf")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_preserves_other_settings() -> Result<()> {
        let original = "# comment\nNAP_DEVICE=old\nNAP_DEVICE=auto\nNAP_PRESET='/tmp/music path.json'\nEXTRA=1\n";
        let mut cfg = Config::parse(original)?;
        assert_eq!(cfg.selected, "auto");
        cfg.overrides
            .insert("alsa_output.pci@headphones".into(), "apex".into());
        let saved = cfg.update(original)?;
        assert_eq!(cfg, Config::parse(&saved)?);
        assert!(saved.starts_with("# comment\nEXTRA=1\n"));
        assert_eq!(saved.matches("NAP_DEVICE=").count(), 1);
        assert!(saved.contains("NAP_OVERRIDES='{"));
        Ok(())
    }

    #[test]
    fn invalid_overrides_do_not_get_discarded() {
        assert!(Config::parse("NAP_OVERRIDES='{invalid}'").is_err());
    }
}
