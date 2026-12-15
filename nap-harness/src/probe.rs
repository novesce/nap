//! Fixed-timing stereo test. Inputs to the measurements must already be aligned.
use std::f64::consts::{FRAC_PI_2, TAU};

use anyhow::{Result, ensure};
use rustfft::{FftPlanner, num_complex::Complex64};

use crate::audio::{self, Audio, Frame};

const RATE: usize = 48_000;
const MS: usize = RATE / 1000;
const LENGTH: usize = 24 * RATE;
const SONG: std::ops::Range<usize> = 1500 * MS..13_500 * MS;
const BASS: [f64; 4] = [57., 79., 91., 115.];
const PILOTS: [f64; 2] = [1677., 3929.];
const SWEEP_START: f64 = 25.;
const SWEEP_END: f64 = 16000.;

fn fade(i: usize, n: usize, edge_ms: usize) -> f64 {
    let edge = i.min(n - 1 - i) as f64 / (edge_ms * MS) as f64;
    (FRAC_PI_2 * edge.min(1.)).sin().powi(2)
}

// Distinct deterministic 500–6200 Hz noise bursts for aligning external recordings.
fn marker(out: &mut [Frame], mut seed: u32) {
    let n = out.len();
    let mut bins = vec![Complex64::default(); n];
    for k in 500 * n / RATE..=6200 * n / RATE {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let phase = TAU * f64::from(seed) / f64::from(u32::MAX);
        bins[k] = Complex64::from_polar(1., phase);
        bins[n - k] = bins[k].conj();
    }
    FftPlanner::new().plan_fft_inverse(n).process(&mut bins);
    let mut peak = 0_f64;
    for (i, bin) in bins.iter_mut().enumerate() {
        bin.re *= fade(i, n, 17);
        peak = peak.max(bin.re.abs());
    }
    for (frame, bin) in out.iter_mut().zip(bins) {
        *frame = [(0.055 * bin.re / peak) as f32; 2];
    }
}

pub(crate) fn generate() -> Audio {
    let mut frames = vec![[0.; 2]; LENGTH];
    marker(&mut frames[800 * MS..1100 * MS], 8101);
    marker(&mut frames[22_350 * MS..22_650 * MS], 8102);
    frames[SONG].copy_from_slice(&audio::signal(SONG.len()).frames);

    for i in 0..RATE {
        let t = i as f64 / RATE as f64;
        let center = 0.018 * (TAU * PILOTS[0] * t).sin();
        let side = 0.014 * (TAU * PILOTS[1] * t).sin();
        let ramp = ((t - 0.35).min(0.65 - t) / 0.008).clamp(0., 1.);
        let bass = 0.6 * (FRAC_PI_2 * ramp).sin().powi(2);
        let edge = fade(i, RATE, 8);
        for (k, hz) in BASS.iter().enumerate() {
            let mid = center + bass * (TAU * hz * t).sin();
            frames[(14 + k) * RATE + i] = [mid + side, mid - side].map(|v| (edge * v) as f32);
        }

        // One-second logarithmic sweeps in mono, side, left and right.
        let b = (SWEEP_END / SWEEP_START).ln();
        let sweep =
            (0.048 * fade(i, RATE, 20) * (TAU * SWEEP_START * (t * b).exp_m1() / b).sin()) as f32;
        frames[18 * RATE + i] = [sweep, sweep];
        frames[19 * RATE + i] = [sweep, -sweep];
        frames[20 * RATE + i] = [sweep, 0.];
        frames[21 * RATE + i] = [0., sweep];
    }
    Audio {
        rate: RATE as u32,
        frames,
    }
}

pub(crate) fn music(frames: &[Frame], rate: u32) -> Result<&[Frame]> {
    ensure!(rate == RATE as u32, "probe requires a 48 kHz source");
    ensure!(
        frames.len() == LENGTH,
        "expected a complete 24-second probe"
    );
    Ok(&frames[SONG])
}

/// Intended channel relative to opposite channel on each hard-panned
/// sweep. Exclude mono bass and the high-frequency fade. Preserve the
/// sign so a channel swap shows up as negative separation.
pub(crate) fn separation(frames: &[Frame], rate: u32) -> Result<[Option<f64>; 2]> {
    music(frames, rate)?;
    let offset =
        |hz: f64| (RATE as f64 * (hz / SWEEP_START).ln() / (SWEEP_END / SWEEP_START).ln()) as usize;
    Ok(std::array::from_fn(|ch| {
        let start = (20 + ch) * RATE;
        let window = &frames[start + offset(280.)..start + offset(9600.)];
        let energy = |c: usize| window.iter().map(|f| f64::from(f[c]).powi(2)).sum::<f64>();
        let db = 10. * (energy(ch) / energy(1 - ch)).log10();
        db.is_finite().then_some(db)
    }))
}

