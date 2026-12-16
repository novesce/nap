//! Stereo audio transport. The RT side owns the clock, so a late GPU result
//! can never shift a later sample to a different point on the timeline.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::{hybrid, transition::Transition};
use anyhow::{Result, ensure};
use nap_core::{Engine, LiveEngine, NapParams, PresetSender};
use rtrb::{Consumer, Producer, RingBuffer};

type Stereo = [f32; 2];

#[derive(Clone, Copy, Default)]
struct Frame {
    index: u64,
    samples: Stereo,
    fallback: bool,
}

pub const MAX_QUANTUM: usize = 16384;

#[derive(Clone, Copy)]
pub struct Format {
    pub fft: usize,
    pub rate: u32,
    pub quantum: usize,
}

impl Format {
    pub fn hop(self) -> usize {
        self.fft / 4
    }

    /// Queue a full cycle in addition to hop alignment. Small requested
    /// quanta get a second cycle for worker scheduling. Keep this multiplier
    /// fixed for the lifetime of the advertised SPA latency.
    pub fn cycles(self) -> usize {
        if self.quantum >= 2 * self.hop() { 1 } else { 2 }
    }

    /// Build and prime a complete stream on the control thread.
    pub fn prepare(self, name: &str) -> Result<Box<Engine>> {
        let params = NapParams::load(name)?;
        let mut engine = Box::new(Engine::new(&params, self.fft, self.rate)?);
        let silence = vec![[0.0; 2]; self.hop()];
        let mut output = silence.clone();
        engine.process_hop(&silence, &mut output)?;
        Ok(engine)
    }
}

#[derive(Default)]
pub struct Stats {
    pub frames: AtomicU64,
    pub quantum: AtomicU64,
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
    pub wrong_rate: AtomicU64,
    pub idle: AtomicBool,
}

pub struct Realtime {
    input: Producer<Frame>,
    output: Consumer<Frame>,
    dry: Box<[Stereo]>,
    cursor: u64,
    transition: Transition,
    hop: usize,
    cycles: usize,
    pub algorithm: usize,
    pub stats: Arc<Stats>,
}

pub enum Switches {
    Fixed(PresetSender),
    Auto(Box<hybrid::Control>),
}

enum Processor {
    Fixed(LiveEngine),
    Auto(Box<hybrid::Render>),
}

impl Processor {
    fn idle(&mut self) -> Result<()> {
        match self {
            Self::Fixed(e) => e.idle(),
            Self::Auto(e) => e.idle(),
        }
    }
    fn skipping_silence(&self) -> bool {
        match self {
            Self::Fixed(e) => e.skipping_silence(),
            Self::Auto(e) => e.skipping_silence(),
        }
    }
    fn process_hop(&mut self, src: &[Stereo], out: &mut [Stereo]) -> Result<bool> {
        match self {
            Self::Fixed(e) => e.process_hop(src, out).map(|()| false),
            Self::Auto(e) => e.process(src, out),
        }
    }
}

pub struct Worker {
    input: Consumer<Frame>,
    output: Producer<Frame>,
    active: Processor,
    format: Format,
    stats: Arc<Stats>,
}

