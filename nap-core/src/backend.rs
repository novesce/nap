//! Process-local driver selection. No changes to the login environment or
//! system library directories. Only GPU commands should call this at startup.
use anyhow::{Context, Result, ensure};
use cudarc::{cufft::sys as fft, driver::sys as driver};
use libloading::Library;
use std::{
    env,
    ffi::c_void,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use crate::Engine;

static ZLUDA: OnceLock<bool> = OnceLock::new();

/// Whether this process selected the experimental ZLUDA path.
pub fn using_zluda() -> bool {
    ZLUDA.get() == Some(&true)
}

/// Run a known stereo pulse through both captured graphs offline. Tests the
/// compiled PTX, real FFTs, transfers and frame alignment without PipeWire.
pub fn check_gpu(fft_size: usize, sample_rate: u32) -> Result<String> {
    // Ignore any user override of the built-in bypass preset.
    let bypass = serde_json::from_str(include_str!("../../presets/bypass.json"))?;
    let mut engine = Engine::new(&bypass, fft_size, sample_rate)?;
    let hop = engine.hop_frames();
    let delay = engine.latency_frames();
    let mut pulse = vec![[0.; 2]; hop];
    pulse[0][0] = 0.25;
    pulse[hop - 1][1] = -0.125;
    let silence = vec![[0.; 2]; hop];
    let mut output = vec![[0.; 2]; hop];
    for measure in [true, false] {
        for offset in (0..delay + hop).step_by(hop) {
            let input = if offset == 0 { &pulse } else { &silence };
            engine.process(input, &mut output, measure)?;
            for (i, sample) in output.iter().enumerate() {
                let expected = (offset + i)
                    .checked_sub(delay)
                    .and_then(|j| pulse.get(j))
                    .copied()
                    .unwrap_or_default();
                ensure!(
                    sample
                        .iter()
                        .zip(expected)
                        .all(|(a, b)| (a - b).abs() <= 1e-4),
                    "GPU stereo self-test failed at frame {} (expected {expected:?}, received {sample:?})",
                    offset + i
                );
            }
        }
    }
    Ok(engine.stream.context().name()?)
}

/// Call once from the main program before creating threads, opening files or
/// touching CUDA. With NAP_ZLUDA_DIR set this can exec the current executable
/// again with the private ZLUDA folder first in the loader search path.
pub fn configure_backend() -> Result<()> {
    let Some(path) = env::var_os("NAP_ZLUDA_DIR") else {
        return require_backend();
    };
    let directory = checked_directory(Path::new(&path))?;
    let search = env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let paths = env::split_paths(&search).filter(|p| !p.as_os_str().is_empty());
    // glibc reads LD_LIBRARY_PATH at exec time. Mutating it here would not
    // affect cudarc's subsequent dlopen("libcuda.so") or dlopen("libcufft.so").
    if env::split_paths(&search).next().as_deref() != Some(&directory) {
        let search = env::join_paths(std::iter::once(directory).chain(paths))?;
        let error = Command::new(env::current_exe()?)
            .args(env::args_os().skip(1))
            .env("LD_LIBRARY_PATH", search)
            .exec();
        return Err(error).context("Starting NAP with private ZLUDA libraries");
    }

    // SAFETY: the caller opts into loading trusted local shared objects. Check
    // both bindings before running kernels. cudarc caches each handle forever.
    unsafe {
        check_binding(
            &directory,
            "libcuda.so",
            driver::culib,
            &[
                "cuInit",
                "cuDeviceGetName",
                "cuModuleLoadData",
                "cuLaunchKernel",
                "cuStreamBeginCapture_v2",
                "cuStreamEndCapture",
                "cuGraphInstantiateWithFlags",
                "cuGraphLaunch",
                "cuEventElapsedTime_v2",
            ],
        )?;
        check_binding(
            &directory,
            "libcufft.so",
            fft::culib,
            &[
                "cufftPlan1d",
                "cufftSetStream",
                "cufftExecR2C",
                "cufftExecC2R",
                "cufftDestroy",
            ],
        )?;
    }
    ensure!(*ZLUDA.get_or_init(|| true), "CUDA is already initialized");
    Ok(())
}

fn checked_directory(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "NAP_ZLUDA_DIR must be an absolute path");
    let dir = path
        .canonicalize()
        .with_context(|| format!("Opening NAP_ZLUDA_DIR {}", path.display()))?;
    ensure!(
        !dir.to_string_lossy().contains([':', ';', '$']),
        "NAP_ZLUDA_DIR must not contain loader separators or variables"
    );
    for name in ["libcuda.so", "libcufft.so"] {
        let file = dir.join(name);
        ensure!(
            file.is_file() && file.canonicalize()?.starts_with(&dir),
            "Expected private ZLUDA library {} (use a release with zluda_fft)",
            file.display()
        );
    }
    Ok(dir)
}

unsafe fn check_binding(
    directory: &Path,
    file: &str,
    bound: unsafe fn() -> &'static Library,
    symbols: &[&str],
) -> Result<()> {
    // SAFETY: load only the explicitly requested private library. The caller
    // guarantees this directory contains trusted binaries and dependencies.
    let requested = unsafe { Library::new(directory.join(file)) }.with_context(|| {
        format!("Loading ZLUDA {file}. Check ROCm, HIP and hipFFT dependencies")
    })?;
    // SAFETY: the same library was successfully loaded from the first search
    // directory. Reject any binding to another implementation, e.g. NVIDIA.
    let actual = unsafe { bound() };
    for name in symbols {
        // SAFETY: compare addresses while both handles are alive. We never call
        // a function through these opaque pointers or dereference its address.
        let (expected, resolved) = unsafe {
            (
                requested.get::<*const c_void>(name.as_bytes())?,
                actual.get::<*const c_void>(name.as_bytes())?,
            )
        };
        ensure!(
            *expected == *resolved,
            "{name} did not resolve to the requested ZLUDA {file}"
        );
    }
    Ok(())
}

pub(crate) fn require_backend() -> Result<()> {
    if ZLUDA.get().is_none() {
        ensure!(
            env::var_os("NAP_ZLUDA_DIR").is_none(),
            "Call nap_core::configure_backend at program startup to use ZLUDA"
        );
        // SAFETY: use the process's trusted native library search path. Check
        // first to return a useful error instead of cudarc's missing-lib panic.
        unsafe {
            ensure!(
                driver::is_culib_present(),
                "Cannot load the NVIDIA CUDA driver (libcuda.so.1)"
            );
            ensure!(
                fft::is_culib_present(),
                "Cannot load cuFFT. Check the CUDA toolkit library path"
            );
        }
        ZLUDA.get_or_init(|| false);
    }
    Ok(())
}
