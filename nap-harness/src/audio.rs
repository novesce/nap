use std::f64::consts::TAU;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use hound::{SampleFormat, WavSpec, WavWriter};
use symphonia::core::formats::TrackType;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::default::{get_codecs, get_probe};
use tempfile::NamedTempFile;

pub(crate) type Frame = [f32; 2];

pub(crate) struct Audio {
    pub(crate) rate: u32,
    pub(crate) frames: Vec<Frame>,
}

/// Decode into the engine's stereo layout before starting the benchmark.
pub(crate) fn read(path: &Path) -> Result<Audio> {
    let file = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut format =
        get_probe().probe(&Hint::new(), file, Default::default(), Default::default())?;
    let track = format
        .default_track(TrackType::Audio)
        .context("no audio track")?;
    let id = track.id;
    let expected = track.num_frames;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|c| c.audio())
        .context("missing audio parameters")?;
    let mut decoder = get_codecs().make_audio_decoder(params, &Default::default())?;
    let mut frames = Vec::<Frame>::new();
    let mut rate = None;
    while let Some(packet) = format.next_packet()? {
        if packet.track_id != id {
            continue;
        }
        let audio = decoder.decode(&packet)?;
        let spec = audio.spec();
        ensure!(spec.channels().count() == 2, "expected stereo input");
        ensure!(
            *rate.get_or_insert(spec.rate()) == spec.rate(),
            "sample rate changed mid-stream"
        );
        let offset = frames.len();
        frames.resize(offset + audio.frames(), [0.0; 2]);
        audio.copy_to_slice_interleaved(frames[offset..].as_flattened_mut());
    }
    ensure!(!frames.is_empty(), "empty audio stream");
    if let Some(count) = expected.filter(|n| *n != 0) {
        ensure!(
            frames.len() as u64 == count,
            "decoded {} of {count} frames",
            frames.len()
        );
    }
    ensure!(
        frames.as_flattened().iter().all(|v| v.is_finite()),
        "non-finite audio sample"
    );
    Ok(Audio {
        rate: rate.context("missing sample rate")?,
        frames,
    })
}

/// Commit only a complete, flushed file so a failed render can be retried.
pub(crate) fn save(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<&mut File>) -> Result<()>,
) -> Result<()> {
    let parent = path.parent().context("invalid output path")?;
    let mut output = NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(output.as_file_mut());
        write(&mut writer)?;
        writer.flush()?;
    }
    output.persist(path)?;
    Ok(())
}

/// Preserve headroom and avoid quantization when checking reconstruction.
pub(crate) fn write_wav(path: &Path, rate: u32, frames: &[Frame]) -> Result<()> {
    let spec = WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    ensure!(
        frames.len() <= (u32::MAX as usize - 128) / 8,
        "file exceeds WAV size limit"
    );
    save(path, |file| {
        let mut writer = WavWriter::new(file, spec)?;
        for &sample in frames.as_flattened() {
            writer.write_sample(sample)?;
        }
        writer.finalize()?;
        Ok(())
    })
}

/// Repeatable test content with centered kick and bass, asymmetric tones,
/// decorrelated percussion, a side bass probe and a slow level sweep.
pub(crate) fn signal(length: usize) -> Audio {
    let rate = 48_000;
    let mut frames = Vec::with_capacity(length);
    let mut seed = 0x73f7_1177u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0
    };
    for n in 0..length {
        let t = n as f64 / f64::from(rate);
        let beat = t % 0.5;
        let kick =
            (-15.0 * beat).exp() * (TAU * (53.0 * beat + 1.6 * (1.0 - (-42.0 * beat).exp()))).sin();
        let mid = 0.46 * kick + 0.16 * (TAU * 82.0 * t).sin() + 0.12 * (TAU * 247.0 * t).sin();
        let side = 0.04 * (TAU * 63.0 * t).sin();
        let hat = 0.085 * (-105.0 * (beat % 0.125)).exp();
        let common = mid + 0.05 * (TAU * 1235.0 * t).sin() + 0.65 * hat * noise();
        let edge = (n.min(length - n - 1) as f64 / 240.0).min(1.0);
        let gain = edge * (0.68 + 0.30 * (TAU * t / 10.0).sin());
        let left = common + side + 0.12 * (TAU * 658.0 * t).sin() + hat * noise();
        let right = common - side + 0.09 * (TAU * 987.0 * t).sin() + hat * noise();
        frames.push([(left * gain) as f32, (right * gain) as f32]);
    }
    Audio { rate, frames }
}
