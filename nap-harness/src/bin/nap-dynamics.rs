//! Offline dynamics, nonlinear residual and true-peak checks on the actual CUDA pipeline.
use std::f64::consts::TAU;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use ebur128::{EbuR128, Mode};
use nap_core::{Engine, NapParams};
use serde_json::{Value, json};

const RATE: usize = 48_000;
const FFT: usize = 2048;
const STEP: usize = 2 * RATE;
// Measure 1.0 to 1.8 s of each step, clear of ramps and transients.
// The window contains 75 hops and integer periods of every probe tone.
const WINDOW: usize = RATE * 4 / 5;
const LEVELS: [f64; 4] = [-36., -24., -12., -6.];
type Frame = [f32; 2];

#[derive(Parser)]
#[command(
    about = "Measure dynamics and nonlinear residual through NAP offline. No audio device is opened."
)]
struct Args {
    /// Candidate preset name or JSON path.
    #[arg(long, default_value = "apex-horizon")]
    preset: String,
    /// Render the identical probes with a second preset name or JSON path.
    #[arg(long)]
    baseline: Option<String>,
    /// Emit all per-level metrics as JSON.
    #[arg(long)]
    json: bool,
}

struct Probe {
    label: &'static str,
    // Frequency and relative amplitude. Negative amplitudes encode a side tone.
    tones: &'static [(u32, f64)],
}

const PROBES: [Probe; 5] = [
    Probe {
        label: "80 Hz",
        tones: &[(80, 1.)],
    },
    Probe {
        label: "1 kHz",
        tones: &[(1000, 1.)],
    },
    Probe {
        label: "3.3 kHz",
        tones: &[(3300, 1.)],
    },
    Probe {
        label: "stereo",
        tones: &[(80, 1.), (1000, 0.8), (3300, -0.6)],
    },
    Probe {
        label: "60 + 7000",
        tones: &[(60, 4.), (7000, 1.)],
    },
];

fn phase(hz: u32, i: usize) -> f64 {
    TAU * ((i * hz as usize) % RATE) as f64 / RATE as f64
}

fn db(ratio: f64) -> f64 {
    20. * ratio.max(1e-12).log10()
}

fn signal() -> Vec<Frame> {
    let mut frames = Vec::with_capacity(STEP * LEVELS.len() * PROBES.len() + RATE);
    for probe in &PROBES {
        let waveform: Vec<_> = (0..RATE)
            .map(|i| {
                let mut pair = [0.; 2];
                for &(hz, amp) in probe.tones {
                    let x = phase(hz, i).sin();
                    pair[0] += amp.abs() * x;
                    pair[1] += amp * x;
                }
                pair
            })
            .collect();
        let peak = waveform
            .as_flattened()
            .iter()
            .map(|x| x.abs())
            .fold(0., f64::max);
        for level in LEVELS {
            let gain = 10f64.powf(level / 20.) / peak;
            for i in 0..STEP {
                let fade = (i.min(STEP - 1 - i) as f64 / 480.).min(1.);
                frames.push(waveform[i % RATE].map(|x| (x * gain * fade) as f32));
            }
        }
    }
    // Quarter-rate tone with sample peaks below its intersample peaks,
    // mixed with a higher tone and impulses on hop boundaries.
    for i in 0..RATE {
        let x = if i % (FFT / 4) == 0 {
            1.
        } else {
            0.80 * [1., 1., -1., -1.][i % 4] + 0.20 * phase(17400, i).sin()
        };
        frames.push([x as f32, -x as f32]);
    }
    frames
}

