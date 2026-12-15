//! Build a direct plus crossed stereo matrix off the audio thread.
mod horizon;
use crate::NapParams;
use anyhow::{Context, Result, ensure};
use cudarc::cufft::sys::float2;
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    ffi::{CString, c_char, c_void},
    path::Path,
};

/// Output-major matrix, LL, RL, LR, RR (source letter first).
type Matrix = [Vec<f32>; 4];

#[link(name = "mysofa")]
// SAFETY: Signatures match the single-listener float API in mysofa.h.
unsafe extern "C" {
    fn mysofa_open(path: *const c_char, rate: f32, len: *mut i32, error: *mut i32) -> *mut c_void;
    fn mysofa_getfilter_float(
        sofa: *mut c_void,
        x: f32,
        y: f32,
        z: f32,
        left: *mut f32,
        right: *mut f32,
        dl: *mut f32,
        dr: *mut f32,
    );
    fn mysofa_close(sofa: *mut c_void);
}

struct Sofa {
    ptr: *mut c_void,
    rate: u32,
    len: usize,
}

impl Drop for Sofa {
    fn drop(&mut self) {
        // SAFETY: A non-null, uniquely owned handle from mysofa_open, closed once.
        unsafe { mysofa_close(self.ptr) }
    }
}

// Inverse rotation expresses fixed speakers in the listener's coordinate frame.
fn direction(q: [f32; 4], sign: f32) -> Result<[f32; 3]> {
    let norm = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    ensure!(norm.is_finite() && norm > 1e-6, "Invalid head quaternion");
    let [w, x, y, z] = q.map(|v| v / norm);
    let a = std::f32::consts::FRAC_PI_4.cos();
    let b = a * sign;
    Ok([
        a * (1. - 2. * (y * y + z * z)) + b * 2. * (x * y + w * z),
        a * 2. * (x * y - w * z) + b * (1. - 2. * (x * x + z * z)),
        a * 2. * (x * z + w * y) + b * 2. * (y * z - w * x),
    ])
}

impl Sofa {
    fn open(path: &Path, rate: u32) -> Result<Self> {
        let name = CString::new(path.as_os_str().as_encoded_bytes())?;
        let (mut len, mut err) = (0, 0);
        // SAFETY: NUL-terminated path and two live, nonaliasing output slots.
        let ptr = unsafe { mysofa_open(name.as_ptr(), rate as f32, &mut len, &mut err) };
        ensure!(!ptr.is_null(), "SOFA load failed (libmysofa status {err})");
        let file = Self {
            ptr,
            rate,
            len: len.max(0) as usize,
        };
        ensure!(
            (1..=u64::from(rate) * 4).contains(&(file.len as u64)),
            "Invalid SOFA filter length"
        );
        Ok(file)
    }

    /// Left and right responses with the SOFA delays applied in fractional samples.
    fn responses(&self, [x, y, z]: [f32; 3]) -> Result<[Vec<f32>; 2]> {
        let mut left = vec![0.; self.len];
        let mut right = left.clone();
        let (mut dl, mut dr) = (0., 0.);
        // SAFETY: The library supplies exactly len samples per channel. Both
        // vectors and both delay slots remain writable for the entire call.
        unsafe {
            mysofa_getfilter_float(
                self.ptr,
                x,
                y,
                z,
                left.as_mut_ptr(),
                right.as_mut_ptr(),
                &mut dl,
                &mut dr,
            )
        };
        let mut ears = [Vec::new(), Vec::new()];
        for (h, (ir, delay)) in ears.iter_mut().zip([(left, dl), (right, dr)]) {
            ensure!((0.0..=1.).contains(&delay), "SOFA delay outside 0..1 s");
            let samples = delay * self.rate as f32;
            let start = samples.floor() as usize;
            let frac = samples.fract();
            h.resize(start + ir.len() + 1, 0.);
            for (k, s) in ir.into_iter().enumerate() {
                h[start + k] += s * (1. - frac);
                h[start + k + 1] += s * frac;
            }
        }
        Ok(ears)
    }
}

fn sofa(path: &Path, rate: u32, orientation: [f32; 4]) -> Result<Matrix> {
    let file = Sofa::open(path, rate)?;
    let [ll, lr] = file.responses(direction(orientation, 1.)?)?;
    let [rl, rr] = file.responses(direction(orientation, -1.)?)?;
    Ok([ll, rl, lr, rr])
}

