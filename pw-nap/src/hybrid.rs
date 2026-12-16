//! Keep the virtual sink, sample clock and control socket alive across GPU
//! changes. Native CUDA and ZLUDA need different library bindings, so only
//! the render processes change. No system power policy is written.
use crate::{audio::Format, remote::Remote};
use anyhow::{Context, Result, ensure};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

static LOST: AtomicBool = AtomicBool::new(false);
extern "C" fn lost(_: libc::c_int) {
    LOST.store(true, Ordering::Relaxed);
}
pub fn nvidia_lost() -> bool {
    LOST.load(Ordering::Relaxed)
}

pub fn configured() -> bool {
    env::var_os("NAP_ZLUDA_DIR").is_none()
        && env::var_os("NAP_BATTERY_ZLUDA_DIR").is_some_and(|s| !s.is_empty())
}

fn plugged(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.trim() == "1")
}

pub fn native_allowed() -> bool {
    !nvidia_lost() && env::var_os("NAP_AC_ONLINE").is_some_and(|path| plugged(Path::new(&path)))
}

// React to battery immediately. Require a stable adapter before opening
// NVIDIA again so a bouncing plug cannot repeatedly spin up the device.
struct Power {
    online: PathBuf,
    since: Option<Instant>,
}
impl Power {
    fn battery(&mut self, now: Instant) -> bool {
        self.update(now, plugged(&self.online), nvidia_lost())
    }
    fn update(&mut self, now: Instant, ac: bool, fault: bool) -> bool {
        if fault || !ac {
            self.since = None;
            return true;
        }
        now.duration_since(*self.since.get_or_insert(now)) < Duration::from_secs(3)
    }
}

struct Renderer {
    gpu: Remote,
    amd: bool,
}
struct Shared {
    battery: AtomicBool,
    amd: AtomicBool,
    failed: AtomicBool,
}
pub struct Control {
    send: Producer<Renderer>,
    retired: Consumer<(Renderer, bool)>,
    state: Arc<Shared>,
    pending: Option<(bool, JoinHandle<Result<Renderer>>)>,
    requested: Option<String>,
    retry: Instant,
    fading: bool,
    dir: PathBuf,
    format: Format,
    priority: i32,
    power: Power,
    poll: Instant,
}
pub struct Render {
    receive: Consumer<Renderer>,
    retire: Producer<(Renderer, bool)>,
    state: Arc<Shared>,
    active: Renderer,
    next: Option<Renderer>,
    scratch: Vec<[f32; 2]>,
    dry: Vec<[f32; 2]>,
    cursor: usize,
    fade: usize,
    progress: usize,
}

pub fn open(format: Format, name: &str, priority: i32, delay: usize) -> Result<(Render, Control)> {
    let online = PathBuf::from(
        env::var_os("NAP_AC_ONLINE").context("Set NAP_AC_ONLINE to the mains online file")?,
    );
    let dir =
        PathBuf::from(env::var_os("NAP_BATTERY_ZLUDA_DIR").context("Missing battery ZLUDA path")?);
    ensure!(
        dir.is_absolute() && online.is_absolute(),
        "Use absolute paths for automatic GPU selection"
    );
    // SAFETY: SIGUSR1 is reserved for the router's NVIDIA-loss notification
    // in automatic mode. The handler only sets a process-local atomic flag.
    unsafe {
        libc::signal(libc::SIGUSR1, lost as *const () as libc::sighandler_t);
    }
    if env::var_os("NAP_NVIDIA_LOST").as_deref() == Some("1".as_ref()) {
        lost(0);
    }
    let mut amd = nvidia_lost() || !plugged(&online);
    let gpu = match Remote::start(format, name, priority, amd.then_some(dir.as_path())) {
        Err(e) if !amd => {
            eprintln!("NVIDIA unavailable, using ZLUDA: {e:#}");
            if plugged(&online) {
                lost(0);
            }
            amd = true;
            Remote::start(format, name, priority, Some(&dir))?
        }
        other => other?,
    };
    let gpu = if !amd && (nvidia_lost() || !plugged(&online)) {
        drop(gpu);
        amd = true;
        Remote::start(format, name, priority, Some(&dir))?
    } else {
        gpu
    };
    let (send, receive) = RingBuffer::new(1);
    let (retire, retired) = RingBuffer::new(1);
    let state = Arc::new(Shared {
        battery: AtomicBool::new(amd),
        amd: AtomicBool::new(amd),
        failed: AtomicBool::new(false),
    });
    let now = Instant::now();
    let power = Power {
        online,
        since: (!amd).then_some(now - Duration::from_secs(3)),
    };
    let render = Render {
        receive,
        retire,
        state: state.clone(),
        active: Renderer { gpu, amd },
        next: None,
        scratch: vec![[0.; 2]; format.hop()],
        dry: vec![[0.; 2]; delay],
        cursor: 0,
        fade: format.rate as usize / 50,
        progress: 0,
    };
    Ok((
        render,
        Control {
            send,
            retired,
            state,
            pending: None,
            requested: None,
            retry: now,
            fading: false,
            dir,
            format,
            priority,
            power,
            poll: now,
        },
    ))
}

