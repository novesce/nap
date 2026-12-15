use std::f64::consts::TAU;

use anyhow::Result;
use ebur128::{EbuR128, Mode};
use rustfft::{FftPlanner, num_complex::Complex64};

use crate::audio::Frame;

const FFT: usize = 4096;
const EDGES: [u32; 6] = [20, 120, 500, 2000, 6000, 20000];

fn energy(frames: &[Frame]) -> f64 {
    frames
        .as_flattened()
        .iter()
        .map(|&x| f64::from(x).powi(2))
        .sum()
}

/// Error power relative to the original stereo signal, after delay compensation.
pub(crate) fn residual_db(dry: &[Frame], wet: &[Frame]) -> f64 {
    let error = dry
        .as_flattened()
        .iter()
        .zip(wet.as_flattened())
        .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
        .sum::<f64>();
    10.0 * (error / energy(dry)).log10()
}

pub(crate) struct Levels {
    pub(crate) lufs: f64,
    pub(crate) peak: f64,
    pub(crate) crest: f64,
}

pub(crate) fn levels(frames: &[Frame], rate: u32) -> Result<Levels> {
    let mut meter = EbuR128::new(2, rate, Mode::I | Mode::TRUE_PEAK)?;
    meter.add_frames_f32(frames.as_flattened())?;
    let lufs = meter.loudness_global()?;
    let sample_peak = meter.sample_peak(0)?.max(meter.sample_peak(1)?);
    // Flush the interpolator without padding the integrated loudness measurement.
    meter.add_frames_f32(&[0.0; 128])?;
    let peak = meter.true_peak(0)?.max(meter.true_peak(1)?);
    let rms = (energy(frames) / frames.as_flattened().len() as f64).sqrt();
    Ok(Levels {
        lufs,
        peak: 20.0 * peak.log10(),
        crest: 20.0 * (sample_peak / rms).log10(),
    })
}

#[derive(Default)]
struct Envelope {
    attack: f64,
    sustain: f64,
}

impl Envelope {
    fn ratio(&self, attacks: usize, steady: usize) -> f64 {
        10.0 * ((self.attack / attacks as f64) / (self.sustain / steady as f64)).log10()
    }
}

/// Compare exactly the same attacks in both streams. The first 20 ms after
/// a 6 dB rise above the dry 50 ms envelope is transient, using 5 ms windows.
/// Ignore silence so long pauses do not inflate transient contrast.
fn transient_ratio(dry: &[Frame], wet: &[Frame], rate: u32) -> (f64, f64) {
    let mut dry_energy = Envelope::default();
    let mut wet_energy = Envelope::default();
    let mut baseline = None;
    let mut hold = 0;
    let (mut attacks, mut steady) = (0, 0);
    let window = (rate as usize / 200).max(1);
    for (before, after) in dry.chunks(window).zip(wet.chunks(window)) {
        let power = energy(before);
        let mean = power / before.as_flattened().len() as f64;
        let previous = baseline.get_or_insert(mean);
        if mean > 4.0 * *previous && hold == 0 {
            hold = 4;
        }
        *previous += 0.09516 * (mean - *previous);
        if mean > 1e-8 {
            if hold > 0 {
                dry_energy.attack += power;
                wet_energy.attack += energy(after);
                attacks += before.len();
            } else {
                dry_energy.sustain += power;
                wet_energy.sustain += energy(after);
                steady += before.len();
            }
        }
        hold = (hold - 1).max(0);
    }
    (
        dry_energy.ratio(attacks, steady),
        wet_energy.ratio(attacks, steady),
    )
}

#[derive(Clone, Copy, Default)]
struct Bin {
    left: f64,
    right: f64,
    cross: Complex64,
    weight: f64,
}

#[derive(Default)]
struct Band {
    left: f64,
    right: f64,
    in_phase: f64,
    locked: f64,
    weight: f64,
}

impl Band {
    fn correlation(&self) -> f64 {
        self.in_phase / (self.left * self.right).sqrt()
    }

    fn coherence(&self) -> f64 {
        self.locked / self.weight
    }
}

/// Welch-style cross spectra on 50% overlapping Hann windows. Accumulating
/// each bin in time first keeps a stable delay phase-coherent across bins.
fn spatial(frames: &[Frame], rate: u32) -> [Band; EDGES.len() - 1] {
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let mut scratch = vec![Complex64::default(); fft.get_inplace_scratch_len()];
    let mut left = vec![Complex64::default(); FFT];
    let mut right = left.clone();
    let mut bins = vec![Bin::default(); FFT / 2 + 1];
    let win = (0..FFT)
        .map(|n| 0.5 - 0.5 * (TAU * n as f64 / FFT as f64).cos())
        .collect::<Vec<_>>();
    for start in (0..frames.len() + FFT / 2).step_by(FFT / 2) {
        for n in 0..FFT {
            let pair = (start + n)
                .checked_sub(FFT / 2)
                .and_then(|i| frames.get(i))
                .copied()
                .unwrap_or_default();
            left[n] = Complex64::from(f64::from(pair[0]) * win[n]);
            right[n] = Complex64::from(f64::from(pair[1]) * win[n]);
        }
        fft.process_with_scratch(&mut left, &mut scratch);
        fft.process_with_scratch(&mut right, &mut scratch);
        for (index, bin) in bins.iter_mut().enumerate() {
            let cross = left[index] * right[index].conj();
            bin.left += left[index].norm_sqr();
            bin.right += right[index].norm_sqr();
            bin.cross += cross;
            bin.weight += cross.norm();
        }
    }
    let mut bands = std::array::from_fn(|_| Band::default());
    for (index, bin) in bins.iter().enumerate() {
        let hz = index as f64 * f64::from(rate) / FFT as f64;
        let Some(i) = EDGES
            .windows(2)
            .position(|b| (f64::from(b[0])..f64::from(b[1])).contains(&hz))
        else {
            continue;
        };
        let band = &mut bands[i];
        band.left += bin.left;
        band.right += bin.right;
        band.in_phase += bin.cross.re;
        // Phase locking weighted by |L| |R|, so silent bins have no influence.
        band.locked += bin.cross.norm();
        band.weight += bin.weight;
    }
    bands
}