fn wav(mut reader: hound::WavReader<impl std::io::Read>, rate: u32) -> Result<Matrix> {
    let spec = reader.spec();
    let count = usize::from(spec.channels);
    ensure!(
        matches!(count, 1 | 2 | 4) && spec.sample_rate == rate,
        "IR must be mono, stereo or four-channel at {rate} Hz"
    );
    ensure!(
        (1..=4 * rate).contains(&reader.duration()),
        "IR must be nonempty and at most four seconds"
    );
    let mut channels = Matrix::default();
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, s) in reader.samples::<f32>().enumerate() {
                channels[i % count].push(s?);
            }
        }
        hound::SampleFormat::Int => {
            let scale = 2f32.powi(1 - i32::from(spec.bits_per_sample));
            for (i, s) in reader.samples::<i32>().enumerate() {
                channels[i % count].push(s? as f32 * scale);
            }
        }
    }
    let [a, b, c, d] = channels;
    Ok(match count {
        1 => [a.clone(), vec![], vec![], a],
        2 => [a, vec![], vec![], b],
        // Four-channel input order is LL, LR, RL, RR.
        _ => [a, c, b, d],
    })
}

// Four-channel KEMAR difference response. Bill Gardner and
// Keith Martin, MIT Media Laboratory, 1994. See assets/MIT-KEMAR-data.txt.
fn tactile_spatial(rate: u32) -> Result<Matrix> {
    const DATA: &[u8] = include_bytes!("../assets/tactile-spatial.irs");
    let native = wav(hound::WavReader::new(DATA)?, 48_000)?;
    Ok(native.map(|h| resample(h, rate)))
}

fn resample(src: Vec<f32>, rate: u32) -> Vec<f32> {
    if rate == 48_000 {
        return src;
    }
    // Offline windowed-sinc interpolation. Scale impulse area as the time
    // grid changes and band-limit before downsampling. No work on replay.
    let step = 48_000.0 / f64::from(rate);
    let cutoff = step.recip().min(1.);
    let sinc = |x: f64| {
        let a = std::f64::consts::PI * x;
        if a.abs() < 1e-10 { 1. } else { a.sin() / a }
    };

    let len = (src.len() * rate as usize).div_ceil(48_000);
    (0..len)
        .map(|i| {
            let pos = i as f64 * step;
            let start = (pos as usize).saturating_sub(23);
            let stop = (pos as usize + 25).min(src.len());
            let mut sum = 0.;
            for (k, sample) in src[start..stop].iter().enumerate() {
                let t = pos - (k + start) as f64;
                sum += f64::from(*sample) * sinc(t * cutoff) * sinc(t / 24.);
            }
            (step * cutoff * sum) as f32
        })
        .collect()
}

fn add_tap(h: &mut Vec<f32>, offset: usize, gain: f32) {
    if gain == 0. {
        return;
    }
    if h.len() <= offset {
        h.resize(offset + 1, 0.);
    }
    h[offset] += gain;
}

fn matrix(p: &NapParams, rate: u32) -> Result<Matrix> {
    if p.bypass {
        return Ok([vec![1.], vec![], vec![], vec![1.]]);
    }
    let mut m = if p.tactile_spatial {
        tactile_spatial(rate)?
    } else if let Some(path) = &p.ir {
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("sofa"))
        {
            sofa(path, rate, p.orientation)
        } else {
            hound::WavReader::open(path)
                .map_err(anyhow::Error::from)
                .and_then(|r| wav(r, rate))
        }
        .with_context(|| format!("Loading {}", path.display()))?
    } else {
        Matrix::default()
    };
    let has_ir = p.tactile_spatial || p.ir.is_some();
    if has_ir {
        for h in &mut m {
            for sample in h {
                ensure!(
                    sample.is_finite() && sample.abs() < 1000.,
                    "Invalid impulse sample"
                );
                *sample *= p.ir_mix;
            }
        }
    }
    if p.oadec_scene > 0. {
        let side = resample(horizon::response()?, rate);
        // Feed only the difference to the scene. Antisymmetric returns
        // keep both the centered signal and the mono fold-down intact.
        for (h, sign) in m.iter_mut().zip([1., -1., -1., 1.]) {
            for (i, tap) in side.iter().enumerate() {
                add_tap(h, i, sign * 0.5 * p.oadec_scene * tap);
            }
        }
    }
    let fs = rate as f32;
    for (i, h) in m.iter_mut().enumerate() {
        let direct = i == 0 || i == 3;
        if direct {
            add_tap(h, 0, if p.ir.is_some() { p.ir_dry } else { 1. });
        }
        if !has_ir || p.headphone_angle_deg.is_some() {
            // Equal and opposite taps on the stereo difference preserve center and DC.
            // The optional angle sets the interaural delay using a spherical head.
            let delay = p.headphone_angle_deg.map_or(0.00052, |angle| {
                let theta = angle.to_radians();
                0.0875 * (theta + theta.sin()) / 343.
            });
            let intensity = if has_ir { 0.10 } else { 0.23 };
            let gain = intensity * (p.width - 1.).max(0.) * if direct { 1. } else { -1. };
            let offset = (delay * fs).round() as usize;
            add_tap(h, offset, gain);
            add_tap(h, offset + 3, -gain);
        }
        let delay = if direct { 0.0063 } else { 0.0109 };
        add_tap(
            h,
            (delay * fs).round() as usize,
            p.room * if direct { 0.19 } else { 0.12 },
        );
        add_tap(h, ((delay + 0.0071) * fs).round() as usize, -0.06 * p.room);
        for value in h {
            *value /= p.distance_m.max(1.);
        }
    }
    Ok(m)
}