fn render(input: &[Frame], params: &NapParams) -> Result<Vec<Frame>> {
    let mut engine = Engine::new(params, FFT, RATE as u32)?;
    let delay = engine.latency_frames();
    let hop = engine.hop_frames();
    let mut out = vec![[0.; 2]; (input.len() + delay).next_multiple_of(hop)];
    let mut block = vec![[0.; 2]; hop];
    let mut source = input.chunks(hop);
    for destination in out.chunks_exact_mut(hop) {
        let piece = source.next().unwrap_or_default();
        block[..piece.len()].copy_from_slice(piece);
        block[piece.len()..].fill([0.; 2]);
        engine.process_hop(&block, destination)?;
    }
    out.copy_within(delay..delay + input.len(), 0);
    out.truncate(input.len());
    ensure!(
        out.as_flattened().iter().all(|s| s.is_finite()),
        "non-finite CUDA output"
    );
    Ok(out)
}

fn rms_db(frames: &[Frame]) -> f64 {
    let samples = frames.as_flattened();
    db((samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / samples.len() as f64).sqrt())
}

// Integer cycles make the sine and cosine basis vectors orthogonal.
// Project each channel independently so linear EQ, width, phase and delay
// do not inflate the residual. Subtract the fitted samples in f64 instead
// of subtracting near-equal energies at low distortion.
fn project(samples: &mut [[f64; 2]], hz: u32) -> f64 {
    let mut a = [0.; 2];
    let mut b = [0.; 2];
    for (i, x) in samples.iter().enumerate() {
        let (s, c) = phase(hz, i).sin_cos();
        for k in 0..2 {
            a[k] += x[k] * s;
            b[k] += x[k] * c;
        }
    }
    let scale = 2. / samples.len() as f64;
    let mut energy = 0.;
    for (i, x) in samples.iter_mut().enumerate() {
        let (s, c) = phase(hz, i).sin_cos();
        for k in 0..2 {
            let y = scale * (a[k] * s + b[k] * c);
            x[k] -= y;
            energy += y * y;
        }
    }
    energy
}

#[derive(Clone, Copy, Default)]
struct Distortion {
    residual: f64,
    harmonics: Option<f64>,
    imd: Option<f64>,
}

fn distortion(frames: &[Frame], probe: &Probe) -> Result<Distortion> {
    let mut samples: Vec<_> = frames.iter().map(|x| x.map(f64::from)).collect();
    let mut fitted = 0.;
    let mut carrier = 0.;
    for &(hz, _) in probe.tones {
        let energy = project(&mut samples, hz);
        fitted += energy;
        if hz == 7000 {
            carrier = energy;
        }
    }
    ensure!(fitted > 0., "silent probe at {}", probe.label);
    let residual = samples.as_flattened().iter().map(|x| x * x).sum::<f64>();
    let harmonics = if let [(hz, _)] = probe.tones {
        let energy: f64 = (2..=5).map(|n| project(&mut samples, hz * n)).sum();
        Some(db((energy / fitted).sqrt()))
    } else {
        None
    };
    let imd = if probe.tones.len() == 2 {
        ensure!(carrier > 0., "silent 7 kHz carrier");
        let sidebands = [6880, 6940, 7060, 7120].map(|hz| project(&mut samples, hz));
        Some(db((sidebands.iter().sum::<f64>() / carrier).sqrt()))
    } else {
        None
    };
    Ok(Distortion {
        residual: db((residual / fitted).sqrt()),
        harmonics,
        imd,
    })
}

fn true_peak(frames: &[Frame]) -> Result<f64> {
    let mut meter = EbuR128::new(2, RATE as u32, Mode::TRUE_PEAK)?;
    meter.add_frames_f32(frames.as_flattened())?;
    meter.add_frames_f32(&[0.; 128])?;
    Ok(db(meter.true_peak(0)?.max(meter.true_peak(1)?)))
}

#[derive(Clone, Copy, Default)]
struct Point {
    dry: f64,
    wet: f64,
    distortion: Distortion,
}

fn compression(points: &[Point], last: usize) -> f64 {
    (points[last].dry - points[0].dry) - (points[last].wet - points[0].wet)
}

