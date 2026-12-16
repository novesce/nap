//! Exercise the entire CUDA path with deterministic low-level signals.
//! All comparisons exclude exactly the latency reported by the streaming API.

use anyhow::{Result, ensure};
use hound::{SampleFormat, WavSpec, WavWriter};
use nap_core::{Engine, NapParams};
use std::f64::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};

const RATE: u32 = 48_000;
const FFT: usize = 2048;
const HOP: usize = FFT / 4;
type Stereo = [f32; 2];

fn render(params: &NapParams, input: &[Stereo]) -> Result<Vec<Stereo>> {
    ensure!(!params.bypass);
    let mut engine = Engine::new(params, FFT, RATE)?;
    let latency = engine.latency_frames();
    let len = (input.len() + latency).next_multiple_of(HOP);
    let mut padded = input.to_vec();
    padded.resize(len, [0.0; 2]);
    let mut output = vec![[0.0; 2]; len];
    let (source, _) = padded.as_chunks::<HOP>();
    let (destination, _) = output.as_chunks_mut::<HOP>();
    for (src, dst) in source.iter().zip(destination) {
        engine.process_hop(src, dst)?;
    }
    ensure!(output.iter().flatten().all(|v| v.is_finite()));
    Ok(output[latency..latency + input.len()].to_vec())
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("gpudap-{label}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_matrix(path: &Path, taps: &[(usize, [f32; 4])]) -> Result<()> {
    let spec = WavSpec {
        sample_rate: RATE,
        channels: 4,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut file = WavWriter::create(path, spec)?;
    let mut position = 0;
    for &(delay, row) in taps {
        while position < delay {
            for _ in 0..4 {
                file.write_sample(0.0_f32)?;
            }
            position += 1;
        }
        for coefficient in row {
            file.write_sample(coefficient)?;
        }
        position += 1;
    }
    file.finalize()?;
    Ok(())
}

#[test]
fn asymmetric_matrix_matches_direct_convolution_across_partition_boundaries() -> Result<()> {
    let temp = TestDir::new("matrix")?;
    let ir = temp.0.join("cross.wav");
    // File order LL, LR, RL, RR. Distinct taps detect swapped cross paths.
    let taps = [
        (0, [0.8, -0.3, 0.1, 0.9]),
        (HOP - 3, [0.2, 0.0, -0.1, -0.2]),
        (HOP + 9, [-0.1, 0.05, 0.2, 0.1]),
        (2 * HOP + 11, [0.0, 0.125, -0.25, 0.0]),
    ];
    write_matrix(&ir, &taps)?;
    let mut params: NapParams = serde_json::from_str(r#"{"mono_bass_hz":0}"#)?;
    params.ir = Some(ir);
    let mut input = vec![[0.0; 2]; 12 * HOP];
    let mut expected = input.clone();
    for (i, frame) in input.iter_mut().take(8 * HOP).enumerate() {
        let l = 0.09 * tone(i, 21);
        let r = 0.06 * tone(i, 43);
        *frame = [l, r];
        for (delay, [ll, lr, rl, rr]) in taps {
            expected[i + delay][0] += ll * l + rl * r;
            expected[i + delay][1] += lr * l + rr * r;
        }
    }
    let actual = render(&params, &input)?;
    let peak_error = actual
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(peak_error < 2e-6, "matrix peak error {peak_error}");
    Ok(())
}

#[test]
fn additive_easy_effects_ir_passes_center_and_preserves_mono_sum() -> Result<()> {
    let temp = TestDir::new("difference")?;
    let irs = temp.0.join("irs");
    let output = temp.0.join("output");
    fs::create_dir(&irs)?;
    fs::create_dir(&output)?;
    let preset = output.join("difference.json");
    write_matrix(&irs.join("cue.irs"), &[(28, [0.25, -0.25, -0.25, 0.25])])?;
    fs::write(
        &preset,
        r#"{"output":{"plugins_order":["convolver#7"],
        "convolver#7":{"kernel-name":"cue","wet":0,"dry":0}}}"#,
    )?;
    let mut params = NapParams::load(&preset.to_string_lossy())?;
    params.mono_bass_hz = 0.0;
    let mut input = vec![[0.0; 2]; 8 * HOP];
    input[100] = [0.25, 0.25];
    input[2 * HOP - 1] = [0.2, 0.0];
    let actual = render(&params, &input)?;
    for (i, ([l, r], [x, y])) in actual.iter().zip(&input).enumerate() {
        let cue = if i == 2 * HOP + 27 { 0.05 } else { 0.0 };
        assert!(
            (l - x - cue).abs() < 2e-6 && (r - y + cue).abs() < 2e-6,
            "unexpected cue at {i}"
        );
    }
    Ok(())
}

fn tone(frame: usize, bin: usize) -> f32 {
    (TAU * (frame * bin) as f64 / FFT as f64).sin() as f32
}

// Coherent projection over complete cycles excludes adjacent test tones.
fn amplitude(frames: &[Stereo], bin: usize, weights: Stereo) -> f64 {
    let mut sine = 0.0;
    let mut cosine = 0.0;
    for (i, [l, r]) in frames.iter().enumerate() {
        let value = f64::from(l * weights[0] + r * weights[1]);
        let (s, c) = (TAU * (i * bin) as f64 / FFT as f64).sin_cos();
        sine += value * s;
        cosine += value * c;
    }
    2.0 * sine.hypot(cosine) / frames.len() as f64
}

#[test]
fn width_leaves_center_anchored_and_folds_only_low_bass_to_mono() -> Result<()> {
    let params = serde_json::from_str(r#"{"width":1.5,"mono_bass_hz":120}"#)?;
    let input: Vec<_> = (0..12 * FFT)
        .map(|i| {
            let center = 0.125 * tone(i, 48);
            [center + 0.12 * tone(i, 3) + 0.06 * tone(i, 100), center]
        })
        .collect();
    let rendered = render(&params, &input)?;
    let steady = &rendered[4 * FFT..10 * FFT];
    let difference = [1.0, -1.0];
    let sum = [0.5, 0.5];
    assert!(amplitude(steady, 3, difference) < 1e-4);
    assert!((amplitude(steady, 3, sum) - 0.06).abs() < 1e-4);
    assert!(amplitude(steady, 48, difference) < 1e-4);
    assert!((amplitude(steady, 48, sum) - 0.125).abs() < 1e-4);
    assert!(amplitude(steady, 100, difference) > 0.072);
    assert!((amplitude(steady, 100, sum) - 0.03).abs() < 1e-4);
    Ok(())
}

#[test]
fn reference_preserves_stereo_bass_pan_and_level_contrast() -> Result<()> {
    let p = serde_json::from_str(include_str!("../../presets/apex-reference.json"))?;
    // Two passages 24 dB apart. Bass is in opposite polarity, the vocal
    // tone is centered and the treble is hard right. Stay below the limiter.
    let quiet = 10_f32.powf(-24. / 20.);
    let input: Vec<_> = (0..24 * FFT)
        .map(|i| {
            let gain = 0.1 * if i < 12 * FFT { quiet } else { 1. };
            let bass = tone(i, 2);
            let center = tone(i, 43);
            [
                gain * (center + bass),
                gain * (center - bass + tone(i, 239)),
            ]
        })
        .collect();
    let output = render(&p, &input)?;
    let soft = &output[4 * FFT..10 * FFT];
    let loud = &output[16 * FFT..22 * FFT];
    for (bin, channel, null, gain_db) in [
        (2, [0.5, -0.5], [0.5, 0.5], -1.35),
        (43, [0.5, 0.5], [0.5, -0.5], -2.51),
        (239, [0., 1.], [1., 0.], -2.9),
    ] {
        let level = amplitude(loud, bin, channel);
        let gain = 20. * (level / 0.1).log10();
        let contrast = 20. * (level / amplitude(soft, bin, channel)).log10();
        assert!((gain - gain_db).abs() < 0.08, "gain {gain} dB at bin {bin}");
        assert!(
            (contrast - 24.).abs() < 0.01,
            "contrast {contrast} dB at bin {bin}"
        );
        assert!(
            amplitude(loud, bin, null) < level * 1e-5,
            "leak at bin {bin}"
        );
    }
    Ok(())
}

#[test]
fn horizon_reduces_hard_pan_spill_and_keeps_center_and_stereo_power() -> Result<()> {
    let horizon: NapParams = serde_json::from_str(include_str!("../../presets/apex-horizon.json"))?;
    // Isolate the scene. Clarity Deep now uses a different dynamics curve.
    let dry = NapParams {
        oadec_scene: 0.,
        ..horizon.clone()
    };
    let input: Vec<_> = (0..24 * FFT)
        .map(|i| {
            let center = 0.015 * (tone(i, 3) + tone(i, 85));
            [center + 0.02 * tone(i, 28), center + 0.02 * tone(i, 42)]
        })
        .collect();
    let a = render(&dry, &input)?;
    let b = render(&horizon, &input)?;
    let steady = 12 * FFT..23 * FFT;
    let (a, b) = (&a[steady.clone()], &b[steady]);
    for bin in [3, 85] {
        let center = |audio| amplitude(audio, bin, [0.5, 0.5]);
        let delta = 20. * (center(b) / center(a)).log10();
        assert!(delta.abs() < 0.1, "center change {delta} dB at bin {bin}");
        assert!(amplitude(b, bin, [0.5, -0.5]) < 0.001 * center(b));
    }
    let (left, right) = ([1., 0.], [0., 1.]);
    for (bin, main, opposite) in [(28, left, right), (42, right, left)] {
        let spill = |audio| amplitude(audio, bin, opposite) / amplitude(audio, bin, main);
        let level = |audio| amplitude(audio, bin, main).hypot(amplitude(audio, bin, opposite));
        let delta = 20. * (level(b) / level(a)).log10();
        assert!(delta.abs() < 1., "pan level change {delta} dB at bin {bin}");
        assert!(
            spill(b) < 0.65 * spill(a),
            "pan spill {} vs {} at bin {bin}",
            spill(b),
            spill(a)
        );
    }
    Ok(())
}

#[test]
fn apex_preserves_quiet_instruments_and_midrange_image_across_levels() -> Result<()> {
    // One centered bass note, a vocal with a quieter quadrature stereo
    // component in the same band, and a hard-panned upper harmonic. Keep
    // both passages below the safety limiter, 30 dB apart.
    let input: Vec<_> = (0..40 * FFT)
        .map(|i| {
            let level = if i < 20 * FFT {
                0.12 * 10_f32.powf(-1.5)
            } else {
                0.12
            };
            let mid = level * (tone(i, 3) + tone(i, 64));
            let side = level * 0.24 * tone(i + 8, 64);
            [mid + side + 0.30 * level * tone(i, 141), mid - side]
        })
        .collect();
    let mid = [0.5, 0.5];
    let side = [0.5, -0.5];
    // Ratios measured in the louder passage with the original presets.
    for (preset, expected_side) in [
        (include_str!("../../presets/apex.json"), 0.2591),
        (include_str!("../../presets/apex-horizon.json"), 0.4448),
    ] {
        let p: NapParams = serde_json::from_str(preset)?;
        let wet = render(&p, &input)?;
        let soft = &wet[12 * FFT..18 * FFT];
        let loud = &wet[32 * FFT..38 * FFT];
        for (bin, channel) in [(3, mid), (64, mid), (64, side), (141, [1., 0.])] {
            let a = amplitude(soft, bin, channel);
            let b = amplitude(loud, bin, channel);
            let contrast = 20. * (b / a).log10();
            assert!(
                (contrast - 30.).abs() < 0.05,
                "{}: {contrast} dB at bin {bin}",
                p.name
            );
        }
        let ratio = amplitude(loud, 64, side) / amplitude(loud, 64, mid);
        assert!(
            (ratio - expected_side).abs() < 0.002,
            "{}: side/mid {ratio}",
            p.name
        );
    }
    Ok(())
}

#[test]
fn bypass_loudness_matches_a_static_trim_without_leveling_the_music() -> Result<()> {
    // Broadband stereo with a fixed interchannel difference. The level falls
    // by 20 dB once the tracker has settled. Both channels should keep that
    // contrast as well as their ratio. Neither passage reaches the limiter.
    let p: NapParams =
        serde_json::from_str(r#"{"bypass_loudness":true,"output_db":-2.5,"mono_bass_hz":0}"#)?;
    let mut rng = 0x8d10_f6abu32;
    let second = RATE as usize;
    let input: Vec<_> = (0..6 * second)
        .map(|i| {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = rng as i32 as f32 / i32::MAX as f32;
            let y = x * if i < 5 * second { 0.25 } else { 0.025 };
            [y, y * 0.45]
        })
        .collect();
    let output = render(&p, &input)?;
    for channel in 0..2 {
        for start in [4 * second, 5 * second] {
            let power = |x: &[Stereo]| {
                x[start..start + second]
                    .iter()
                    .map(|frame| f64::from(frame[channel]).powi(2))
                    .sum::<f64>()
            };
            let delta = 10. * (power(&output) / power(&input)).log10();
            assert!(delta.abs() < 0.12, "gain {delta} dB at frame {start}");
        }
    }
    Ok(())
}

#[test]
fn apex_avoids_repeated_gain_modulation_on_hot_bass_and_harmonics_on_treble() -> Result<()> {
    // Drive the peak guard with bass, then let it recover and check the
    // upper mids. The former exciter added audible second/third harmonics.
    let input: Vec<_> = (0..52 * FFT)
        .map(|i| [0.93 * tone(i, if i < 24 * FFT { 3 } else { 141 }); 2])
        .collect();
    for preset in [
        include_str!("../../presets/apex.json"),
        include_str!("../../presets/apex-horizon.json"),
    ] {
        let p: NapParams = serde_json::from_str(preset)?;
        let wet = render(&p, &input)?;
        let limit = 10_f32.powf(p.ceiling_db / 20.);
        assert!(wet.iter().flatten().all(|v| v.abs() <= limit));
        for (bin, steady) in [
            (3, &wet[12 * FFT..22 * FFT]),
            (141, &wet[40 * FFT..50 * FFT]),
        ] {
            let level = |bin| amplitude(steady, bin, [0.5, 0.5]);
            let distortion = level(2 * bin).hypot(level(3 * bin)) / level(bin);
            assert!(level(bin) > 0.25);
            assert!(
                distortion < 0.001,
                "{}: H2+H3 {distortion} at bin {bin}",
                p.name
            );
        }
    }
    Ok(())
}

#[test]
fn spatial_detail_lifts_quiet_sides_without_moving_center_or_hard_pans() -> Result<()> {
    let params = serde_json::from_str(r#"{"spatial_detail":1,"mono_bass_hz":0}"#)?;
    let input: Vec<_> = (0..12 * FFT)
        .map(|i| {
            let mid = 0.1 * tone(i, 64);
            let side = 0.024 * tone(i + 8, 64);
            [mid + side + 0.08 * tone(i, 128), mid - side]
        })
        .collect();
    let wet = render(&params, &input)?;
    let steady = &wet[5 * FFT..11 * FFT];
    assert!((amplitude(steady, 64, [0.5, 0.5]) - 0.1).abs() < 1e-4);
    let gain = amplitude(steady, 64, [0.5, -0.5]) / 0.024;
    assert!((1.20..1.24).contains(&gain), "side gain {gain}");
    assert!((amplitude(steady, 128, [1., 0.]) - 0.08).abs() < 1e-4);
    assert!(amplitude(steady, 128, [0., 1.]) < 1e-4);
    Ok(())
}

#[test]
fn persistent_eq_waits_for_sustained_content_before_balancing() -> Result<()> {
    let mut params: NapParams = serde_json::from_str(r#"{"music_eq":1,"mono_bass_hz":0}"#)?;
    // The same bright chord is heard first as a short hit and then held.
    let input: Vec<_> = (0..36 * FFT)
        .map(|i| {
            if (FFT..12 * FFT).contains(&i) {
                return [0.; 2];
            }
            let chord: f32 = [21, 32, 44, 68, 84, 116, 152, 220, 284, 360, 490]
                .iter()
                .map(|&bin| 0.025 * tone(i, bin))
                .sum();
            [chord; 2]
        })
        .collect();
    let fast = render(&params, &input)?;
    params.eq_persistence = 1.0;
    let slow = render(&params, &input)?;
    let level = |frames: &[Stereo]| amplitude(frames, 360, [0.5, 0.5]);
    let original = level(&input[..FFT]);
    let fast_change = (level(&fast[..FFT]) - original).abs();
    let slow_change = (level(&slow[..FFT]) - original).abs();
    assert!(
        slow_change < fast_change * 0.5,
        "{slow_change} vs {fast_change}"
    );
    let held = 30 * FFT..35 * FFT;
    let settled = level(&slow[held.clone()]);
    assert!((settled - original).abs() > 0.002);
    assert!((settled - level(&fast[held])).abs() < 0.0005);
    Ok(())
}

#[test]
fn compressor_ranges_leave_inactive_frequencies_alone() -> Result<()> {
    let params = serde_json::from_str(
        r#"{"compressor_bands":[
        {"start_hz":0,"end_hz":400,"threshold_db":-35,"ratio":5,
         "attack_ms":2,"release_ms":100,"makeup_db":0},
        {"start_hz":3000,"end_hz":16000,"threshold_db":-45,"ratio":8,
         "attack_ms":5,"release_ms":80,"makeup_db":0}
    ]}"#,
    )?;
    let input: Vec<_> = (0..12 * FFT)
        .map(|i| [0.1 * (tone(i, 6) + tone(i, 48) + tone(i, 312)); 2])
        .collect();
    let rendered = render(&params, &input)?;
    let steady = &rendered[4 * FFT..10 * FFT];
    let left = [1., 0.];
    assert!(amplitude(steady, 6, left) < 0.065);
    assert!((amplitude(steady, 48, left) - 0.1).abs() < 1e-4);
    assert!(amplitude(steady, 312, left) < 0.03);
    Ok(())
}

#[test]
fn exciter_adds_in_band_harmonics_and_rejects_high_carriers() -> Result<()> {
    let params = serde_json::from_str(r#"{"exciter":0.8}"#)?;
    // The right carrier's third harmonic would fold to bin 716.
    let input: Vec<_> = (0..10 * FFT)
        .map(|i| [0.45 * tone(i, 75), 0.45 * tone(i, 444)])
        .collect();
    let rendered = render(&params, &input)?;
    let steady = &rendered[3 * FFT..9 * FFT];
    assert!(amplitude(steady, 150, [1., 0.]) > 0.003);
    assert!(amplitude(steady, 225, [1., 0.]) > 0.0005);
    assert!(amplitude(steady, 716, [0., 1.]) < 1e-6);
    assert!((amplitude(steady, 444, [0., 1.]) - 0.45).abs() < 1e-5);
    Ok(())
}

#[test]
fn sustained_bass_generates_a_centered_sub_octave() -> Result<()> {
    let params = serde_json::from_str(r#"{"sub_bass":0.75}"#)?;
    // 93.75 Hz input, expected 46.875 Hz subharmonic.
    let input: Vec<_> = (0..16 * FFT).map(|i| [0.16 * tone(i, 4); 2]).collect();
    let rendered = render(&params, &input)?;
    let steady = &rendered[6 * FFT..14 * FFT];
    let sum = [0.5, 0.5];
    let sub = amplitude(steady, 2, sum);
    assert!((0.015..0.15).contains(&sub), "sub amplitude {sub}");
    assert!(amplitude(steady, 2, [1.0, -1.0]) < 1e-5);
    assert!((amplitude(steady, 4, sum) - 0.16).abs() < 0.005);
    Ok(())
}

#[test]
fn leveler_lifts_quiet_detail_and_controls_loud_passages() -> Result<()> {
    let params = serde_json::from_str(r#"{"leveler":0.9,"attack_ms":5,"release_ms":40}"#)?;
    let input: Vec<_> = (0..24 * FFT)
        .map(|i| {
            let gain = if i < 12 * FFT { 0.005 } else { 0.55 };
            [gain * tone(i, 48); 2]
        })
        .collect();
    let wet = render(&params, &input)?;
    let soft = amplitude(&wet[6 * FFT..10 * FFT], 48, [1., 0.]);
    let loud = amplitude(&wet[18 * FFT..22 * FFT], 48, [1., 0.]);
    assert!(soft > 0.0055 && soft < 0.011, "quiet amplitude {soft}");
    assert!(loud < 0.52 && loud > 0.24, "loud amplitude {loud}");
    Ok(())
}

#[test]
fn transient_boost_relaxes_on_a_held_note() -> Result<()> {
    let params = serde_json::from_str(r#"{"transient":1,"sharpness":0.65}"#)?;
    let input: Vec<_> = (0..16 * FFT)
        .map(|i| {
            if i < FFT {
                [0.; 2]
            } else {
                [0.15 * tone(i, 15); 2]
            }
        })
        .collect();
    let wet = render(&params, &input)?;
    let onset = amplitude(&wet[FFT..2 * FFT], 15, [1., 0.]);
    let steady = amplitude(&wet[12 * FFT..15 * FFT], 15, [1., 0.]);
    assert!(onset > 1.1 * steady, "onset {onset}, steady {steady}");
    assert!((steady - 0.15).abs() < 1e-4);
    Ok(())
}

#[test]
fn sofa_impulse_reaches_both_ears_and_tracks_yaw() -> Result<()> {
    let path = Path::new("/usr/share/libmysofa/default.sofa");
    if !path.is_file() {
        return Ok(());
    }
    let mut params: NapParams = serde_json::from_str(r#"{"mono_bass_hz":0}"#)?;
    params.ir = Some(path.to_owned());
    let mut input = vec![[0.0; 2]; 4 * FFT];
    input[HOP] = [0.1, 0.0];
    let front = render(&params, &input)?;
    let q = std::f32::consts::FRAC_1_SQRT_2;
    params.orientation = [q, 0.0, 0.0, q];
    let turned = render(&params, &input)?;
    for ch in [0, 1] {
        let energy = front.iter().map(|v| v[ch] * v[ch]).sum::<f32>();
        let change = front
            .iter()
            .zip(&turned)
            .map(|(a, b)| (a[ch] - b[ch]).powi(2))
            .sum::<f32>();
        assert!(energy > 1e-8 && change > 0.01 * energy, "SOFA channel {ch}");
    }
    Ok(())
}