/// Largest positive pilot attenuation in dB across the four bass bursts.
/// Each 40 ms Hann window measures just one pilot, with 10 ms between centers.
pub(crate) fn dips(frames: &[Frame], rate: u32) -> Result<[Option<f64>; 2]> {
    music(frames, rate)?;
    const N: usize = 40 * MS;
    let mut worst = [Some(0_f64); 2];
    for (ch, hz) in PILOTS.iter().enumerate() {
        let kernel = |frequency: f64| {
            (0..N)
                .map(|i| {
                    let w = 0.5 - 0.5 * (TAU * i as f64 / (N - 1) as f64).cos();
                    Complex64::from_polar(w, -TAU * frequency * i as f64 / RATE as f64)
                })
                .collect::<Vec<_>>()
        };
        let pilot = kernel(*hz);
        let neighbors = [kernel(hz - 100.), kernel(hz + 100.)];
        let sign = if ch == 0 { 1. } else { -1. };
        for k in 0..BASS.len() {
            let level = |ms: usize, weights: &[Complex64]| {
                let start = (14 + k) * RATE + ms * MS - N / 2;
                let bin: Complex64 = frames[start..start + N]
                    .iter()
                    .zip(weights)
                    .map(|(&[l, r], w)| *w * (f64::from(l) + sign * f64::from(r)))
                    .sum();
                // Half the channel sum/difference times the two-sided amplitude
                // correction leaves division by the Hann window sum.
                let amp = bin.norm() * 2. / (N - 1) as f64;
                20. * amp.max(1e-12).log10()
            };
            let median = |weights: &[Complex64]| {
                let mut before = (100..=300)
                    .step_by(10)
                    .map(|ms| level(ms, weights))
                    .collect::<Vec<_>>();
                before.sort_unstable_by(f64::total_cmp);
                before[before.len() / 2]
            };
            let baseline = median(&pilot);
            // Reject weak pilots and broadband noise. Losing one pilot
            // to a codec must not invalidate the other measurement.
            if baseline <= -80. || neighbors.iter().any(|n| median(n) + 12. > baseline) {
                worst[ch] = None;
                break;
            }
            let minimum = (350..=650)
                .step_by(10)
                .map(|ms| level(ms, &pilot))
                .fold(f64::INFINITY, f64::min);
            worst[ch] = worst[ch].map(|v| v.max(baseline - minimum));
        }
    }
    ensure!(
        worst.iter().any(Option::is_some),
        "no reliable pilots in probe"
    );
    Ok(worst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_layout_and_dips() -> Result<()> {
        let Audio { mut frames, rate } = generate();
        assert_eq!(frames.len(), LENGTH);
        assert!(frames.as_flattened().iter().all(|v| v.abs() < 1.));
        assert_eq!(music(&frames, rate)?, audio::signal(12 * RATE).frames);
        assert_ne!(
            frames[800 * MS..1100 * MS],
            frames[22_350 * MS..22_650 * MS]
        );
        assert!(
            dips(&frames, rate)?
                .iter()
                .all(|db| db.is_some_and(|v| v < 0.01))
        );
        // Introduce independent losses in different bursts to exercise both maxima.
        for [l, r] in &mut frames[15_400 * MS..15_600 * MS] {
            let mid = (*l + *r) / 2.;
            *l -= 0.5 * mid;
            *r -= 0.5 * mid;
        }
        for [l, r] in &mut frames[17_400 * MS..17_600 * MS] {
            let side = (*l - *r) / 2.;
            *l -= 0.75 * side;
            *r += 0.75 * side;
        }
        let [Some(center), Some(side)] = dips(&frames, rate)? else {
            panic!("missing pilot")
        };
        assert!((center - 6.0206).abs() < 0.01);
        assert!((side - 12.0412).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn separation_tracks_each_pan_and_reports_undefined_ratios() -> Result<()> {
        let Audio { mut frames, rate } = generate();
        assert_eq!(separation(&frames, rate)?, [None, None]);
        assert!(separation(&frames[..RATE], rate).is_err());
        for [l, r] in &mut frames[20 * RATE..21 * RATE] {
            *r = -*l * 0.1;
        }
        for [l, r] in &mut frames[21 * RATE..22 * RATE] {
            *l = *r * 2.;
        }
        let [Some(left), Some(right)] = separation(&frames, rate)? else {
            panic!("missing separation")
        };
        assert!((left - 20.).abs() < 0.01 && (right + 6.0206).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn rejects_incomplete_or_missing_pilots() {
        let Audio { mut frames, rate } = generate();
        assert!(music(&frames, 44_100).is_err());
        assert!(dips(&frames[..LENGTH - 1], rate).is_err());
        for frame in &mut frames[16 * RATE..17 * RATE] {
            frame[1] = frame[0];
        }
        assert_eq!(dips(&frames, rate).unwrap()[1], None);
        let unrelated = audio::signal(LENGTH);
        assert!(dips(&unrelated.frames, rate).is_err());
        frames[16 * RATE..17 * RATE].fill([0., 0.]);
        assert!(dips(&frames, rate).is_err());
    }
}
