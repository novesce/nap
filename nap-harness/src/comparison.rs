//! Reference comparisons are offline only. Render first, then run an
//! independent, longer-window analysis on both signals at identical gain
//! within each stereo pair. No normalization is applied to the saved WAV.
use std::f64::consts::TAU;

use anyhow::{Context, Result, ensure};
use cudarc::{
    cufft::{
        CudaFft,
        sys::{cufftType::CUFFT_R2C, float2},
    },
    driver::CudaContext,
};
use serde_json::{Value, json};

use crate::{
    audio::{Audio, Frame},
    metrics, probe,
};

const FFT: usize = 8192;
const BINS: usize = FFT / 2 + 1;
const BATCH: usize = 16;
const BANDS: [(u32, u32); 9] = [
    (20, 40),
    (30, 80),
    (80, 160),
    (160, 350),
    (350, 1000),
    (1000, 4000),
    (350, 4000),
    (4000, 9000),
    (9000, 14000),
];

#[derive(Default, Clone, Copy)]
struct Power {
    mid: f64,
    side: f64,
}

fn db(power: f64) -> f64 {
    10. * power.log10()
}

impl Power {
    fn level(self) -> f64 {
        db(self.mid + self.side)
    }

    fn width(self) -> f64 {
        db(self.side / self.mid)
    }

    fn fold(self) -> f64 {
        db(self.mid / (self.mid + self.side))
    }
}

/// 75% overlap. Batch in fixed storage, including a zero-padded final
/// batch. Accumulate only complete windows. Normalize one-sided spectra
/// to mean stereo power so total = mid + side, even in the mono case.
fn spectrum(frames: &[Frame], rate: u32) -> Result<[Power; BANDS.len()]> {
    ensure!(frames.len() >= FFT, "need at least {FFT} frames");
    let ctx = CudaContext::new(0)?;
    let stream = ctx.new_stream()?;
    let fft = CudaFft::plan_1d(FFT as i32, CUFFT_R2C, (2 * BATCH) as i32, stream.clone())?;
    let mut input = vec![0f32; 2 * BATCH * FFT];
    let mut time = stream.alloc_zeros::<f32>(input.len())?;
    let mut out = stream.alloc_zeros::<float2>(2 * BATCH * BINS)?;
    let mut bins = vec![float2 { x: 0., y: 0. }; 2 * BATCH * BINS];
    let mut powers = [Power::default(); BANDS.len()];
    let window = (0..FFT)
        .map(|i| (0.5 - 0.5 * (TAU * i as f64 / (FFT - 1) as f64).cos()) as f32)
        .collect::<Vec<_>>();
    let count = 1 + (frames.len() - FFT) / (FFT / 4);
    let scale = 2.
        / (count as f64 * FFT as f64 * window.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>());
    let edge = |hz: u32| (hz as usize * FFT).div_ceil(rate as usize);
    let ranges = BANDS.map(|(lo, hi)| edge(lo)..edge(hi));
    for first in (0..count).step_by(BATCH) {
        let n = BATCH.min(count - first);
        input.fill(0.);
        for j in 0..n {
            let start = (first + j) * (FFT / 4);
            let row = &mut input[2 * j * FFT..2 * (j + 1) * FFT];
            for (i, &[l, r]) in frames[start..start + FFT].iter().enumerate() {
                row[i] = 0.5 * (l + r) * window[i];
                row[i + FFT] = 0.5 * (l - r) * window[i];
            }
        }
        stream.memcpy_htod(&input, &mut time)?;
        fft.exec_r2c(&time, &mut out)?;
        stream.memcpy_dtoh(&out, &mut bins)?;
        stream.synchronize()?;
        for row in bins.as_chunks::<{ 2 * BINS }>().0.iter().take(n) {
            let energy = |x: float2| f64::from(x.x).powi(2) + f64::from(x.y).powi(2);
            for (band, range) in powers.iter_mut().zip(&ranges) {
                for k in range.clone() {
                    band.mid += scale * energy(row[k]);
                    band.side += scale * energy(row[k + BINS]);
                }
            }
        }
    }
    ensure!(
        powers
            .iter()
            .all(|p| p.mid.is_finite() && p.side.is_finite()),
        "nonfinite spectrum"
    );
    Ok(powers)
}

struct Reading {
    levels: metrics::Levels,
    bands: [Power; BANDS.len()],
    dips: [Option<f64>; 2],
    separation: [Option<f64>; 2],
}

fn measure(frames: &[Frame], rate: u32, stress: bool) -> Result<Reading> {
    let (clip, dips, separation) = if stress {
        (
            probe::music(frames, rate)?,
            probe::dips(frames, rate)?,
            probe::separation(frames, rate)?,
        )
    } else {
        (frames, [None; 2], [None; 2])
    };
    let levels = metrics::levels(clip, rate)?;
    ensure!(
        levels.lufs.is_finite(),
        "integrated loudness unavailable, check duration and silence"
    );
    Ok(Reading {
        levels,
        bands: spectrum(clip, rate)?,
        dips,
        separation,
    })
}

fn show(x: f64) -> String {
    if x.is_finite() {
        format!("{x:+.2}")
    } else {
        "n/a".into()
    }
}

