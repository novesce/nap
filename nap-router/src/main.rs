//! NAP desktop routing and persistent device/preset control.
mod audio;
mod config;
mod service;

use std::ffi::OsStr;
use std::fs::TryLockError;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use clap::{ArgGroup, Parser};
use serde_json::{Value, json};

use audio::{Sinks, VIRTUAL};
use config::Config;

#[derive(Parser)]
#[command(about = "Route NAP to stereo outputs. Run without options to start the desktop service.",
          group(ArgGroup::new("action").args(["list_outputs", "set_output", "set_preset", "clear_preset"])))]
struct Args {
    /// Show available stereo outputs, active route and saved presets as JSON.
    #[arg(long)]
    list_outputs: bool,
    /// Follow the desktop automatically, or pin one connected output.
    #[arg(long, value_name = "auto|ID")]
    set_output: Option<String>,
    /// Save a preset and apply it live when it affects the current output.
    #[arg(long, value_name = "PRESET")]
    set_preset: Option<String>,
    /// Assign this preset only to one device, without changing routes.
    #[arg(
        long,
        requires = "set_preset",
        conflicts_with = "all",
        value_name = "ID"
    )]
    device: Option<String>,
    /// Set the default preset and remove all per-device overrides.
    #[arg(long, requires = "set_preset")]
    all: bool,
    /// Restore one device to the global preset.
    #[arg(long, value_name = "ID")]
    clear_preset: Option<String>,
}

fn engine() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("pw-nap"))
}

