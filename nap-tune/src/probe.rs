//! Deterministic offline measurement. No audio ports or playback are opened.
use std::f64::consts::TAU;

use anyhow::{Result, ensure};
use nap_core::{Engine, NapParams};

const RATE: usize = 48_000;
const AMPLITUDE: f64 = 0.018;
pub(crate) const TONES: [f32; 12] = [
    36., 68., 112., 160., 252., 500., 1000., 2010., 3390., 5510., 8410., 11990.,
];

type Frame = [f32; 2];

pub(crate) struct Probe(Vec<Frame>);

pub(crate) struct Reading {
    pub(crate) peak_db: f32,
    pub(crate) gain_db: [f32; TONES.len()],
}

impl Reading {
    pub(crate) fn mid_db(&self) -> f32 {
        (self.gain_db[5] + self.gain_db[6]) * 0.5
    }

    pub(crate) fn bass_db(&self) -> f32 {
        self.gain_db[..4].iter().sum::<f32>() * 0.25 - self.mid_db()
    }
}

impl Probe {
    pub(crate) fn new() -> Self {
        // Phase-staggered tones, common bass and partly decorrelated highs.
        // Leave room after the analysis window for STFT and limiter lookahead.
        let mut input = vec![[0.0; 2]; RATE * 3 / 2];
        for (i, frame) in input.iter_mut().enumerate() {
            let time = i as f64 / RATE as f64;
            if time < 1.1 {
                for (k, &hz) in TONES.iter().enumerate() {
                    let phase = TAU * (hz as f64 * time + (k * k) as f64 / 24.);
                    let offset = if hz < 250. { 0. } else { 0.7 };
                    frame[0] += (AMPLITUDE * phase.sin()) as f32;
                    frame[1] += (AMPLITUDE * (phase + offset).sin()) as f32;
                }
            } else {
                // A separate, loud decaying kick and bright transient exercise
                // the dynamics and limiter without contaminating the tone gains.
                let t = time - 1.1;
                let kick = 0.81 * (TAU * (98. * t - 74. * t * t)).sin() * (-6. * t).exp();
                let hit = 0.17 * (TAU * 3550. * t).sin() * (-15. * t).exp();
                *frame = [(kick + hit) as f32, (kick - hit) as f32];
            }
        }
        Self(input)
    }

    pub(crate) fn render(&self, params: &NapParams) -> Result<Reading> {
        let mut engine = Engine::new(params, 2048, RATE as u32)?;
        let hop = engine.hop_frames();
        let delay = engine.latency_frames();
        let mut output = vec![[0.; 2]; (self.0.len() + delay).next_multiple_of(hop)];
        let mut input = vec![[0.; 2]; hop];
        let mut chunks = self.0.chunks(hop);
        for dest in output.chunks_exact_mut(hop) {
            let src = chunks.next().unwrap_or_default();
            input[..src.len()].copy_from_slice(src);
            input[src.len()..].fill([0.; 2]);
            engine.process_hop(&input, dest)?;
        }
        ensure!(
            output.as_flattened().iter().all(|x| x.is_finite()),
            "non-finite output during probe"
        );
        Ok(measure(&output[delay..]))
    }
}

fn measure(frames: &[Frame]) -> Reading {
    let peak = frames
        .as_flattened()
        .iter()
        .map(|x| x.abs())
        .fold(0f32, f32::max);
    // Every tone completes an integer number of cycles in this half-second
    // window. Use quadrature projection so phase delays do not count as attenuation.
    let window = &frames[RATE / 2..RATE];
    let gain_db = TONES.map(|hz| {
        let omega = TAU * hz as f64 / RATE as f64;
        let mut a = [0.; 2];
        let mut b = [0.; 2];
        for (i, frame) in window.iter().enumerate() {
            let (s, c) = (omega * i as f64).sin_cos();
            for channel in 0..2 {
                a[channel] += s * f64::from(frame[channel]);
                b[channel] += c * f64::from(frame[channel]);
            }
        }
        let power: f64 = a.into_iter().chain(b).map(|p| p * p).sum();
        let gain = (2. * power).sqrt() / (window.len() as f64 * AMPLITUDE);
        (20. * gain.max(1e-8).log10()) as f32
    });
    Reading {
        peak_db: 20. * peak.max(1e-8).log10(),
        gain_db,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_probe_reads_flat_and_stresses_dynamics() {
        let input = Probe::new();
        let dry = measure(&input.0);
        assert!(dry.gain_db.iter().all(|db| db.abs() < 0.001));
        assert!(dry.bass_db().abs() < 0.001);
        assert!((-2.0..0.0).contains(&dry.peak_db));
    }
}