fn measure(input: &[Frame], name: &str, table: bool) -> Result<Value> {
    let params = NapParams::load(name).with_context(|| format!("loading {name}"))?;
    let output = render(input, &params)?;
    let peak = true_peak(&output)?;
    let ceiling = (!params.bypass).then_some(f64::from(params.ceiling_db));
    let passed = ceiling.map(|limit| peak <= limit);
    if table {
        println!("\n{}  ({name})", params.name);
        println!("Probe       Peak in    RMS in   RMS out     Gain  Residual   H2-H5      IMD");
    }
    let mut rows = Vec::new();
    for (index, probe) in PROBES.iter().enumerate() {
        let mut steps = [Point::default(); LEVELS.len()];
        for (n, point) in steps.iter_mut().enumerate() {
            let start = (index * LEVELS.len() + n) * STEP + RATE;
            let range = start..start + WINDOW;
            let wet = &output[range.clone()];
            let distortion = distortion(wet, probe)?;
            *point = Point {
                dry: rms_db(&input[range]),
                wet: rms_db(wet),
                distortion,
            };
            if table {
                let optional = |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_default();
                println!(
                    "{:<10} {:>8.0} {:>9.3} {:>9.3} {:>8.3} {:>9.2} {:>8} {:>8}",
                    probe.label,
                    LEVELS[n],
                    point.dry,
                    point.wet,
                    point.wet - point.dry,
                    distortion.residual,
                    optional(distortion.harmonics),
                    optional(distortion.imd)
                );
            }
        }
        let last = steps.len() - 1;
        let dry = steps[last].dry - steps[0].dry;
        let wet = steps[last].wet - steps[0].wet;
        if table {
            println!(
                "  Span {dry:.3} → {wet:.3} dB   compression {:+.3} dB   through -12 dBFS {:+.3} dB",
                compression(&steps, last),
                compression(&steps, last - 1)
            );
        }
        rows.push(json!({
            "label": probe.label,
            "tones_hz": probe.tones.iter().map(|t| t.0).collect::<Vec<_>>(),
            "input_rms_dbfs": steps.map(|p| p.dry),
            "output_rms_dbfs": steps.map(|p| p.wet),
            "gain_db": steps.map(|p| p.wet - p.dry),
            "residual_db": steps.map(|p| p.distortion.residual),
            "harmonics_2_to_5_db": steps.map(|p| p.distortion.harmonics),
            "imd_db": steps.map(|p| p.distortion.imd),
            "input_span_db": dry, "output_span_db": wet,
            "compression_db": compression(&steps, last),
            "compression_to_minus12_db": compression(&steps, last - 1)
        }));
    }
    if table {
        match ceiling {
            Some(limit) => println!(
                "True peak {peak:.3} dBTP   ceiling {limit:.2} dBTP   {}",
                if passed == Some(true) { "PASS" } else { "OVER" }
            ),
            None => println!("True peak {peak:.3} dBTP   bypass has no limiter"),
        }
    }
    Ok(json!({"source":name,"preset":params.name,"probes":rows,
        "true_peak_dbtp":peak,"ceiling_dbtp":ceiling,"within_ceiling":passed}))
}