/// Allocate all callback storage before connecting any ports.
pub fn pipeline(format: Format, name: &str, priority: i32) -> Result<(Realtime, Worker, Switches)> {
    let (algorithm, active, switches) = if hybrid::configured() {
        let delay = Engine::latency_for_hop(format.hop());
        let (render, control) = hybrid::open(format, name, priority, delay)?;
        (
            delay,
            Processor::Auto(Box::new(render)),
            Switches::Auto(Box::new(control)),
        )
    } else {
        let engine = format.prepare(name)?;
        let delay = engine.latency_frames();
        let (mut active, switches) = LiveEngine::pair(engine)?;
        if nap_core::using_zluda() {
            active.enable_silence_skip();
        } else if std::env::var_os("NAP_NVIDIA_PCI").is_some_and(|v| !v.is_empty()) {
            active.enable_nvidia_guard()?;
            eprintln!("pw-nap: NVIDIA blocking sync and digital silence suppression enabled");
        }
        (delay, Processor::Fixed(active), Switches::Fixed(switches))
    };
    let capacity = (format.cycles() + 2) * MAX_QUANTUM + algorithm + format.hop();
    let (capture, input) = RingBuffer::new(capacity);
    let (output, playback) = RingBuffer::new(capacity);
    let transition = Transition::new(format.rate, format.fft);
    let audio = Realtime {
        input: capture,
        output: playback,
        dry: vec![[0.0; 2]; capacity].into_boxed_slice(),
        cursor: 0,
        hop: format.hop(),
        cycles: format.cycles(),
        algorithm: algorithm + transition.delay(),
        transition,
        stats: Arc::default(),
    };
    let worker = Worker {
        input,
        output,
        active,
        format,
        stats: audio.stats.clone(),
    };
    Ok((audio, worker, switches))
}