fn value(x: f64) -> String {
    if x.is_finite() {
        format!("{x:.4}")
    } else {
        "n/a".into()
    }
}

fn row(label: &str, dry: f64, wet: f64) {
    println!("{label:<30} {:>12} {:>12}", value(dry), value(wet));
}

pub(crate) fn report(dry: &[Frame], wet: &[Frame], rate: u32) -> Result<()> {
    let original = levels(dry, rate)?;
    let processed = levels(wet, rate)?;
    let (before, after) = transient_ratio(dry, wet, rate);
    println!("{:<30} {:>12} {:>12}", "Signal metrics", "dry", "wet");
    row("Integrated loudness (LUFS)", original.lufs, processed.lufs);
    row("True peak (dBTP)", original.peak, processed.peak);
    row("Crest factor (dB)", original.crest, processed.crest);
    row("Transient / steady (dB)", before, after);

    let original = spatial(dry, rate);
    let processed = spatial(wet, rate);
    println!(
        "{:<17} {:>20} {:>20}",
        "Stereo band (Hz)", "correlation L/R", "phase coherence"
    );
    println!(
        "{:<17} {:>9} {:>10} {:>9} {:>10}",
        "", "dry", "wet", "dry", "wet"
    );
    for ((before, after), edges) in original.iter().zip(processed).zip(EDGES.windows(2)) {
        let label = format!("{}–{}", edges[0], edges[1]);
        println!(
            "{label:<17} {:>9} {:>10} {:>9} {:>10}",
            value(before.correlation()),
            value(after.correlation()),
            value(before.coherence()),
            value(after.coherence())
        );
    }
    let residual = residual_db(dry, wet);
    if !residual.is_nan() {
        println!("Wet-minus-dry RMS relative to input: {residual:.3} dB");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverted_channels_are_phase_locked_but_anticorrelated() {
        let signal = (0..9600)
            .map(|i| {
                let x = (TAU * 1000.0 * i as f64 / 48000.0).sin() as f32;
                [x, -x]
            })
            .collect::<Vec<_>>();
        let bands = spatial(&signal, 48000);
        assert!((bands[2].correlation() + 1.0).abs() < 1e-8);
        assert!((bands[2].coherence() - 1.0).abs() < 1e-8);
    }

    #[test]
    fn level_and_crest_follow_reference_tone() -> Result<()> {
        let signal = (0..48000)
            .map(|i| {
                let x = (TAU * 1000.0 * i as f64 / 48000.0).sin() as f32;
                [x * 0.5; 2]
            })
            .collect::<Vec<_>>();
        let levels = levels(&signal, 48000)?;
        assert!((levels.lufs + 6.0).abs() < 0.15);
        assert!((levels.crest - 3.01).abs() < 0.01);
        assert!((levels.peak + 6.02).abs() < 0.05);
        Ok(())
    }

    #[test]
    fn limiter_catches_inter_sample_peaks_across_hops() -> Result<()> {
        use crate::{audio::Audio, render};
        let params: nap_core::NapParams =
            serde_json::from_str(r#"{"mono_bass_hz":0,"ceiling_db":-1,"limiter_release_ms":10}"#)?;
        let frames = (0..48000)
            .map(|i| {
                // At Fs/4 the first tone's samples miss the actual maximum by 3 dB.
                let tone = (TAU * (i as f64 * 0.25 + 0.125)).sin() as f32;
                let hi = (TAU * i as f64 * 0.394).cos() as f32;
                let pulse = if i % 512 == 511 { 2.9 } else { 0. };
                match i / 12000 {
                    0 => [1.18 * tone; 2],
                    1 => [pulse + 0.6 * hi, -0.5 * tone],
                    2 => [2.2 * hi, 1.2 * tone],
                    _ => [0.3 * hi, pulse - 0.5 * hi],
                }
            })
            .collect();
        let dry = Audio {
            rate: 48000,
            frames,
        };
        for n in [256, 2048] {
            let rendered = render::process(&dry, &params, n)?;
            let peak = levels(&rendered.frames, 48000)?.peak;
            println!("FFT {n} stress peak {peak:.3} dBTP");
            assert!((-1.8..=-1.0).contains(&peak), "measured {peak} dBTP");
        }
        Ok(())
    }
}
