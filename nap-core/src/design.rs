//! Tables are immutable during replay. Only gain magnitudes enter the STFT.
use crate::{EqBand, NapParams};
use rustfft::num_complex::Complex64;
use std::f64::consts::TAU;

fn magnitude(band: &EqBand, hz: f64, rate: f64) -> f64 {
    let w = TAU * (f64::from(band.hz) / rate).min(0.4999);
    let (sin, c) = w.sin_cos();
    let a = 10f64.powf(f64::from(band.gain_db) / 40.);
    let alpha = sin / (2. * f64::from(band.q));
    let (p, m, b) = (a + 1., a - 1., 2. * a.sqrt() * alpha);
    let den = [1. + alpha, -2. * c, 1. - alpha];
    let (num, den) = match band.kind.as_str() {
        "high_pass" => ([(1. + c) * 0.5, -(1. + c), (1. + c) * 0.5], den),
        "low_pass" => ([(1. - c) * 0.5, 1. - c, (1. - c) * 0.5], den),
        "notch" => ([1., -2. * c, 1.], den),
        "low_shelf" => (
            [
                a * (p - m * c + b),
                2. * a * (m - p * c),
                a * (p - m * c - b),
            ],
            [p + m * c + b, -2. * (m + p * c), p + m * c - b],
        ),
        "high_shelf" => (
            [
                a * (p + m * c + b),
                -2. * a * (m + p * c),
                a * (p + m * c - b),
            ],
            [p - m * c + b, 2. * (m - p * c), p - m * c - b],
        ),
        _ => (
            [1. + alpha * a, -2. * c, 1. - alpha * a],
            [1. + alpha / a, -2. * c, 1. - alpha / a],
        ),
    };
    let z = Complex64::from_polar(1., -TAU * hz / rate);
    let eval = |v: [f64; 3]| (v[0] + z * (v[1] + z * v[2])).norm();
    eval(num) / eval(den).max(1e-14)
}

fn gains(p: &NapParams, hz: f64, rate: f64) -> [f32; 4] {
    let mut db = [0f64; 4];
    for band in &p.eq {
        let value = 20. * magnitude(band, hz, rate).max(1e-6).log10();
        match band.channel.as_str() {
            "left" => db[0] += value,
            "right" => db[1] += value,
            "mid" => db[2] += value,
            "side" => db[3] += value,
            _ => {
                db[0] += value;
                db[1] += value;
            }
        }
    }
    db.map(|g| 10f64.powf(g.clamp(-100., 24.) / 20.) as f32)
}

/// Log-spaced static L/R EQ preview (20 Hz..20 kHz at 48 kHz).
/// Excludes the mid/side, adaptive, dynamics and spatial processing.
pub(crate) fn preview(p: &NapParams) -> Vec<f32> {
    (0..=180)
        .map(|i| {
            if p.bypass {
                return 0.;
            }
            let [l, r, _, _] = gains(p, 20. * 1000f64.powf(i as f64 / 180.), 48000.);
            10. * (l * r).log10()
        })
        .collect()
}

pub(crate) const BANDS: usize = 40;

// Frequency and raw relative target from the phone's ieq_balanced configuration.
// Only use the shape. Map its full range to our own 12 dB reference span
// before comparing it to the measured signal. These numbers are not gains.
fn music_target(hz: f32) -> f32 {
    const POINTS: [(f32, f32); 20] = [
        (47., 157.),
        (141., 167.),
        (234., 218.),
        (328., 218.),
        (469., 203.),
        (656., 188.),
        (844., 192.),
        (1031., 192.),
        (1313., 205.),
        (1688., 213.),
        (2250., 218.),
        (3000., 209.),
        (3750., 193.),
        (4688., 159.),
        (5813., 134.),
        (7125., 97.),
        (9000., 71.),
        (11250., 22.),
        (13875., -90.),
        (19688., -283.),
    ];
    let i = POINTS.partition_point(|&(f, _)| f < hz).clamp(1, 19);
    let (lo, a) = POINTS[i - 1];
    let (hi, b) = POINTS[i];
    let t = (hz.clamp(lo, hi) / lo).ln() / (hi / lo).ln();
    (a + t * (b - a) - 218.) * (12. / 501.)
}

/// ERB-rate spacing with at least one bin per band even in low-delay mode.
pub(crate) fn tables(p: &NapParams, n: usize, rate: u32) -> (Vec<f32>, Vec<u32>) {
    let bins = n / 2 + 1;
    let fs = f64::from(rate);
    let spacing = fs / n as f64;
    let mut limits = vec![0u32];
    let octaves = (1. + fs / 457.6).ln();
    for i in 1..BANDS {
        let hz = 228.8 * ((i as f64 / BANDS as f64) * octaves).exp_m1();
        let lo = limits[i - 1] as usize + 1;
        let hi = bins - (BANDS - i);
        limits.push(((hz / spacing).round() as usize).clamp(lo, hi) as u32);
    }
    limits.push(bins as u32);
    let mut table = Vec::with_capacity(6 * bins);
    let mut band = 0;
    for k in 0..bins {
        if k >= limits[band + 1] as usize {
            band += 1;
        }
        // With a very short window the DC cell also carries the entire kick.
        // Evaluate its average bass region instead of nulling that cell.
        let hz = if k == 0 && spacing > 55. {
            (spacing * 0.36).min(75.)
        } else {
            k as f64 * spacing
        };
        table.extend(gains(p, hz, fs));
        table.push(band as f32);
        let width = (limits[band + 1] - limits[band]) as f32;
        table.push((k as f32 - limits[band] as f32 + 0.5) / width - 0.5);
    }
    (table, limits)
}

