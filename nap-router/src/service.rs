mod nvidia;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::{
    audio::{self, Output, Sinks, VIRTUAL},
    config::{self, Config},
    engine, run, switch,
};
use anyhow::{Context, Result, bail, ensure};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn stopping() -> bool {
    STOP.load(Ordering::Relaxed) || nvidia::must_release()
}

struct Process(Child);

struct Worker {
    process: Process,
    ready: bool,
    loss_sent: bool,
}

impl Worker {
    fn start(preset: &str) -> Result<Self> {
        let mut cmd = Command::new(engine()?);
        let loss_sent = nvidia::lost() && nvidia::automatic();
        if loss_sent {
            cmd.env("NAP_NVIDIA_LOST", "1");
        }
        let child = cmd
            .args(["--sink", "--preset", preset])
            .spawn()
            .context("starting pw-nap")?;
        Ok(Self {
            process: Process(child),
            ready: false,
            loss_sent,
        })
    }

    fn check(&mut self) -> Result<()> {
        let child = &mut self.process.0;
        if let Some(status) = child.try_wait()? {
            bail!("audio process exited ({status})");
        }
        // A loss during startup stays pending until --status confirms the
        // filter has installed its SIGUSR1 handler. Only notify it once.
        if self.ready && !self.loss_sent && nvidia::lost() && nvidia::automatic() {
            // SAFETY: only this thread owns and reaps the child. Its PID
            // cannot be reused between try_wait and kill.
            if unsafe { libc::kill(child.id() as i32, libc::SIGUSR1) } != 0 {
                return Err(std::io::Error::last_os_error())
                    .context("notifying pw-nap of GPU loss");
            }
            self.loss_sent = true;
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|s| s.is_none()) {
            // SAFETY: we own this unreaped child, so its PID can't be reused.
            unsafe {
                libc::kill(self.0.id() as i32, libc::SIGTERM);
            }
            for _ in 0..80 {
                if self.0.try_wait().is_ok_and(|s| s.is_some()) {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn subscribe() -> Result<(Process, Receiver<()>)> {
    let mut sub = Process(
        Command::new("pactl")
            .env("LC_ALL", "C")
            .arg("subscribe")
            .stdout(Stdio::piped())
            .spawn()
            .context("starting pactl subscribe")?,
    );
    let pipe = sub.0.stdout.take().context("reading pactl events")?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if [" on sink #", " on card #", " on server #"]
                .iter()
                .any(|k| line.contains(k))
            {
                let _ = tx.try_send(());
            }
        }
    });
    Ok((sub, rx))
}

#[derive(Default)]
struct Route {
    // Remember recent hardware, so removing an accessory restores the previous
    // choice even when the current system default is our virtual output.
    history: Vec<String>,
    previous: Vec<String>,
    sink: String,
    preset: String,
    child: Option<Worker>,
}

impl Route {
    fn choose<'a>(
        &self,
        outputs: &'a [Output],
        selected: &str,
        default: &str,
    ) -> Option<&'a Output> {
        if selected != "auto" {
            return outputs.iter().find(|out| out.matches(selected));
        }
        // A voice, mono or surround device can be the desktop default too.
        // Never silently redirect its audio to a different stereo device.
        if default.starts_with("alsa_output.") || default.starts_with("bluez_output.") {
            return outputs.iter().find(|out| out.sink == default);
        }
        if !self.previous.is_empty()
            && let Some(added) = outputs
                .iter()
                .filter(|out| out.is_accessory() && !self.previous.contains(&out.id))
                .max_by_key(|out| out.priority)
        {
            return Some(added);
        }
        let recent = self
            .history
            .iter()
            .find_map(|id| outputs.iter().find(|out| &out.id == id));
        recent.or_else(|| {
            outputs
                .iter()
                .max_by_key(|out| (out.is_accessory(), out.priority))
        })
    }

