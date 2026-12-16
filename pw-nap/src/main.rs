mod audio;
mod control;
mod filter;
mod hybrid;
mod remote;
mod transition;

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
    #[arg(long, hide = true)]
    render_worker: bool,
    /// Native or EasyEffects preset name or JSON path.
    #[arg(long, default_value = "tactile-spatial-balanced")]
    preset: String,
    /// List built-in and native presets as JSON without connecting to PipeWire or CUDA.
    #[arg(long, exclusive = true)]
    list_presets: bool,
    /// Check GPU stereo processing offline, without opening PipeWire.
    #[arg(long, exclusive = true)]
    check_gpu: bool,
    /// Create the NAP Output virtual sink. Link its monitors to this filter, then to a device.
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
    if options.list_presets {
        println!("{}", serde_json::to_string(&nap_core::PresetInfo::list())?);
        return Ok(());
    }
    if options.check_gpu {
        nap_core::configure_backend()?;
        let device = nap_core::check_gpu(options.fft_size, options.sample_rate)?;
        println!("PASS offline and live stereo GPU graphs on {device}");
        return Ok(());
    }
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

    if options.render_worker {
        return remote::render(format, &options.preset, options.worker_priority);
    }
    if !hybrid::configured() {
        nap_core::configure_backend()?;
    }
    // Install the loop's signal mask before HIP starts any worker threads.
    // They must inherit it for SIGTERM to reach the signalfd on shutdown.
    pipewire::init();
    let mainloop = MainLoopRc::new(None)?;
    let running = Rc::new(Cell::new(true));
    let _signals = [Signal::INT, Signal::TERM].map(|signal| {
        let flag = running.clone();
        mainloop
            .loop_()
            .add_signal_local(signal, move || flag.set(false))
    });
    if nap_core::using_zluda() {
        let device = nap_core::check_gpu(format.fft, format.rate)
            .context("Checking ZLUDA before connecting to PipeWire")?;
        eprintln!("pw-nap: verified stereo GPU processing on {device}");
    }
    let (audio, worker, switches) =
        audio::pipeline(format, &options.preset, options.worker_priority)?;
    // A cold driver compile can outlive a service stop timeout. Don't leave
    // a stale control socket if shutdown interrupts that initial compile.
    let socket = control::Socket::bind(&path)?;
    let algorithm = audio.algorithm;
    let fixed = i32::try_from(algorithm + format.hop())?;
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
