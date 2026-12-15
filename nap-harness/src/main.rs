//! Offline GPU rendering and measurements. File I/O and metrics never run in the timed loop.

mod audio;
mod comparison;
mod metrics;
mod probe;
mod render;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::{ArgGroup, Parser};
use nap_core::NapParams;

#[derive(Parser)]
#[command(
    about = "NAP — Novesce Audio Processor. Render stereo WAV or FLAC audio and compare dry and wet signals."
)]
#[command(group(ArgGroup::new("source").required(true).args(["input", "generate", "generate_probe", "convert_ee"])))]
struct Args {
    /// Stereo WAV or FLAC file, decoded at its original sample rate.
    input: Option<PathBuf>,

    /// Destination for float32 WAV audio or converted JSON.
    #[arg(short, long, value_name = "PATH")]
    output: PathBuf,

    /// Native or EasyEffects preset name or JSON path.
    #[arg(long, default_value = "tactile-spatial-balanced", conflicts_with_all = ["generate","generate_probe","convert_ee"])]
    preset: String,

    /// FFT length in frames. Each hop spans one quarter of this length.
    #[arg(long, default_value_t = 2048, conflicts_with_all = ["generate","generate_probe","convert_ee"])]
    fft_size: usize,

    /// Print a CSV row for each measured hop after the summary, including flush hops.
    #[arg(long, conflicts_with_all = ["generate","generate_probe","convert_ee"])]
    per_hop: bool,

    /// Generate a repeatable 30-second, 48 kHz stereo test signal.
    #[arg(long)]
    generate: bool,

    /// Generate a 24-second music and bass masking test for use with --probe.
    #[arg(long)]
    generate_probe: bool,

    /// Compare against aligned stereo WAV/FLAC of the same material at the same rate.
    #[arg(long, requires = "input", value_name = "PATH")]
    reference: Option<PathBuf>,

    /// Score the music and bass stress sections of a --generate-probe comparison separately.
    #[arg(long, requires = "reference")]
    probe: bool,

    /// Print only the reference comparison as JSON. The WAV render remains at its actual level.
    #[arg(long, requires = "reference", conflicts_with = "per_hop")]
    json: bool,

    /// Convert an EasyEffects output preset to native JSON without opening CUDA.
    #[arg(long, value_name = "PATH")]
    convert_ee: Option<String>,
}

fn convert(source: &str, output: &Path) -> Result<()> {
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(source)?)?;
    ensure!(
        doc.get("output").is_some_and(|v| v.is_object()),
        "expected an EasyEffects output preset"
    );
    let params = NapParams::load(source)?;
    audio::save(output, |writer| {
        serde_json::to_writer_pretty(writer, &params)?;
        Ok(())
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    let source = args
        .input
        .as_deref()
        .or_else(|| args.convert_ee.as_deref().map(Path::new));
    let preset = Path::new(&args.preset);
    for path in [
        source,
        args.reference.as_deref(),
        preset.is_file().then_some(preset),
    ]
    .into_iter()
    .flatten()
    {
        ensure!(
            !args.output.exists() || path.canonicalize()? != args.output.canonicalize()?,
            "input and output must be different files"
        );
    }
    if let Some(path) = args.convert_ee {
        return convert(&path, &args.output).with_context(|| format!("converting {path}"));
    }
    if args.generate_probe {
        let test = probe::generate();
        return audio::write_wav(&args.output, test.rate, &test.frames);
    }
    if args.generate {
        let test = audio::signal(48_000 * 30);
        return audio::write_wav(&args.output, test.rate, &test.frames);
    }

    nap_core::configure_backend()?;
    let path = args.input.context("missing input file")?;
    let dry = audio::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let params = NapParams::load(&args.preset)?;
    let wet = render::process(&dry, &params, args.fft_size)?;
    if !args.json {
        println!("Preset: {}", params.name);
        wet.report(dry.rate, args.fft_size);
        metrics::report(&dry.frames, &wet.frames, dry.rate)?;
    }
    if let Some(path) = args.reference {
        let reference =
            audio::read(&path).with_context(|| format!("reading {}", path.display()))?;
        comparison::report(
            &dry,
            &wet.frames,
            &reference,
            &params.name,
            args.probe,
            args.json,
            args.fft_size,
        )?;
    }
    if args.per_hop {
        wet.print_hops(dry.rate, args.fft_size)?;
    }
    audio::write_wav(&args.output, dry.rate, &wet.frames)
        .with_context(|| format!("writing {}", args.output.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_wav_roundtrip_preserves_length_and_values() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("test.wav");
        let input = audio::signal(1777);
        audio::write_wav(&file, input.rate, &input.frames)?;
        let output = audio::read(&file)?;
        assert_eq!(output.rate, input.rate);
        assert_eq!(output.frames, input.frames);
        Ok(())
    }

    #[test]
    fn easy_effects_conversion_roundtrips_as_native() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("width.json");
        let target = dir.path().join("converted.json");
        std::fs::write(
            &source,
            r#"{"output":{"plugins_order":["stereo_tools#0"],"stereo_tools#0":{"stereo-base":0.25}}}"#,
        )?;
        convert(source.to_str().context("input path")?, &target)?;
        let params = NapParams::load(target.to_str().context("output path")?)?;
        assert_eq!(params.name, "width");
        assert_eq!(params.width, 1.25);
        Ok(())
    }
}