impl Realtime {
    /// Never wait for CUDA. Both late results and explicit GPU handoffs
    /// enter the same delayed fade. Only an actual RT miss increments xruns.
    pub fn process(
        &mut self,
        count: usize,
        mut read: impl FnMut(usize) -> Stereo,
        mut write: impl FnMut(usize, Stereo),
    ) {
        let buffer = self.hop + self.cycles * count;
        let dry_delay = buffer + self.algorithm - self.transition.delay();
        let mut late = false;
        let mut full = false;
        for i in 0..count {
            let index = self.cursor;
            let samples = read(i);
            let slot = index as usize % self.dry.len();
            self.dry[slot] = samples;
            full |= self
                .input
                .push(Frame {
                    index,
                    samples,
                    fallback: false,
                })
                .is_err();
            let dry = index
                .checked_sub(dry_delay as u64)
                .map_or([0.; 2], |t| self.dry[t as usize % self.dry.len()]);
            let wet = match index.checked_sub(buffer as u64) {
                None => Some([0.; 2]),
                Some(due) => match self.take(due) {
                    Some(frame) => (!frame.fallback).then_some(frame.samples),
                    None => {
                        late = true;
                        None
                    }
                },
            };
            write(i, self.transition.push(wet, dry));
            self.cursor = index.wrapping_add(1);
        }
        self.stats.quantum.store(count as u64, Ordering::Relaxed);
        self.stats.frames.store(self.cursor, Ordering::Relaxed);
        if late {
            self.stats.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if full {
            self.stats.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn take(&mut self, due: u64) -> Option<Frame> {
        while self.output.peek().ok()?.index < due {
            self.output.pop().ok()?;
        }
        if self.output.peek().ok()?.index == due {
            self.output.pop().ok()
        } else {
            None
        }
    }
}

impl Worker {
    /// Bind CUDA on this thread before processing any real samples.
    pub fn run(mut self) -> Result<()> {
        let hop = self.format.hop();
        let mut batch = vec![Frame::default(); hop];
        let mut source = vec![[0.0; 2]; hop];
        let mut rendered = source.clone();
        self.active.process_hop(&source, &mut rendered)?;
        let mut last = Instant::now();
        let mut slow = 0u64;
        let mut longest = Duration::ZERO;
        let budget = Duration::from_secs_f64(hop as f64 / f64::from(self.format.rate));
        let spacing = budget.mul_f32(0.92);
        while !self.input.is_abandoned() {
            if self.input.pop_entire_slice(&mut batch).is_err() {
                if last.elapsed() >= Duration::from_millis(100) {
                    self.active.idle()?;
                    self.stats
                        .idle
                        .store(self.active.skipping_silence(), Ordering::Relaxed);
                    last = Instant::now();
                }
                // Keep the normal response time during playback. While
                // skipping zeros, poll at most one millisecond later and
                // stay well inside a hop, even at small FFT sizes.
                let poll = if self.active.skipping_silence() {
                    (budget / 8).clamp(Duration::from_micros(80), Duration::from_millis(1))
                } else {
                    Duration::from_micros(80)
                };
                thread::sleep(poll);
                continue;
            }
            // With a two-hop callback the second half isn't due until the
            // following graph cycle. Space its submission by one hop rather
            // than leaving the mobile GPU idle for an entire quantum. If
            // another full hop is already queued, catch up immediately.
            if self.format.quantum == 2 * hop
                && batch
                    .first()
                    .is_some_and(|f| f.index % (2 * hop as u64) != 0)
                && self.input.slots() < hop
            {
                let wait = spacing.saturating_sub(last.elapsed());
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
            }
            last = Instant::now();
            for (dst, frame) in source.iter_mut().zip(&batch) {
                *dst = frame.samples;
            }
            let fallback = self.active.process_hop(&source, &mut rendered)?;
            self.stats
                .idle
                .store(self.active.skipping_silence(), Ordering::Relaxed);
            let elapsed = last.elapsed();
            longest = longest.max(elapsed);
            slow += u64::from(elapsed > budget);
            for (frame, samples) in batch.iter_mut().zip(&rendered) {
                frame.samples = *samples;
                frame.fallback = fallback;
            }
            ensure!(
                self.output.push_entire_slice(&batch).is_ok(),
                "output queue full"
            );
        }
        eprintln!("CUDA worker max hop {longest:?}, {slow} over the hop budget");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processing_preserves_time_through_late_results_and_renderer_failure() {
        // One 1 ms fade spans six full callbacks at 192 kHz. The dry
        // channel carries a ramp so any dropped or duplicated frame is visible.
        let q = 32;
        let hop = 128;
        let engine = Engine::latency_for_hop(hop);
        let transition = Transition::new(192000, 4 * hop);
        let lookahead = transition.delay();
        let size = 4096;
        let (input, _capture) = RingBuffer::new(size);
        let (mut rendered, output) = RingBuffer::new(size);
        let mut rt = Realtime {
            input,
            output,
            dry: vec![[0.; 2]; size].into_boxed_slice(),
            cursor: 0,
            hop,
            cycles: 2,
            algorithm: engine + lookahead,
            transition,
            stats: Arc::default(),
        };
        let buffer = hop + 2 * q;
        let delay = buffer + rt.algorithm;
        let dry = |i: usize| [i as f32 / size as f32, -0.25];
        let result = |i: usize| {
            let fallback = (1800..1920).contains(&i);
            let samples = match i.checked_sub(engine) {
                Some(k) if !fallback => [dry(k)[0], 0.25],
                Some(_) => [0.91; 2], // flagged as unusable during handover
                None => [0.; 2],
            };
            Frame {
                index: i as u64,
                samples,
                fallback,
            }
        };
        let mut last = 0.25;
        for start in (0usize..3072).step_by(q) {
            if let Some(due) = start.checked_sub(buffer) {
                if due == 1056 {
                    // Include the entire stale batch on the following callback.
                    for i in 1024..1056 {
                        assert!(rendered.push(result(i)).is_ok());
                    }
                }
                if due != 1024 {
                    for i in due..due + q {
                        assert!(rendered.push(result(i)).is_ok());
                    }
                }
            }
            rt.process(
                q,
                |i| dry(start + i),
                |i, frame| {
                    let t = start + i;
                    if t < delay {
                        assert_eq!(frame, [0.; 2]);
                        return;
                    }
                    assert_eq!(frame[0], dry(t - delay)[0]);
                    let index = t - buffer - lookahead;
                    if (1024..1056).contains(&index) || (1800..1920).contains(&index) {
                        assert_eq!(frame[1], -0.25);
                    }
                    if index < 800 || (1300..1500).contains(&index) || index > 2200 {
                        assert_eq!(frame[1], 0.25);
                    }
                    assert!((frame[1] - last).abs() < 0.004);
                    last = frame[1];
                },
            );
        }
        assert_eq!(rt.stats.underruns.load(Ordering::Relaxed), 1);
        assert_eq!(rt.stats.overruns.load(Ordering::Relaxed), 0);
    }
}
