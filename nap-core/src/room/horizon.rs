//! Prepare a static binaural scene for the existing GPU convolver. All
//! positions here are NAP's choices for stereo, not recovered object metadata.
use anyhow::{Context, Result, ensure};
use oadec_render::{
    Binaural, BinauralOptions, Direction, HrirSet, Layout,
    binaural::{VIRTUAL_LAYOUT, nominal_direction},
    direct::object_gains,
    layout,
};
use rustfft::{FftPlanner, num_complex::Complex32};

const RATE: u32 = 48_000;
const TAPS: usize = 256;
const FRAMES: usize = 512;
// Gardner & Martin, MIT Media Laboratory, 1994. See THIRD_PARTY.md.
// One pair of measured ear responses per non-LFE speaker in layout order.
const DATA: &[u8] = include_bytes!("../../assets/horizon-hrir.f32le");

fn directions(layout: &Layout) -> Result<Vec<Direction>> {
    layout
        .speakers
        .iter()
        .filter(|s| !s.lfe)
        .map(|s| {
            let (azimuth, elevation) =
                nominal_direction(s).context("Missing virtual speaker direction")?;
            Ok(Direction {
                azimuth,
                elevation,
                distance: 1.,
            })
        })
        .collect()
}

// A pair of opposite-polarity impulses, mirrored across the listener.
// oadec uses x to the right, y to the front and z toward the ceiling.
fn pair(layout: &Layout, frame: &mut [f32], [x, y, z]: [f64; 3], level: f32) {
    let left = object_gains(layout, [-x, y, z]);
    let right = object_gains(layout, [x, y, z]);
    for ((sample, l), r) in frame.iter_mut().zip(left).zip(right) {
        *sample = level * (l - r) as f32;
    }
}

// Causal second-order Butterworth sections roll off bass and upper
// treble on the added scene. The direct signal stays at sample zero.
fn band_limit(h: &mut [f32]) {
    for (hz, sign) in [(440., -1.), (8_200., 1.)] {
        let omega = std::f32::consts::TAU * hz / RATE as f32;
        let alpha = omega.sin() * std::f32::consts::FRAC_1_SQRT_2;
        let b = (1. - sign * omega.cos()) * 0.5 / (1. + alpha);
        let a1 = -2. * omega.cos() / (1. + alpha);
        let a2 = (1. - alpha) / (1. + alpha);
        let (mut z1, mut z2) = (0., 0.);
        for x in &mut *h {
            let y = b * *x + z1;
            z1 = 2. * sign * b * *x - a1 * y + z2;
            z2 = b * *x - a2 * y;
            *x = y;
        }
    }
}

/// The additional response to S = (L - R) / 2. Linearity lets us render
/// two static pairs once per preset load, then reuse the four GPU filters.
pub(super) fn response() -> Result<Vec<f32>> {
    let layout = layout(VIRTUAL_LAYOUT).context("Missing oadec virtual layout")?;
    let samples = DATA
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let set = HrirSet::new(RATE, TAPS, directions(layout)?, samples)?;
    let mut fold = Binaural::new(layout, &set, RATE, BinauralOptions { lfe_db: None })?;
    // oadec returns as many frames as it receives. Include silence for
    // both tails, even when a partition is completed by finish().
    let n = layout.channels();
    let mut feeds = vec![0.; n * FRAMES];
    pair(layout, &mut feeds[..n], [0.92, 0.48, 0.38], 1.);
    // A quieter elevated rear reflection 3 ms after the front pair.
    pair(
        layout,
        &mut feeds[144 * n..145 * n],
        [0.82, -0.72, 0.62],
        0.36,
    );
    let mut ears = Vec::new();
    fold.process(&feeds, &mut ears);
    fold.finish(&mut ears);
    ensure!(
        ears.len() == 2 * FRAMES,
        "Incomplete oadec binaural response"
    );
    let mut h: Vec<_> = ears
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[l, r]| (l - r) * 0.5)
        .collect();
    band_limit(&mut h);

    // Normalize by the strongest frequency, not the loudest impulse tap.
    // Limit how much a narrow-band side signal can change at full mix.
    let mut spectrum = vec![Complex32::default(); 8192];
    for (bin, tap) in spectrum.iter_mut().zip(&h) {
        bin.re = *tap;
    }
    FftPlanner::new()
        .plan_fft_forward(spectrum.len())
        .process(&mut spectrum);
    let peak = spectrum.iter().map(|v| v.norm()).fold(0., f32::max);
    ensure!(
        peak.is_finite() && peak > 1e-6 && h.iter().all(|x| x.is_finite()),
        "Invalid oadec response"
    );
    for sample in &mut h {
        *sample *= 0.24 / peak;
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::Sofa;
    use std::path::Path;

    // Reproduce the embedded data from the normal-pinna file distributed
    // with libmysofa. Playback and the signal tests need no external SOFA.
    #[test]
    #[ignore = "requires the reference MIT KEMAR file and libmysofa resampler"]
    fn kemar_directions() -> Result<()> {
        let path = Path::new("/usr/share/libmysofa/MIT_KEMAR_normal_pinna.sofa");
        let file = Sofa::open(path, RATE).with_context(|| format!("Loading {}", path.display()))?;
        let mut bank = Vec::new();
        for d in directions(layout(VIRTUAL_LAYOUT).unwrap())? {
            let (az, el) = (d.azimuth.to_radians(), d.elevation.to_radians());
            let [left, right] = file.responses(
                [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()].map(|v| v as f32),
            )?;
            ensure!(
                left.len() >= TAPS && right.len() >= TAPS,
                "KEMAR response too short"
            );
            for i in 0..TAPS {
                // Keep the early response and taper the last 32 samples.
                let fade = ((TAPS - i) as f32 / 32.).min(1.);
                bank.extend([left[i] * fade, right[i] * fade]);
            }
        }
        if let Some(dest) = std::env::var_os("NAP_EXPORT_HRIR") {
            std::fs::write(
                dest,
                bank.iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            )?;
            return Ok(());
        }
        assert_eq!(DATA.len(), bank.len() * 4);
        for (tap, bytes) in bank.iter().zip(DATA.as_chunks::<4>().0) {
            assert!((tap - f32::from_le_bytes(*bytes)).abs() < 1e-5);
        }
        Ok(())
    }
}
