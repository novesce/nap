use std::time::Instant;

use anyhow::{Result, ensure};
use nap_core::{Engine, HopTiming, NapParams};

use crate::audio::{Audio, Frame};

struct Measurement {
    events: HopTiming,
    host_ms: f64,
}

pub(crate) struct Render {
    pub(crate) frames: Vec<Frame>,
    latency: usize,
    measurements: Vec<Measurement>,
    elapsed: f64,
}

/// Flush the engine with silence, then align its output to the original samples.
/// Delay may span a fractional hop. Only the final padded samples are discarded.
pub(crate) fn process(input: &Audio, params: &NapParams, fft_size: usize) -> Result<Render> {
    let mut engine = Engine::new(params, fft_size, input.rate)?;
    let hop = fft_size / 4;
    ensure!(hop > 0, "invalid hop size");
    let latency = engine.latency_frames();
    let end = input.frames.len() + latency;
    let count = end.div_ceil(hop);
    let mut measurements = Vec::with_capacity(count);
    let mut frames = vec![[0.0; 2]; count * hop];
    let mut block = vec![[0.0; 2]; hop];
    let mut chunks = input.frames.chunks(hop);
    let started = Instant::now();
    for destination in frames.chunks_exact_mut(hop) {
        let source = chunks.next().unwrap_or_default();
        block[..source.len()].copy_from_slice(source);
        block[source.len()..].fill([0.0; 2]);
        let begin = Instant::now();
        let events = engine.process_hop(&block, destination)?;
        let host_ms = begin.elapsed().as_secs_f64() * 1000.0;
        measurements.push(Measurement { events, host_ms });
    }
    let elapsed = started.elapsed().as_secs_f64();
    frames.copy_within(latency..end, 0);
    frames.truncate(input.frames.len());
    ensure!(
        frames.as_flattened().iter().all(|v| v.is_finite()),
        "engine emitted non-finite audio"
    );
    Ok(Render {
        frames,
        latency,
        measurements,
        elapsed,
    })
}

struct Stats {
    mean: f64,
    p99: f64,
    max: f64,
}

impl Render {
    /// Print only after processing so console I/O cannot influence deadlines.
    pub(crate) fn print_hops(&self, rate: u32, fft_size: usize) -> Result<()> {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let budget = 1000. * (fft_size / 4) as f64 / f64::from(rate);
        let delay = 1000. * self.latency as f64 / f64::from(rate);
        writeln!(
            out,
            "hop,h2d_ms,gpu_ms,d2h_ms,wall_ms,algorithm_plus_wall_ms,budget_percent"
        )?;
        for (i, m) in self.measurements.iter().enumerate() {
            let e = m.events;
            writeln!(
                out,
                "{i},{:.6},{:.6},{:.6},{:.6},{:.6},{:.4}",
                e.h2d_ms,
                e.gpu_ms,
                e.d2h_ms,
                m.host_ms,
                delay + m.host_ms,
                100. * m.host_ms / budget
            )?;
        }
        Ok(())
    }

    fn timings(&self, name: &str, read: impl Fn(&Measurement) -> f64) -> Stats {
        let mut values: Vec<f64> = self.measurements.iter().map(read).collect();
        values.sort_unstable_by(f64::total_cmp);
        let n = values.len();
        let stats = Stats {
            mean: values.iter().sum::<f64>() / n as f64,
            p99: values[n - n / 100 - 1],
            max: values[n - 1],
        };
        println!(
            "{name:<22} {:10.4} {:10.4} {:10.4}",
            stats.mean, stats.p99, stats.max
        );
        stats
    }

    /// Host time includes synchronization and the work measured by CUDA events.
    /// Adding GPU time to the host interval would count that work twice.
    pub(crate) fn report(&self, rate: u32, fft_size: usize) {
        let hop = fft_size / 4;
        let budget = 1000.0 * hop as f64 / f64::from(rate);
        let latency_ms = 1000.0 * self.latency as f64 / f64::from(rate);
        let duration = self.frames.len() as f64 / f64::from(rate);
        println!(
            "{duration:.3} s at {rate} Hz, FFT {fft_size}, hop {hop}, {} calls including flush",
            self.measurements.len()
        );
        println!(
            "Processing {:.4} s ({:.2}x realtime, excluding setup and I/O)",
            self.elapsed,
            duration / self.elapsed
        );
        println!(
            "{:<22} {:>10} {:>10} {:>10}",
            "Per hop (ms)", "mean", "p99", "max"
        );
        self.timings("H2D", |m| f64::from(m.events.h2d_ms));
        self.timings("GPU kernels + FFT", |m| f64::from(m.events.gpu_ms));
        self.timings("D2H", |m| f64::from(m.events.d2h_ms));
        self.timings("CUDA events total", |m| {
            f64::from(m.events.h2d_ms + m.events.gpu_ms + m.events.d2h_ms)
        });
        let host = self.timings("Host wall time", |m| m.host_ms);
        println!(
            "{:<22} {:10.4} {:10.4} {:10.4}",
            "Algorithmic + host",
            latency_ms + host.mean,
            latency_ms + host.p99,
            latency_ms + host.max
        );
        let used = 100.0 * host.mean / budget;
        let missed = self
            .measurements
            .iter()
            .filter(|m| m.host_ms > budget)
            .count();
        println!(
            "Algorithmic delay {} frames ({latency_ms:.4} ms), excluding device / graph buffers",
            self.latency
        );
        println!(
            "Hop budget {budget:.4} ms, {used:.2}% used on average, {:.2}% headroom, {:.2}% used at p99",
            100.0 - used,
            100.0 * host.p99 / budget
        );
        println!(
            "Offline calls over hop budget: {missed}/{}",
            self.measurements.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio, metrics};

    #[test]
    fn cuda_bypass_reconstructs_non_aligned_stereo() -> Result<()> {
        let mut input = audio::signal(48_037);
        input.frames[0] = [0.48, -0.22];
        input.frames[48_036] = [-0.21, 0.72];
        let config = concat!(env!("CARGO_MANIFEST_DIR"), "/../presets/bypass.json");
        let params = NapParams::load(config)?;
        let render = process(&input, &params, 2048)?;
        assert_eq!(render.frames.len(), input.frames.len());
        let residual = metrics::residual_db(&input.frames, &render.frames);
        println!("GPU bypass residual {residual:.3} dB relative to input");
        assert!(residual < -110.0);
        Ok(())
    }
}