fn main() -> Result<()> {
    let args = Args::parse();
    nap_core::configure_backend()?;
    let input = signal();
    let peak = true_peak(&input)?;
    if !args.json {
        println!(
            "48 kHz   FFT {FFT}   phase-offset peak stress included   input peak {peak:.3} dBTP"
        );
        println!(
            "Levels in dBFS. Gain, residual and IMD in dB. Positive compression means a narrower span."
        );
        println!("Residual = unfitted energy relative to fitted tones (THD+N on sine rows).");
        println!("H2-H5 = combined 2nd–5th harmonics relative to the fundamental.");
        println!("IMD = 7 kHz ±60/120 Hz sidebands relative to the 7 kHz carrier.");
    }
    let candidate = measure(&input, &args.preset, !args.json)?;
    let baseline = args
        .baseline
        .as_ref()
        .map(|path| measure(&input, path, !args.json))
        .transpose()?;
    if args.json {
        println!(
            "{}",
            json!({"rate_hz":RATE, "fft_size":FFT, "input_peak_dbfs":LEVELS,
            "step_frames":STEP, "window_offset":RATE, "window_frames":WINDOW, "input_true_peak_dbtp":peak, "candidate":candidate, "baseline":baseline})
        );
    }
    ensure!(
        candidate["within_ceiling"] != false,
        "candidate exceeded its true-peak ceiling"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_gain_preserves_span_and_compression_has_a_sign() {
        let mut points = LEVELS.map(|x| Point {
            dry: x,
            wet: x + 2.,
            ..Default::default()
        });
        assert_eq!(compression(&points, 3), 0.);
        points[3].wet -= 5.;
        assert_eq!(compression(&points, 3), 5.);
        assert_eq!(compression(&points, 2), 0.);
        points[2].wet += 2.;
        assert_eq!(compression(&points, 2), -2.);
    }

    #[test]
    fn fitted_harmonics_and_noise_exclude_channel_phase_and_gain() -> Result<()> {
        let signal = (0..WINDOW)
            .map(|i| {
                let phi = phase(1000, i);
                let unrelated = 0.01 * phase(1460, i).cos();
                let rich = |p: f64| p.sin() + 0.01 * (3. * p).sin() + unrelated;
                [rich(phi) as f32, (0.4 * rich(phi + 1.2)) as f32]
            })
            .collect::<Vec<_>>();
        let result = distortion(&signal, &PROBES[1])?;
        // Equal-power harmonic and unrelated tone, each 40 dB below the fundamental.
        assert!((result.residual + 36.9897).abs() < 0.001);
        assert!((result.harmonics.unwrap() + 40.).abs() < 0.001);
        assert!(result.imd.is_none());
        Ok(())
    }

    #[test]
    fn imd_is_relative_to_the_carrier_not_the_bass() -> Result<()> {
        let signal = (0..WINDOW)
            .map(|i| {
                let x =
                    4. * phase(60, i).sin() + phase(7000, i).sin() + 0.001 * phase(6940, i).cos();
                [x as f32; 2]
            })
            .collect::<Vec<_>>();
        let result = distortion(&signal, &PROBES[4])?;
        assert!((result.imd.unwrap() + 60.).abs() < 0.001);
        assert!(result.harmonics.is_none());
        Ok(())
    }

    #[test]
    fn probes_are_coherent_and_stress_exposes_intersample_peaks() -> Result<()> {
        let dry = signal();
        assert_eq!(WINDOW % (FFT / 4), 0);
        for (index, probe) in PROBES.iter().enumerate() {
            for (n, &level) in LEVELS.iter().enumerate() {
                let start = (index * LEVELS.len() + n) * STEP + RATE;
                let window = &dry[start..start + WINDOW];
                let peak = window
                    .as_flattened()
                    .iter()
                    .map(|x| f64::from(x.abs()))
                    .fold(0., f64::max);
                assert!((db(peak) - level).abs() < 1e-5);
                if n == 0 {
                    assert!(distortion(window, probe)?.residual < -140.);
                }
            }
        }
        let stress = &dry[dry.len() - RATE..];
        assert!(stress.as_flattened().iter().all(|x| x.abs() <= 1.));
        assert!(true_peak(stress)? > 1.);
        Ok(())
    }

    #[test]
    fn cuda_bypass_is_aligned_and_does_not_add_harmonics() -> Result<()> {
        let bypass: NapParams = serde_json::from_str(include_str!("../../../presets/bypass.json"))?;
        let dry = (0..WINDOW + 17)
            .map(|i| [phase(1000, i).sin() as f32; 2])
            .collect::<Vec<_>>();
        let wet = render(&dry, &bypass)?;
        assert_eq!(wet.len(), dry.len());
        assert!(
            wet.as_flattened()
                .iter()
                .zip(dry.as_flattened())
                .all(|(a, b)| (a - b).abs() < 1e-5)
        );
        assert!(distortion(&wet[..WINDOW], &PROBES[1])?.residual < -110.);
        Ok(())
    }
}