impl Control {
    pub fn amd(&self) -> bool {
        self.state.amd.load(Ordering::Acquire)
    }
    pub fn switching(&self) -> bool {
        self.pending.is_some()
            || self.fading
            || self.requested.is_some()
            || self.state.failed.load(Ordering::Acquire)
    }

    pub fn enqueue(&mut self, name: &str) -> Result<()> {
        ensure!(!self.switching(), "Previous preset is still fading in");
        self.requested = Some(name.to_owned());
        self.poll = Instant::now();
        self.retry = self.poll;
        Ok(())
    }

    fn failure(&mut self, amd: bool, now: Instant) {
        self.requested = None;
        if !amd && !self.state.battery.load(Ordering::Acquire) {
            lost(0);
        }
        self.retry = if amd {
            now + Duration::from_secs(3)
        } else {
            now
        };
    }

    pub fn collect(&mut self, preset: &mut String) -> Result<()> {
        let now = Instant::now();
        // Check even during a long driver startup or a fade. The DSP thread
        // can stop feeding NVIDIA without waiting for the AMD worker.
        if now >= self.poll || nvidia_lost() && !self.state.battery.load(Ordering::Acquire) {
            let battery = self.power.battery(now);
            self.state.battery.store(battery, Ordering::Release);
            self.poll = now + Duration::from_millis(100);
        }
        if let Ok((old, applied)) = self.retired.pop() {
            self.fading = false;
            if applied {
                if let Some(name) = self.requested.take() {
                    *preset = name;
                }
                eprintln!(
                    "pw-nap: active GPU {}",
                    if self.amd() {
                        "AMD ZLUDA"
                    } else {
                        "NVIDIA CUDA"
                    }
                );
            } else if old.amd == self.state.battery.load(Ordering::Acquire) {
                eprintln!("pw-nap: incoming render worker failed");
                self.failure(old.amd, now);
            }
            drop(old);
        }
        if self.fading {
            return Ok(());
        }
        if let Some((_, task)) = self.pending.as_ref() {
            if !task.is_finished() {
                return Ok(());
            }
            let (target, task) = self.pending.take().unwrap();
            let result = task
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("GPU preparation stopped")));
            let battery = self.power.battery(Instant::now());
            self.state.battery.store(battery, Ordering::Release);
            if target != battery {
                // Discard a stale launch and retry any requested preset on
                // the correct device, even if the old backend is still fine.
                return Ok(());
            }
            match result {
                Ok(renderer) => {
                    ensure!(
                        self.send.push(renderer).is_ok(),
                        "GPU transition already queued"
                    );
                    self.fading = true;
                }
                Err(error) => {
                    eprintln!("pw-nap: could not start render worker: {error:#}");
                    self.failure(target, now);
                }
            }
            return Ok(());
        }
        let amd = self.state.battery.load(Ordering::Acquire);
        if now < self.retry
            || (self.requested.is_none()
                && amd == self.amd()
                && !self.state.failed.load(Ordering::Acquire))
        {
            return Ok(());
        }
        let (format, priority, dir) = (self.format, self.priority, self.dir.clone());
        let name = self.requested.as_ref().unwrap_or(preset).clone();
        let task = thread::Builder::new()
            .name("nap-prepare".into())
            .spawn(move || {
                let gpu = Remote::start(format, &name, priority, amd.then_some(dir.as_path()))?;
                Ok(Renderer { gpu, amd })
            })?;
        self.pending = Some((amd, task));
        Ok(())
    }
}

