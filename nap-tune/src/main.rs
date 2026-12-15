//! Search a small set of digital EQ curves using actual NAP renders.
//! A digital probe cannot measure the transducer, fit, room or listener.
mod probe;
mod response;

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use nap_core::{EqBand, NapParams};
use serde::Serialize;

use probe::{Probe, Reading, TONES};
use response::Response;

#[derive(Parser)]
#[command(about = "Compare nine NAP tunings offline on the GPU. Emit the best candidate as JSON.")]
struct Args {
    /// Original preset to tune, excluding Bypass and prior NAP Tune results.
    #[arg(long)]
    preset: String,
    /// Playback device type.
    #[arg(long, value_enum)]
    profile: Profile,
    /// Optional ascending hz,error_db CSV relative to the desired response before NAP.
    /// Positive errors are too loud. Provide at least two points from 20 to 20000 Hz.
    #[arg(long, value_name = "CSV")]
    response: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Profile {
    Headphones,
    Earbuds,
    Laptop,
    Speakers,
}

#[derive(Serialize)]
struct Report {
    params: NapParams,
    tested: usize,
    peak_db: f32,
    bass_db: f32,
    score: f32,
    measured: bool,
}

const PREFIX: &str = "NAP Tune · ";
const BASS: [f32; 3] = [0., -1.5, 1.5];
const PRESENCE: [f32; 3] = [0., -0.8, 0.8];

fn bell(p: &mut NapParams, hz: f32, gain_db: f32, q: f32) {
    if gain_db.abs() >= 0.01 {
        p.eq.push(EqBand {
            channel: "both".into(),
            kind: "bell".into(),
            hz,
            gain_db,
            q,
        });
    }
}

impl Profile {
    fn prepare(self, p: &mut NapParams) {
        p.name = format!("{PREFIX}{self:?} · {}", p.name);
        p.ceiling_db = p.ceiling_db.min(-1.5);
        let laptop = self == Self::Laptop;
        let cutoff = match self {
            Self::Headphones => return,
            Self::Earbuds => {
                p.sub_bass = p.sub_bass.min(0.12);
                p.width = p.width.min(1.12);
                p.ir_mix = p.ir_mix.min(0.75);
                30.
            }
            Self::Speakers | Self::Laptop => {
                // Preserve the mid/side EQ but drop the binaural difference
                // kernel and the extra timing cue on physical loudspeakers.
                p.headphone_angle_deg = None;
                p.tactile_spatial = false;
                p.oadec_scene = 0.;
                p.width = p.width.min(1.);
                p.room = 0.;
                p.spatial_detail = p.spatial_detail.min(0.35);
                p.sub_bass = if laptop { 0. } else { p.sub_bass.min(0.08) };
                for band in &mut p.eq {
                    // An upper-bass notch balancing strong headphone sub-bass
                    // can mask the kick once that sub-bass is rolled off.
                    if band.kind == "bell"
                        && (140.0..=225.0).contains(&band.hz)
                        && band.gain_db < 0.
                    {
                        band.gain_db *= if laptop { 0. } else { 0.45 };
                    }
                    if matches!(band.kind.as_str(), "bell" | "low_shelf")
                        && band.hz <= 125.
                        && band.gain_db > 0.
                    {
                        band.gain_db *= if laptop { 0. } else { 0.72 };
                    }
                }
                if laptop { 105. } else { 36. }
            }
        };
        if let Some(band) =
            p.eq.iter_mut()
                .find(|b| b.kind == "high_pass" && b.channel == "both")
        {
            band.hz = band.hz.max(cutoff);
            band.q = band.q.min(0.71);
        } else {
            p.eq.push(EqBand {
                kind: "high_pass".into(),
                channel: "both".into(),
                hz: cutoff,
                gain_db: 0.,
                q: 0.71,
            });
        }
    }

    fn candidate(self, base: &NapParams, bass: f32, presence: f32) -> NapParams {
        let mut p = base.clone();
        // Use upper bass to emphasize kick on small speakers without
        // routing the same energy into their lowest octave.
        let (hz, gain) = match self {
            Self::Headphones => (68., bass),
            Self::Earbuds => (85., bass),
            Self::Speakers => (120., bass),
            Self::Laptop => (160., 5. + bass),
        };
        bell(&mut p, hz, gain, 0.95);
        bell(&mut p, 2500., presence, 0.9);
        p
    }

    fn target(self, source: &Reading) -> [f32; TONES.len()] {
        // Keep the source's vocal/treble contour and absolute midrange
        // level. Speaker targets are relative to its 500 Hz / 1 kHz mean.
        let mut goal = source.gain_db;
        let mid = source.mid_db();
        match self {
            Self::Headphones => {
                // Retain the original balance when already in the target range.
                goal[0] = goal[0].clamp(mid - 3., mid + 5.);
                goal[1] = goal[1].clamp(mid + 2., mid + 6.);
                goal[2] = goal[2].clamp(mid - 1., mid + 4.);
            }
            Self::Earbuds => {
                goal[0] -= 1.5;
                goal[1] -= 0.5;
            }
            Self::Laptop => {
                goal[..5].copy_from_slice(&[-18., -9., -1., 2., 0.].map(|db| mid + db));
            }
            Self::Speakers => {
                goal[..4].copy_from_slice(&[-3., 2.5, 1.5, 0.].map(|db| mid + db));
            }
        }
        goal
    }

