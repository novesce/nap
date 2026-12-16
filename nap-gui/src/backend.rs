use crate::gpu;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Request {
    Refresh,
    Gpu {
        zluda: bool,
        #[serde(default)]
        automatic: bool,
    },
    Route {
        device: String,
    },
    Assign {
        device: String,
        preset: String,
        all: bool,
    },
    Reset {
        device: String,
    },
    Compare {
        bypass: bool,
    },
    Service {
        enabled: bool,
    },
    Tune {
        device: String,
        preset: String,
        profile: String,
        response: String,
    },
    Accept {
        device: String,
    },
}

pub(crate) fn config_home() -> Result<PathBuf> {
    if let Some(p) = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(p);
    }
    Ok(PathBuf::from(env::var_os("HOME").context("set HOME")?).join(".config"))
}

pub(crate) fn unit() -> Result<&'static str> {
    let old = config_home()?.join("systemd/user/pw-gpudap.service");
    Ok(if old.is_file() && !old.is_symlink() {
        "pw-gpudap.service"
    } else {
        "pw-nap.service"
    })
}

pub(crate) fn run(tool: &str, args: &[&str]) -> Result<String> {
    let mut cmd = if tool == "systemctl" {
        Command::new(tool)
    } else {
        Command::new(env::current_exe()?.with_file_name(tool))
    };
    if tool == "nap-tune" {
        cmd.env_remove("NAP_ZLUDA_DIR");
        if let Some(path) = gpu::tuning_path()? {
            cmd.env("NAP_ZLUDA_DIR", path);
        }
    }
    let out = cmd
        .args(args)
        .output()
        .with_context(|| format!("starting {tool}"))?;
    ensure!(
        out.status.success(),
        "{tool} failed ({}). {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

fn router(args: &[&str]) -> Result<String> {
    run("nap-headphones", args)
}
fn routes() -> Result<Value> {
    Ok(serde_json::from_str(&router(&["--list-outputs"])?)?)
}

pub(crate) fn status(line: &str) -> Value {
    let mut fields = json!({});
    // The final field can be a legacy preset filename containing spaces.
    let line = if let Some((prefix, preset)) = line.split_once(" preset=") {
        fields["preset"] = json!(preset);
        prefix
    } else {
        line
    };
    for pair in line.split_ascii_whitespace() {
        if let Some((key, value)) = pair.split_once('=')
            && matches!(
                key,
                "rate" | "backend" | "switching" | "auto" | "nvidia_lost"
            )
        {
            fields[key] = json!(value);
        }
    }
    fields
}

// The router saves inactive profiles without changing playback. For an
// active change wait for the worker to complete its fade or idle handoff.
fn confirm(
    view: &mut Value,
    expected: &str,
    mut read: impl FnMut() -> Result<Value>,
) -> Result<()> {
    let mut polls = 0;
    while view["live"]["preset"] != expected || view["live"]["switching"] == "1" {
        ensure!(
            polls < 20,
            "Could not confirm {expected} on the active output. Check the playback route."
        );
        view["live"] = read()?;
        polls += 1;
    }
    Ok(())
}

fn snapshot() -> Result<Value> {
    let mut view = routes()?;
    view["presets"] = serde_json::from_str(&run("pw-nap", &["--list-presets"])?)?;
    view["live"] = status(&run("pw-nap", &["--status"]).unwrap_or_default());
    view["running"] = json!(run("systemctl", &["--user", "is-active", unit()?]).is_ok());
    view["login"] = json!(run("systemctl", &["--user", "is-enabled", unit()?]).is_ok());
    Ok(view)
}

fn assignment<'a>(device: &'a str, preset: &'a str, all: bool) -> Result<Vec<&'a str>> {
    ensure!(
        !all || device.is_empty(),
        "choose one device or all devices"
    );
    let mut args = vec!["--set-preset", preset];
    if !device.is_empty() {
        args.extend(["--device", device]);
    } else if all {
        args.push("--all");
    }
    Ok(args)
}

fn restore_preset(view: &Value) -> Result<&str> {
    let id = view["active"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("No active output")?;
    view["overrides"][id]
        .as_str()
        .or_else(|| view["preset"].as_str())
        .context("Missing assigned preset")
}

struct Preview {
    device: String,
    params: Value,
}

impl Preview {
    /// Publish one complete native preset without replacing an existing file.
    /// The device ID never appears in the filename or the preset contents.
    fn save(&self, dir: &Path) -> Result<String> {
        fs::create_dir_all(dir)?;
        let body = serde_json::to_vec_pretty(&self.params)?;
        let mut hash = DefaultHasher::new();
        self.device.hash(&mut hash);
        body.hash(&mut hash);
        let id = format!("tuned-{:016x}", hash.finish());
        let path = dir.join(format!("{id}.json"));
        if path.try_exists()? {
            ensure!(
                fs::read(&path)? == body,
                "This preset was edited. Preserving local changes."
            );
            return Ok(id);
        }
        let tmp = dir.join(format!(".{id}-{}.tmp", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| -> Result<()> {
            f.write_all(&body)?;
            f.sync_all()?;
            fs::hard_link(&tmp, path)?;
            Ok(())
        })();
        let _ = fs::remove_file(tmp);
        result?;
        Ok(id)
    }
}

#[derive(Default)]
pub struct Controller {
    preview: Option<Preview>,
}

impl Controller {
    pub fn run(&mut self, raw: &str) -> Result<Value> {
        let action: Request = serde_json::from_str(raw)?;
        let mut changed_device = None;
        let mut compare = None;
        match action {
            Request::Refresh => {}
            Request::Gpu { zluda, automatic } => gpu::switch(zluda, automatic)?,
            Request::Route { device } => {
                router(&["--set-output", &device])?;
            }
            Request::Assign {
                device,
                preset,
                all,
            } => {
                router(&assignment(&device, &preset, all)?)?;
                changed_device = Some(device);
            }
            Request::Reset { device } => {
                router(&["--clear-preset", &device])?;
                changed_device = Some(device);
            }
            Request::Compare { bypass } => {
                let view = routes()?;
                let assigned = restore_preset(&view)?;
                let target = if bypass { "bypass" } else { assigned };
                run("pw-nap", &["--switch", target])?;
                compare = Some(target.to_owned());
            }
            Request::Service { enabled } => {
                run(
                    "systemctl",
                    &[
                        "--user",
                        if enabled { "enable" } else { "disable" },
                        "--now",
                        unit()?,
                    ],
                )?;
            }
            Request::Tune {
                device,
                preset,
                profile,
                response,
            } => {
                self.preview = None;
                ensure!(!device.is_empty(), "Choose an output to tune.");
                let mut args = vec!["--preset", &preset, "--profile", &profile];
                if !response.is_empty() {
                    ensure!(
                        Path::new(&response).is_file(),
                        "Select a local response CSV."
                    );
                    args.extend(["--response", &response]);
                }
                let mut result: Value = serde_json::from_str(&run("nap-tune", &args)?)?;
                let params = result["params"].take();
                ensure!(params["name"].is_string(), "Invalid tuning result");
                self.preview = Some(Preview { device, params });
                return Ok(json!({"preview":result}));
            }
            Request::Accept { device } => {
                let preview = self
                    .preview
                    .as_ref()
                    .filter(|p| p.device == device)
                    .context("Analyze this output first.")?;
                let id = preview.save(&config_home()?.join("nap/presets"))?;
                router(&assignment(&device, &id, false)?)?;
                changed_device = Some(device);
                self.preview = None;
            }
        }
        let mut view = snapshot()?;
        if let Some(device) = changed_device
            && let Some(active) = view["active"].as_str().filter(|s| !s.is_empty())
            && (device == active || (device.is_empty() && view["overrides"][active].is_null()))
        {
            compare = Some(restore_preset(&view)?.to_owned());
        }
        if let Some(target) = compare {
            confirm(&mut view, &target, || {
                thread::sleep(Duration::from_millis(30));
                Ok(status(&run("pw-nap", &["--status"])?))
            })?;
        }
        gpu::describe(&mut view)?;
        Ok(json!({"view":view}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_preserves_preset_paths() {
        let parsed = status("ok rate=48000 backend=zluda preset=/tmp/music path.json");
        assert_eq!(parsed["preset"], "/tmp/music path.json");
        assert_eq!(parsed["backend"], "zluda");
    }

    #[test]
    fn queued_switch_is_not_confirmation() -> Result<()> {
        let mut view = json!({"live":status("ok rate=48000 switching=1 preset=movie")});
        let mut polls = 0;
        confirm(&mut view, "movie", || {
            polls += 1;
            Ok(status("ok rate=48000 preset=movie"))
        })?;
        assert_eq!(polls, 1);
        assert!(confirm(&mut view, "voice", || Ok(status("ok preset=movie"))).is_err());
        Ok(())
    }

    #[test]
    fn scope_is_explicit() -> Result<()> {
        assert_eq!(assignment("", "apex", false)?, ["--set-preset", "apex"]);
        assert_eq!(
            assignment("", "apex", true)?,
            ["--set-preset", "apex", "--all"]
        );
        assert_eq!(
            assignment("jack", "apex", false)?,
            ["--set-preset", "apex", "--device", "jack"]
        );
        assert!(assignment("jack", "apex", true).is_err());
        Ok(())
    }

    #[test]
    fn restore_follows_current_output() -> Result<()> {
        let mut view = json!({"preset":"apex","active":"usb","overrides":{"usb":"deep"}});
        assert_eq!(restore_preset(&view)?, "deep");
        view["active"] = json!("jack");
        assert_eq!(restore_preset(&view)?, "apex");
        view["active"] = json!("");
        assert!(restore_preset(&view).is_err());
        Ok(())
    }

    #[test]
    fn tuned_presets_are_local_and_immutable() -> Result<()> {
        let dir = env::temp_dir().join(format!("nap-gui-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let mut proposal = Preview {
            device: "usb/name".into(),
            params: json!({"name":"tuned"}),
        };
        let id = proposal.save(&dir)?;
        assert_eq!(proposal.save(&dir)?, id);
        assert!(!id.contains("usb"));
        let file = dir.join(format!("{id}.json"));
        fs::write(&file, "edited")?;
        assert!(proposal.save(&dir).is_err());
        assert_eq!(fs::read_to_string(&file)?, "edited");
        proposal.device = "jack".into();
        assert_ne!(proposal.save(&dir)?, id);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