    fn refresh(&mut self, cfg: &Config, selection_changed: bool) -> Result<()> {
        let sinks = Sinks::read()?;
        let default = audio::default_sink()?;
        let target = self.choose(&sinks.outputs, &cfg.selected, &default);
        self.previous = sinks.outputs.iter().map(|d| d.id.clone()).collect();
        let Some(out) = target else {
            if self.child.take().is_some() {
                self.sink.clear();
                eprintln!("No matching stereo device connected; NAP released");
            }
            return Ok(());
        };
        let preset = cfg.effective(&out.id);
        let changed = self.sink != out.sink || self.history.first() != Some(&out.id);
        let started = self.child.is_none();
        if started {
            if stopping() {
                return Ok(());
            }
            ensure!(
                !sinks.virtual_present,
                "NAP Output already exists. Stop the other instance first."
            );
            self.child = Some(Worker::start(preset)?);
        }
        let child = self.child.as_mut().context("starting NAP")?;
        let mut required = None;
        // On a cold cache ZLUDA may compile the kernels before publishing
        // any PipeWire ports. Keep checking for an early exit or shutdown.
        let cold = !child.ready
            && (nvidia::automatic()
                || std::env::var_os("NAP_ZLUDA_DIR").is_some_and(|s| !s.is_empty()));
        let until = Instant::now() + Duration::from_secs(if cold { 120 } else { 8 });
        let mut recheck = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            if stopping() {
                return Ok(());
            }
            child.check()?;
            if let Some(links) = audio::required_links(out)?
                && (child.ready || Sinks::read()?.virtual_present)
            {
                required = Some(links);
                break;
            }
            // A Bluetooth profile change can remove this particular sink
            // while its ports are appearing. Let the queued event pick the
            // new instance instead of timing out and exiting the service.
            if Instant::now() >= recheck {
                if !Sinks::read()?
                    .outputs
                    .iter()
                    .any(|d| d.id == out.id && d.sink == out.sink)
                {
                    return Ok(());
                }
                recheck = Instant::now() + Duration::from_millis(300);
            }
            thread::sleep(Duration::from_millis(if cold { 200 } else { 80 }));
        }
        if stopping() {
            return Ok(());
        }
        let required = required.context("could not find NAP and hardware FL/FR ports")?;
        // A profile change may have interrupted the first port lookup.
        // Complete the handshake even on a subsequent refresh.
        if !child.ready {
            run(engine()?, &["--status"])?;
            child.ready = true;
            child.check()?;
        }
        if !started && (self.preset != preset || changed) {
            // Port discovery can overlap a newer GUI selection. Serialize
            // the check and switch with the client's switch-and-save pair.
            // The event loop will pick up any superseding settings.
            let _settings = config::settings_lock()?;
            if Config::read()? != *cfg {
                return Ok(());
            }
            switch(preset, false)?;
        }
        let repaired = audio::connect(&required)?;
        // A desktop choice of another output is respected while pinned.
        // Selecting a device explicitly in NAP re-enables the virtual default.
        let activate = started || changed || selection_changed || default == out.sink;
        if activate && !stopping() {
            if default != VIRTUAL {
                run("pactl", &["set-default-sink", VIRTUAL])?;
                thread::sleep(Duration::from_millis(150));
            }
            out.move_playback()?;
        }
        if changed || repaired || self.preset != preset {
            eprintln!("NAP Output → {} ({preset})", out.name);
        }
        self.history.retain(|id| id != &out.id);
        self.history.insert(0, out.id.clone());
        self.history.truncate(16);
        self.sink.clone_from(&out.sink);
        self.preset = preset.to_owned();
        Ok(())
    }
}

pub fn serve() -> Result<()> {
    let lock = config::lock("router.lock")?;
    lock.try_lock()
        .context("another NAP router is already running")?;
    // SAFETY: the handler only stores an atomic flag. The main loop owns all
    // graph changes, including shutdown.
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t);
    }
    let guard = nvidia::Guard::start()?;
    if stopping() {
        return Ok(());
    }
    let mut route = Route::default();
    let result = serve_route(&mut route);
    // A worker can exit a few milliseconds before the journal follower
    // notices the driver error. Check again before reporting a failure.
    if result.is_err()
        && !stopping()
        && let Some(guard) = guard.as_ref()
    {
        guard.check_boot();
    }
    if !route.sink.is_empty() && audio::default_sink().as_deref().is_ok_and(|d| d == VIRTUAL) {
        let _ = run("pactl", &["set-default-sink", &route.sink]);
    }
    // The user unit has Restart=on-failure. Don't create new CUDA contexts
    // on a device the kernel has already lost.
    if nvidia::must_release() {
        Ok(())
    } else {
        result
    }
}

fn serve_route(route: &mut Route) -> Result<()> {
    let (_subscription, events) = subscribe()?;
    let mut cfg = Config::read()?;
    let mut selection_changed = false;
    while !stopping() {
        route.refresh(&cfg, selection_changed)?;
        let until = Instant::now() + Duration::from_secs(5);
        selection_changed = false;
        while !stopping() && Instant::now() < until {
            if let Some(child) = &mut route.child {
                child.check()?;
            }
            let event = match events.recv_timeout(Duration::from_millis(200)) {
                Ok(()) => {
                    thread::sleep(Duration::from_millis(100));
                    let _ = events.try_recv();
                    true
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => bail!("PulseAudio server disconnected"),
            };
            let updated = Config::read()?;
            if event || updated != cfg {
                selection_changed = updated.selected != cfg.selected;
                cfg = updated;
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auto_follows_desktop_accessories_and_previous_device() {
        let [speaker, hdmi, bluetooth] = [
            "alsa_output.pci-test.analog-stereo",
            "alsa_output.pci-test.hdmi-stereo",
            "bluez_output.00_01_02_03_04_05.1",
        ]
        .map(|name| {
            Output::from_sink(
                &json!({"name":name, "index":1, "channel_map":"front-left,front-right"}),
            )
            .unwrap()
        });
        assert_eq!(hdmi.kind, "HDMI");
        let all = [speaker, hdmi, bluetooth];
        let [speaker, hdmi, bt] = &all;
        let mut route = Route::default();
        let choose = |r: &Route, default: &str| r.choose(&all, "auto", default).unwrap().id.clone();
        assert_eq!(choose(&route, &speaker.sink), speaker.id);
        route.history = vec![speaker.id.clone()];
        route.previous = vec![speaker.id.clone(), hdmi.id.clone()];
        assert_eq!(choose(&route, VIRTUAL), bt.id);
        assert_eq!(choose(&route, &hdmi.sink), hdmi.id);
        route.history.insert(0, bt.id.clone());
        route.previous.push(bt.id.clone());
        assert_eq!(
            route.choose(&all[..2], "auto", VIRTUAL).unwrap().id,
            speaker.id
        );
        assert!(route.choose(&all[..2], &bt.id, &speaker.sink).is_none());
        assert!(route.choose(&all, "auto", "alsa_output.mono").is_none());
    }
}
