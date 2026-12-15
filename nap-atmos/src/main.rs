mod cuda;
mod immersive;
mod zluda;

use std::{env, ffi::OsStr, path::Path, process::ExitCode};

const USAGE: &str = "Usage: nap-atmos [--backend auto|cpu|cuda|zluda] INPUT OUTPUT.wav
Render a local, unencrypted 48 kHz TrueHD Atmos or E-AC-3 JOC track to a
new stereo float WAV for headphones. The output directory must exist.
Auto uses ZLUDA when NAP_ZLUDA_DIR is set, otherwise CUDA, with CPU fallback.
Explicit zluda uses NAP_ZLUDA_DIR or ~/.local/opt/zluda. Requires a PTX build.
The option overrides NAP_ATMOS_BACKEND, which defaults to auto.
Accepts raw tracks (.thd, .truehd, .mlp, .eac3, .ec3) and MP4 or Matroska
containers (requires ffprobe and ffmpeg). Maximum 30 minutes, audio under
512 MiB, container up to 16 GiB. Prints one JSON result on success.";

#[derive(Clone, Copy, PartialEq)]
enum Backend {
    Auto,
    Cpu,
    Cuda,
    Zluda,
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let default = env::var_os("NAP_ATMOS_BACKEND").unwrap_or_else(|| "auto".into());
    let (mode, input, output) = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [input, output] if input != "--backend" => (&default, input, output),
        [flag, backend, input, output] if flag == "--backend" => (backend, input, output),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let backend = match OsStr::to_str(mode) {
        Some("auto") => Backend::Auto,
        Some("cpu") => Backend::Cpu,
        Some("cuda") => Backend::Cuda,
        Some("zluda") => Backend::Zluda,
        _ => {
            eprintln!("nap-atmos: Choose auto, cpu, cuda or zluda for the backend.");
            return ExitCode::from(2);
        }
    };
    let result = zluda::prepare(backend)
        .and_then(|mode| immersive::render(Path::new(input), Path::new(output), mode));
    match result {
        Ok(details) => {
            println!("{details}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("nap-atmos: {error:#}");
            ExitCode::FAILURE
        }
    }
}