fn summary(r: &Reading) -> Value {
    json!({
        "lufs": r.levels.lufs, "true_peak_dbtp": r.levels.peak,
        "crest_db": r.levels.crest,
        "worst_center_dip_db": r.dips[0],
        "worst_side_dip_db": r.dips[1],
        "left_separation_db": r.separation[0],
        "right_separation_db": r.separation[1],
    })
}

pub(crate) fn report(
    dry: &Audio,
    wet: &[Frame],
    reference: &Audio,
    name: &str,
    stress: bool,
    machine: bool,
    render_fft: usize,
) -> Result<()> {
    ensure!(
        dry.rate == reference.rate && dry.frames.len() == reference.frames.len(),
        "reference must be time-aligned and match input frame count and sample rate"
    );
    if stress {
        let pilots = probe::dips(&dry.frames, dry.rate).context("checking dry probe")?;
        ensure!(
            pilots.iter().all(Option::is_some),
            "dry probe must have both pilots"
        );
    }
    let a = measure(&reference.frames, dry.rate, stress).context("measuring reference")?;
    let b = measure(wet, dry.rate, stress).context("measuring NAP")?;
    let gain = b.levels.lufs - a.levels.lufs;
    if !machine {
        println!(
            "\nReference comparison, NAP minus reference. Match by {:+.2} dB on NAP for analysis only.",
            -gain
        );
        println!(
            "{:<23} {:>10} {:>10}",
            if stress {
                "Music 1.5-13.5 s"
            } else {
                "Before matching"
            },
            "reference",
            "NAP"
        );
        for (label, x, y) in [
            ("Integrated LUFS", a.levels.lufs, b.levels.lufs),
            ("True peak dBTP", a.levels.peak, b.levels.peak),
            ("Crest dB", a.levels.crest, b.levels.crest),
        ] {
            println!("{label:<23} {x:>10.2} {y:>10.2}");
        }
        if stress {
            for (label, x, y) in [
                ("Worst center dip dB", a.dips[0], b.dips[0]),
                ("Worst side dip dB", a.dips[1], b.dips[1]),
                ("Left separation dB", a.separation[0], b.separation[0]),
                ("Right separation dB", a.separation[1], b.separation[1]),
            ] {
                let format =
                    |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "n/a".into());
                println!("{label:<23} {:>10} {:>10}", format(x), format(y));
            }
        }
        println!("Matched differences (dB). Wider images may lose more level in mono.");
        println!(
            "{:<14} {:>9} {:>9} {:>10} {:>10} {:>10}",
            "Band Hz", "total", "center", "side/mid", "fold ref", "fold NAP"
        );
    }
    let mut bands = serde_json::Map::new();
    for ((lo, hi), (x, y)) in BANDS.into_iter().zip(a.bands.into_iter().zip(b.bands)) {
        let key = format!("{lo}-{hi}");
        let total = y.level() - x.level() - gain;
        let center = db(y.mid) - db(x.mid) - gain;
        let width = y.width() - x.width();
        if !machine {
            println!(
                "{key:<14} {:>9} {:>9} {:>10} {:>10} {:>10}",
                show(total),
                show(center),
                show(width),
                show(x.fold()),
                show(y.fold())
            );
        }
        // serde_json maps undefined ratios (such as side/mid on two
        // perfectly mono signals) to null, never to a fabricated gain.
        bands.insert(
            key,
            json!({
                "matched_db": total, "matched_center_db": center,
                "side_mid_delta_db": width, "absolute_db": y.level() - x.level(),
                "reference_fold_db": x.fold(), "nap_fold_db": y.fold(),
            }),
        );
    }
    if machine {
        let result = json!({
            "preset": name, "rate": dry.rate, "probe": stress,
            "analysis_fft_size": FFT, "render_fft_size": render_fft,
            "analysis_seconds": if stress { [1.5,13.5] } else { [0., wet.len() as f64 / f64::from(dry.rate)] },
            "reference": summary(&a), "nap": summary(&b),
            "analysis_gain_db": -gain, "bands_hz": bands,
        });
        println!("{}", serde_json::to_string_pretty(&result)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_ratios_distinguish_center_from_width() {
        let mono = Power { mid: 1., side: 0. };
        let split = Power {
            mid: 0.5,
            side: 0.5,
        };
        assert_eq!(mono.level(), split.level());
        assert_eq!(mono.fold(), 0.);
        assert!((split.fold() + 3.0103).abs() < 0.001);
        assert_eq!(split.width(), 0.);
        assert!(json!(mono.width()).is_null());
    }

    #[test]
    #[ignore = "requires CUDA or a configured ZLUDA runtime"]
    fn batched_fft_recovers_known_mid_and_side_power() -> Result<()> {
        nap_core::configure_backend()?;
        let frames = (0..48_000)
            .map(|i| {
                let t = TAU * i as f64 / 48_000.;
                let m = 0.2 * (1500. * t).sin();
                let s = 0.1 * (750. * t).sin();
                [(m + s) as f32, (m - s) as f32]
            })
            .collect::<Vec<_>>();
        let bands = spectrum(&frames, 48_000)?;
        assert!((bands[6].width() + 6.0206).abs() < 0.002);
        assert!((bands[6].mid - 0.02).abs() < 1e-6);
        assert!((bands[6].side - 0.005).abs() < 1e-6);
        assert!(bands[4].mid < 1e-9 && bands[5].side < 1e-9);
        Ok(())
    }
}