// BS.1770 K-weighting for the dry/wet energy ratio. The shelf uses a
// transposed biquad. The RLB high-pass uses trapezoidal integrators so
// 38 Hz remains well resolved in f32 at high sample rates. Its constant
// normalization cancels between the two meters.
fn k_weighting(fs: f64) -> [f32; 8] {
    let warp = |hz: f64| (std::f64::consts::PI * hz / fs).tan();
    let k = warp(1681.974450955533);
    let damp = k / 0.7071752369554196;
    let high = 10f64.powf(3.999843853973347 / 20.);
    let middle = high.powf(0.4996667741545416);
    let a0 = 1. + damp + k * k;
    let low = warp(38.13547087602444);
    let r = low + 1. / 0.5003270373238773;
    [
        (high + middle * damp + k * k) / a0,
        2. * (k * k - high) / a0,
        (high - middle * damp + k * k) / a0,
        2. * (k * k - 1.) / a0,
        (1. - damp + k * k) / a0,
        low,
        r,
        1. / (1. + low * r),
    ]
    .map(|x| x as f32)
}

/// One attack/release pair and static transfer function per ERB band.
/// Crossover selection happens off the GPU at the center of each band.
pub(crate) fn controls(p: &NapParams, hop: usize, rate: u32, edges: &[u32]) -> Vec<f32> {
    let fs = rate as f32;
    let amplitude = |db: f32| 10f32.powf(db * 0.05);
    let follow = |ms: f32| 1. - (-1000. * hop as f32 / (fs * ms)).exp();
    // Order matches enum control in dsp.cu. Reserve a small margin for
    // interpolation between the four measured phases.
    let mut controls = vec![
        fs,
        f32::from(p.bypass),
        amplitude(p.input_db),
        amplitude(p.output_db),
        p.width,
        p.mono_bass_hz,
        p.transient,
        p.sharpness,
        p.sub_bass,
        p.leveler,
        p.exciter,
        p.presence_db,
        amplitude(p.ceiling_db.min(-1.) - 0.25),
        (-1000. / (fs * p.limiter_release_ms)).exp(),
        follow(45.),
        p.music_eq,
        follow(380.),
        follow(170.),
        p.bass_headroom,
        follow(58.),
        p.spatial_detail,
        p.eq_persistence,
        follow(105.),
        p.dialogue,
        p.clarity,
        p.oadec_scene,
        f32::from(p.static_contour),
        (p.limiter_hold_ms * fs * 0.001).round(),
        f32::from(p.bypass_loudness),
        follow(2500.),
        follow(550.),
    ];
    controls.extend(k_weighting(f64::from(rate)));
    for pair in edges.windows(2) {
        let hz = (pair[0] + pair[1] - 1) as f32 * fs / (8 * hop) as f32;
        let band = p
            .compressor_bands
            .iter()
            .find(|b| (b.start_hz..b.end_hz).contains(&hz));
        let mut row = [0., 0., follow(p.attack_ms), follow(p.release_ms), 0.];
        if let Some(b) = band {
            row = [
                b.threshold_db,
                1. - b.ratio.recip(),
                follow(b.attack_ms),
                follow(b.release_ms),
                b.makeup_db,
            ];
        } else if p.compressor_bands.is_empty() && hz < p.compressor_end_hz {
            row[0] = p.compressor_threshold_db;
            row[1] = 1. - p.compressor_ratio.recip();
        }
        controls.extend(row);
        controls.extend([hz, music_target(hz)]);
    }
    controls
}

/// Three fractional phases plus the unmodified sample give the 4x detector.
pub(crate) fn interpolator() -> Vec<f32> {
    let mut coefficients = Vec::with_capacity(96);
    for phase in 1..=3 {
        let mut taps = [0.; 32];
        for (i, tap) in taps.iter_mut().enumerate() {
            let x = i as f64 - 15. - phase as f64 / 4.;
            let a = x * TAU * 0.5;
            let win = 0.42 + 0.5 * (a / 16.).cos() + 0.08 * (a / 8.).cos();
            *tap = win * a.sin() / a;
        }
        let sum = taps.iter().sum::<f64>();
        coefficients.extend(taps.iter().map(|x| (x / sum) as f32));
    }
    coefficients
}