impl Render {
    pub fn skipping_silence(&self) -> bool {
        self.active.gpu.skipping_silence()
    }
    fn stop_active(&mut self) {
        self.active.gpu.disconnect();
        self.state.failed.store(true, Ordering::Release);
    }
    fn accept(&mut self) -> Result<()> {
        if self.next.is_none() {
            self.next = self.receive.pop().ok();
            self.progress = 0;
        }
        let battery = self.state.battery.load(Ordering::Acquire) || nvidia_lost();
        if battery && !self.active.amd && !self.state.failed.load(Ordering::Relaxed) {
            self.stop_active();
        }
        if self.next.as_ref().is_some_and(|next| next.amd != battery) {
            self.finish(false)?;
        }
        Ok(())
    }
    fn finish(&mut self, applied: bool) -> Result<()> {
        if let Some(mut old) = self.next.take() {
            if applied {
                std::mem::swap(&mut self.active, &mut old);
                self.state.amd.store(self.active.amd, Ordering::Release);
                self.state.failed.store(false, Ordering::Release);
            }
            ensure!(
                self.retire.push((old, applied)).is_ok(),
                "GPU retirement queue full"
            );
        }
        Ok(())
    }
    pub fn idle(&mut self) -> Result<()> {
        self.accept()?;
        self.finish(true)
    }

    /// True means the entire hop is dry. The RT queue fades into it before
    /// the first affected frame, even if the GPU disappeared mid-render.
    pub fn process(&mut self, src: &[[f32; 2]], out: &mut [[f32; 2]]) -> Result<bool> {
        self.accept()?;
        if !self.state.failed.load(Ordering::Relaxed) && self.active.gpu.process(src, out).is_err()
        {
            if !self.active.amd {
                lost(0);
            }
            self.stop_active();
        }
        // Maintain a delay-matched dry path even when the GPU is healthy.
        // During a power cut or worker fault it covers the whole startup
        // interval without dropping a hop or ever touching the PipeWire clock.
        let dry = self.state.failed.load(Ordering::Relaxed);
        for (sample, output) in src.iter().zip(out.iter_mut()) {
            let delayed = std::mem::replace(&mut self.dry[self.cursor], *sample);
            if dry {
                *output = delayed;
            }
            self.cursor += 1;
            if self.cursor == self.dry.len() {
                self.cursor = 0;
            }
        }
        let Some(next) = self.next.as_mut() else {
            return Ok(dry);
        };
        // A blocking hop on the previous graph may have outlived an unplug
        // or just reported loss of the same device during a preset switch.
        if !next.amd && (nvidia_lost() || self.state.battery.load(Ordering::Acquire)) {
            self.finish(false)?;
            return Ok(dry);
        }
        if next.gpu.process(src, &mut self.scratch).is_err() {
            if !next.amd {
                lost(0);
            }
            self.finish(false)?;
            return Ok(dry);
        }
        for (frame, new) in out.iter_mut().zip(&self.scratch) {
            let wet =
                (self.progress.saturating_sub(self.dry.len()) as f32 / self.fade as f32).min(1.);
            for (v, s) in frame.iter_mut().zip(new) {
                *v += wet * (*s - *v);
            }
            self.progress += 1;
        }
        if self.progress >= self.dry.len() + self.fade {
            self.finish(true)?;
        }
        Ok(dry && self.progress <= self.dry.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_requires_stable_mains_and_no_driver_fault() {
        let mut power = Power {
            online: PathBuf::new(),
            since: None,
        };
        let mut now = Instant::now();
        assert!(power.battery(now)); // Missing power source.
        assert!(power.update(now, true, false));
        now += Duration::from_millis(2999);
        assert!(power.update(now, true, false));
        assert!(power.update(now, false, false));
        assert!(power.update(now, true, false));
        now += Duration::from_secs(3);
        assert!(!power.update(now, true, false));
        assert!(power.update(now, true, true));
        assert!(power.update(now, true, false));
        now += Duration::from_secs(3);
        assert!(!power.update(now, true, false));
        assert!(power.update(now, false, false));
    }
}