/// Uniform zero-padded partitions avoid circular wraparound at hop boundaries.
pub(crate) fn partitions(p: &NapParams, rate: u32, hop: usize) -> Result<(Vec<float2>, u32)> {
    let ir = matrix(p, rate)?;
    let count = ir.iter().map(|h| h.len()).max().unwrap_or(0).div_ceil(hop);
    ensure!(count > 0, "Impulse has no taps");
    let fft = FftPlanner::new().plan_fft_forward(2 * hop);
    let mut block = vec![Complex32::default(); 2 * hop];
    let mut bank = Vec::with_capacity(count * 4 * (hop + 1));
    for part in 0..count {
        for h in &ir {
            block.fill(Complex32::default());
            for (dest, &sample) in block.iter_mut().zip(h.iter().skip(part * hop).take(hop)) {
                dest.re = sample;
            }
            fft.process(&mut block);
            bank.extend(block[..=hop].iter().map(|s| float2 { x: s.re, y: s.im }));
        }
    }
    Ok((bank, count as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizon_is_side_only_band_limited_and_fits_the_existing_partitions() -> Result<()> {
        let horizon: NapParams =
            serde_json::from_str(include_str!("../../presets/apex-horizon.json"))?;
        let deep: NapParams =
            serde_json::from_str(include_str!("../../presets/apex-clarity-deep.json"))?;
        for rate in [32_000, 44_100, 48_000, 96_000, 192_000] {
            let base = matrix(&deep, rate)?;
            let scene = matrix(&horizon, rate)?;
            assert_eq!(
                scene.each_ref().map(Vec::len),
                base.each_ref().map(Vec::len)
            );
            let mut spectrum = vec![Complex32::default(); 32768];
            for (i, bin) in spectrum.iter_mut().take(scene[0].len()).enumerate() {
                let [ll, rl, lr, rr] = std::array::from_fn(|j| scene[j][i] - base[j][i]);
                assert!((ll + rl).abs() < 1e-6 && (lr + rr).abs() < 1e-6);
                assert!((ll + lr).abs() < 1e-6 && (rl + rr).abs() < 1e-6);
                bin.re = ll - rl;
            }
            FftPlanner::new()
                .plan_fft_forward(spectrum.len())
                .process(&mut spectrum);
            let peak = |low: usize, high: usize| {
                let bin = |hz| hz * spectrum.len() / rate as usize;
                spectrum[bin(low)..=bin(high)]
                    .iter()
                    .map(|v| v.norm())
                    .fold(0., f32::max)
            };
            assert!(peak(0, 120) < 0.01, "{rate} Hz bass {}", peak(0, 120));
            assert!(peak(500, 8000) > 0.15);
            assert!(peak(0, rate as usize / 2) < 0.245);
        }
        Ok(())
    }

    #[test]
    fn embedded_tactile_preserves_center_across_sample_rates() -> Result<()> {
        let p: NapParams = serde_json::from_str(r#"{"tactile_spatial":true}"#)?;
        for rate in [32_000, 44_100, 48_000, 96_000, 192_000] {
            let [ll, rl, lr, rr] = matrix(&p, rate)?;
            assert_eq!(ll.len(), (512 * rate as usize).div_ceil(48_000));
            assert!(rl.iter().any(|s| s.abs() > 1e-4));
            for i in 0..ll.len() {
                let direct = if i == 0 { 1. } else { 0. };
                assert!((ll[i] + rl[i] - direct).abs() < 1e-6);
                assert!((rr[i] + lr[i] - direct).abs() < 1e-6);
            }
        }
        Ok(())
    }
}
