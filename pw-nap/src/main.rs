mod audio;
mod control;
mod filter;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use pipewire::loop_::{Signal, Timeout};
use pipewire::main_loop::MainLoopRc;

use audio::{Format, MAX_QUANTUM};

#[derive(Parser)]
#[command(about = "NAP — Novesce Audio Processor for PipeWire (CUDA stereo filter)")]
struct Options {
    /// Native or EasyEffects preset name or JSON path.
    #[arg(long, default_value = "tactile-spatial-balanced")]
    preset: String,
    /// Create the NAP Headphones virtual sink. Link its monitors to this filter, then to a device.
    #[arg(long, conflicts_with_all = ["status", "switch"])]
    sink: bool,
    /// FFT length with a quarter-window hop. Use 256 for low latency.
    #[arg(long, default_value_t = 2048)]
    fft_size: usize,
    /// PipeWire graph sample rate.
    #[arg(long, default_value_t = 48000)]
    sample_rate: u32,
    /// Request a graph quantum in frames. Default is one hop, minimum 128.
    #[arg(long)]
    quantum: Option<usize>,
    /// Request Linux round-robin priority for the CUDA thread only. Zero disables it.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(i32).range(0..=20))]
    worker_priority: i32,
    /// Control socket. Defaults to $XDG_RUNTIME_DIR/pw-gpudap.sock.
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Switch an already running filter to this preset or reload its JSON.
    #[arg(long, value_name = "PRESET", conflicts_with = "status")]
    switch: Option<String>,
    /// Show the running filter's quantum, latency, and xrun counters.
    #[arg(long)]
    status: bool,
}

/// Stay below PipeWire's data loops. Desktop users without RT permission
/// can still use the normal scheduler without privileged configuration.
fn worker_priority(priority: i32) {
    if priority == 0 {
        return;
    }
    let param = libc::sched_param {
        sched_priority: priority,
    };
    // SAFETY: pid 0 addresses the calling Linux thread only. param is a
    // valid, initialized value borrowed for the duration of the syscall.
    if unsafe { libc::sched_setscheduler(0, libc::SCHED_RR, &param) } != 0 {
        eprintln!(
            "Using regular CUDA thread scheduling ({})",
            std::io::Error::last_os_error()
        );
    }
}

fn main() -> Result<()> {
    let options = Options::parse();
    let path = control::socket_path(options.socket)?;
    if options.status || options.switch.is_some() {
        return control::request(&path, options.switch);
    }
    let format = Format {
        fft: options.fft_size,
        rate: options.sample_rate,
        quantum: options.quantum.unwrap_or((options.fft_size / 4).max(128)),
    };
    ensure!(
        (32..=MAX_QUANTUM).contains(&format.quantum),
        "quantum must be 32..16384 frames"
    );
    ensure!(
        format.fft.is_power_of_two() && (256..=8192).contains(&format.fft),
        "FFT size must be a power of two from 256 to 8192"
    );
    ensure!(
        (32000..=192000).contains(&format.rate),
        "unsupported sample rate"
    );

    pipewire::init();
    let mainloop = MainLoopRc::new(None)?;
    let running = Rc::new(Cell::new(true));
    let _signals = [Signal::INT, Signal::TERM].map(|signal| {
        let flag = running.clone();
        mainloop
            .loop_()
            .add_signal_local(signal, move || flag.set(false))
    });
    let socket = control::Socket::bind(&path)?;
    let engine = format.prepare(&options.preset)?;
    let algorithm = engine.latency_frames();
    let fixed = i32::try_from(algorithm + format.hop())?;
    let (audio, worker, switches) = audio::pipeline(format, engine)?;
    let stats = audio.stats.clone();
    let mut service = control::Service::new(socket, switches, format, algorithm, options.preset);
    let filter = filter::Filter::connect(mainloop.loop_(), format, audio, fixed)?;
    let sink = options
        .sink
        .then(|| filter::sink(&mainloop, format.rate))
        .transpose()?;
    let gpu = thread::Builder::new()
        .name("nap-cuda".into())
        .spawn(move || {
            worker_priority(options.worker_priority);
            worker.run()
        })?;
    eprintln!(
        "pw-nap: {fixed} frames + {} graph cycles, socket {}",
        format.cycles(),
        path.display()
    );
    let result: Result<()> = (|| {
        while running.get() && !gpu.is_finished() {
            mainloop
                .loop_()
                .iterate(Timeout::Finite(Duration::from_millis(10)));
            filter.check()?;
            let actual = stats.wrong_rate.load(Ordering::Relaxed);
            ensure!(
                actual == 0,
                "graph rate changed, restart with --sample-rate {actual}"
            );
            service.poll(&stats)?;
        }
        Ok(())
    })();
    drop(sink);
    drop(filter);
    let joined = gpu
        .join()
        .ok()
        .context("CUDA worker terminated unexpectedly")?;
    eprintln!("{}", service.status(&stats));
    joined?;
    result
}