fn run(program: impl AsRef<OsStr>, args: &[&str]) -> Result<String> {
    let program = program.as_ref();
    let out = Command::new(program)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .with_context(|| format!("running {}", program.to_string_lossy()))?;
    ensure!(
        out.status.success(),
        "{} {} failed ({}): {}",
        program.to_string_lossy(),
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

fn automatic_handoff(status: &str) -> bool {
    // Legacy preset paths may contain spaces that look like status fields.
    let prefix = status.split_once(" preset=").map_or(status, |(s, _)| s);
    let mut fields = prefix.split_ascii_whitespace();
    fields.clone().any(|f| f == "auto=1") && fields.any(|f| f == "switching=1")
}

fn switch(preset: &str, reload: bool) -> Result<()> {
    // The CLI already applied a saved change. Avoid a second crossfade when
    // the daemon sees the file change, but permit explicit preset reloads.
    if !reload && run(engine()?, &["--status"])?.ends_with(&format!(" preset={preset}")) {
        return Ok(());
    }
    // A previous crossfade frees its slot at the next hop, or on the
    // worker's 100 ms idle tick when playback is paused.
    let mut limit = 3;
    let mut retries = 0;
    loop {
        match run(engine()?, &["--switch", preset]) {
            Ok(_) => return Ok(()),
            Err(e)
                if retries < limit
                    && e.to_string().contains("Previous preset is still fading in") =>
            {
                // A power transition can still be priming a second process.
                // Preserve the short retry budget for fixed backends.
                if retries == 0
                    && run(engine()?, &["--status"]).is_ok_and(|s| automatic_handoff(&s))
                {
                    limit = 50;
                }
                retries += 1;
                thread::sleep(Duration::from_millis(60));
            }
            Err(e) => return Err(e),
        }
    }
}

#[test]
fn extended_retries_only_for_automatic_transitions() {
    assert!(automatic_handoff(
        "ok switching=1 auto=1 backend=zluda preset=voice"
    ));
    assert!(!automatic_handoff("ok auto=1 preset=voice"));
    assert!(!automatic_handoff("ok switching=1 preset=file auto=1"));
    assert!(!automatic_handoff("ok auto=1 preset=file switching=1"));
}

fn validate_preset(id: &str) -> Result<()> {
    let presets: Vec<Value> = serde_json::from_str(&run(engine()?, &["--list-presets"])?)?;
    ensure!(
        presets.iter().any(|p| p["id"] == id),
        "unknown preset {id}. See pw-nap --list-presets"
    );
    Ok(())
}

fn list_outputs() -> Result<()> {
    let cfg = Config::read()?;
    let sinks = Sinks::read()?;
    let active = sinks.active()?.map_or("", |d| &d.id);
    println!(
        "{}",
        json!({
            "outputs": sinks.outputs,
            "unavailable": sinks.unavailable,
            "selected": cfg.selected,
            "active": active,
            "is_default": sinks.virtual_present && audio::default_sink()? == VIRTUAL,
            "preset": cfg.preset,
            "overrides": cfg.overrides,
        })
    );
    Ok(())
}

fn router_running() -> Result<bool> {
    match config::lock("router.lock")?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn set_output(id: &str, cfg: &mut Config, sinks: &Sinks, settings: std::fs::File) -> Result<()> {
    ensure!(
        id == "auto" || sinks.outputs.iter().any(|d| d.id == id),
        "stereo output {id} is unavailable. See nap-headphones --list-outputs"
    );
    let running = router_running()?;
    let reselect = running && id != "auto" && cfg.selected == id;
    cfg.selected = id.to_owned();
    cfg.save()?;
    // The router needs this same lock to load the new output's preset.
    drop(settings);
    // Re-selecting the current pin does not change the config. If the user
    // switched the desktop default away, make the existing route audible.
    if reselect
        && sinks.active()?.is_some_and(|out| out.id == id)
        && audio::default_sink()? != VIRTUAL
    {
        run("pactl", &["set-default-sink", VIRTUAL])?;
    }
    if running && !sinks.outputs.is_empty() {
        // A pin change can wake a dormant router. Allow for a cold GPU
        // startup even if this client lacks the service's ZLUDA environment.
        let cold = !sinks.virtual_present;
        let polls = if cold { 320 } else { 60 };
        for _ in 0..polls {
            thread::sleep(Duration::from_millis(if cold { 200 } else { 100 }));
            ensure!(Config::read()?.selected == id, "Playback selection changed");
            if !router_running()? {
                break;
            }
            let live = Sinks::read()?;
            if let Some(out) = live.active()?
                && (id == "auto" || out.id == id)
                && audio::default_sink()? == VIRTUAL
            {
                return Ok(());
            }
        }
        bail!(
            "Saved {id}, but NAP could not activate the stereo route. See journalctl --user -u pw-nap"
        );
    }
    Ok(())
}

fn update(args: Args) -> Result<()> {
    let settings = config::settings_lock()?;
    let mut cfg = Config::read()?;
    let sinks = Sinks::read()?;
    if let Some(id) = args.set_output {
        return set_output(&id, &mut cfg, &sinks, settings);
    }
    let active = sinks.active()?;
    let old = active.map(|d| cfg.effective(&d.id).to_owned());
    let reload = args.set_preset.is_some();
    let applies = if let Some(preset) = args.set_preset {
        validate_preset(&preset)?;
        if let Some(id) = args.device {
            ensure!(
                sinks.outputs.iter().any(|d| d.id == id),
                "stereo output {id} is unavailable"
            );
            let applies = active.is_some_and(|d| d.id == id);
            cfg.overrides.insert(id, preset);
            applies
        } else {
            if args.all {
                cfg.overrides.clear();
            }
            cfg.preset = preset;
            active.is_some_and(|d| !cfg.overrides.contains_key(&d.id))
        }
    } else if let Some(id) = args.clear_preset {
        ensure!(
            cfg.overrides.remove(&id).is_some() || sinks.outputs.iter().any(|d| d.id == id),
            "no output or override for {id}"
        );
        active.is_some_and(|d| d.id == id)
    } else {
        unreachable!()
    };
    if applies && let Some(device) = active {
        switch(cfg.effective(&device.id), reload)?;
    }
    if let Err(e) = cfg.save() {
        if applies && let Some(previous) = old {
            let _ = switch(&previous, false);
        }
        return Err(e);
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.list_outputs {
        list_outputs()
    } else if args.set_output.is_some() || args.set_preset.is_some() || args.clear_preset.is_some()
    {
        update(args)?;
        println!("OK");
        Ok(())
    } else {
        service::serve()
    }
}