    fn compensate(self, p: &mut NapParams, goal: &mut [f32; TONES.len()], response: &Response) {
        let floor = match self {
            Self::Laptop => 150.,
            Self::Speakers => 60.,
            _ => 0.,
        };
        for (hz, db) in TONES.into_iter().zip(goal) {
            let correction = response.correction(hz, floor);
            *db += correction;
            // Adjacent octave bands overlap, use only part of each target.
            bell(p, hz, 0.65 * correction, 1.8);
        }
    }
}

fn score(goal: &[f32; TONES.len()], actual: &Reading) -> f32 {
    let mse = goal
        .iter()
        .zip(actual.gain_db)
        .map(|(target, observed)| (target - observed).powi(2))
        .sum::<f32>()
        / TONES.len() as f32;
    // Digital target match only. Five points per dB of RMS error.
    (100. - 5. * mse.sqrt()).max(0.)
}

fn tune(mut base: NapParams, profile: Profile, response: Option<Response>) -> Result<Report> {
    ensure!(!base.bypass, "choose an active preset instead of Bypass");
    ensure!(
        !base.name.starts_with(PREFIX),
        "choose the original preset to avoid stacking corrections"
    );
    ensure!(
        base.ir.is_none(),
        "choose a preset without an external impulse file"
    );
    let probe = Probe::new();
    let source = probe.render(&base)?;
    let mut goal = profile.target(&source);
    profile.prepare(&mut base);
    if let Some(curve) = &response {
        profile.compensate(&mut base, &mut goal, curve);
    }
    let mut best: Option<Report> = None;
    for bass in BASS {
        for presence in PRESENCE {
            let params = profile.candidate(&base, bass, presence);
            let actual = probe.render(&params)?;
            // Do not offer a result whose loud probe exceeds the limiter ceiling.
            if actual.peak_db > params.ceiling_db + 0.01 {
                continue;
            }
            let score = score(&goal, &actual);
            if best.as_ref().is_none_or(|current| score > current.score) {
                best = Some(Report {
                    params,
                    tested: BASS.len() * PRESENCE.len(),
                    peak_db: actual.peak_db,
                    bass_db: actual.bass_db(),
                    score,
                    measured: response.is_some(),
                });
            }
        }
    }
    best.context("no candidate met the digital peak limit")
}

fn main() -> Result<()> {
    let args = Args::parse();
    nap_core::configure_backend()?;
    let base = NapParams::load(&args.preset)?;
    let response = args.response.as_deref().map(Response::read).transpose()?;
    let report = tune(base, args.profile, response)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deep() -> Result<NapParams> {
        Ok(serde_json::from_str(include_str!(
            "../../presets/apex-clarity-deep.json"
        ))?)
    }

    #[test]
    fn gpu_laptop_tuning_rolls_off_deep_bass_while_retaining_midrange_level() -> Result<()> {
        let probe = Probe::new();
        let source = deep()?;
        let reference = probe.render(&source)?;
        let report = tune(source, Profile::Laptop, None)?;
        assert_eq!(report.tested, 9);
        assert!(report.peak_db <= -1.49);
        let output = probe.render(&report.params)?;
        assert!((output.mid_db() - reference.mid_db()).abs() < 1.);
        assert!(output.gain_db[0] < reference.gain_db[0] - 12.);
        assert!(output.gain_db[3] > reference.gain_db[3] + 3.);
        assert!(output.gain_db[3] > output.gain_db[1] + 8.);
        Ok(())
    }

    #[test]
    fn all_profiles_keep_controls_valid_and_limit_laptop_bass() -> Result<()> {
        let source: NapParams =
            serde_json::from_str(include_str!("../../presets/apex-horizon.json"))?;
        for &profile in Profile::value_variants() {
            let mut p = source.clone();
            profile.prepare(&mut p);
            for bass in BASS {
                for presence in PRESENCE {
                    let result = profile.candidate(&p, bass, presence);
                    result.validate()?;
                    assert!(result.ceiling_db <= source.ceiling_db);
                }
            }
            if matches!(profile, Profile::Laptop | Profile::Speakers) {
                assert!(!p.tactile_spatial && p.headphone_angle_deg.is_none());
                assert_eq!(p.oadec_scene, 0.);
                assert!(p.width <= 1.);
            } else {
                assert_eq!(p.oadec_scene, 1.);
            }
            if profile == Profile::Laptop {
                assert_eq!(p.sub_bass, 0.);
                assert!(p.eq.iter().any(|b| b.kind == "high_pass" && b.hz >= 100.));
                assert!(!p.eq.iter().any(|b| b.hz < 125. && b.gain_db > 0.));
            }
            if profile == Profile::Headphones {
                assert_eq!(p.eq, source.eq);
                assert_eq!(p.tactile_spatial, source.tactile_spatial);
            }
            assert!(tune(p, profile, None).is_err());
        }
        Ok(())
    }

    #[test]
    fn tuner_rejects_bypass_and_nonportable_presets_before_gpu_render() -> Result<()> {
        let mut p = deep()?;
        p.bypass = true;
        assert!(tune(p.clone(), Profile::Laptop, None).is_err());
        p.bypass = false;
        p.ir = Some("unavailable.wav".into());
        assert!(tune(p, Profile::Speakers, None).is_err());
        Ok(())
    }

    #[test]
    fn score_tracks_absolute_gain_and_bass_is_relative_to_mids() {
        let mut reading = Reading {
            peak_db: -1.5,
            gain_db: [2.; TONES.len()],
        };
        let target = [2.; TONES.len()];
        assert_eq!(reading.bass_db(), 0.);
        assert_eq!(score(&target, &reading), 100.);
        reading.gain_db.fill(1.);
        assert_eq!(score(&target, &reading), 95.);
        reading.gain_db[..4].fill(4.);
        assert_eq!(reading.bass_db(), 3.);
        assert!(score(&target, &reading) < 95.);
    }
}
