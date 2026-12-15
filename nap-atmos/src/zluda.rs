//! Match NAP's private loader policy without pulling in the live DSP,
//! its cuFFT bindings, or a mandatory nvcc build for CPU users.
use crate::{Backend, cuda::PTX};
use anyhow::{Context, Result, ensure};
use libloading::Library;
use std::{env, ffi::c_void, os::unix::process::CommandExt, path::PathBuf, process::Command};

pub(crate) fn requested(mode: Backend) -> bool {
    mode == Backend::Zluda || (mode == Backend::Auto && env::var_os("NAP_ZLUDA_DIR").is_some())
}

pub(crate) fn prepare(mode: Backend) -> Result<Backend> {
    if requested(mode)
        && let Err(error) = configure()
    {
        if mode == Backend::Auto {
            return Ok(Backend::Cpu);
        }
        return Err(error);
    }
    Ok(mode)
}

// Called before opening media files, starting threads or initializing CUDA.
fn configure() -> Result<()> {
    ensure!(!PTX.is_empty(), "Rebuild nap-atmos with nvcc to use ZLUDA");
    let path = match env::var_os("NAP_ZLUDA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").context("Set NAP_ZLUDA_DIR")?)
            .join(".local/opt/zluda"),
    };
    ensure!(path.is_absolute(), "NAP_ZLUDA_DIR must be an absolute path");
    let dir = path
        .canonicalize()
        .context("Set NAP_ZLUDA_DIR to the private ZLUDA folder")?;
    ensure!(
        !dir.to_string_lossy().contains([':', ';', '$']),
        "Invalid ZLUDA folder"
    );
    let driver = dir.join("libcuda.so");
    ensure!(
        driver.is_file() && driver.canonicalize()?.starts_with(&dir),
        "Expected a private ZLUDA libcuda.so"
    );

    // glibc takes the loader search path at exec time. Only this process
    // restarts with the private directory first, leaving the desktop alone.
    let search = env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    if env::split_paths(&search).next().as_deref() != Some(&dir) {
        let others = env::split_paths(&search).filter(|p| !p.as_os_str().is_empty());
        let search = env::join_paths(std::iter::once(dir).chain(others))?;
        let error = Command::new(env::current_exe()?)
            .args(env::args_os().skip(1))
            .env("LD_LIBRARY_PATH", search)
            .exec();
        return Err(error).context("Starting nap-atmos with ZLUDA");
    }

    // SAFETY: the user opted into a trusted local directory. Compare symbol
    // addresses without calling them. Refuse a different driver even on a
    // dual-GPU machine, where the native NVIDIA library is also present.
    unsafe {
        let requested =
            Library::new(driver).context("Load ZLUDA libcuda.so and its HIP dependencies")?;
        let actual = cudarc::driver::sys::culib();
        for symbol in [
            "cuInit",
            "cuDeviceGetName",
            "cuModuleLoadData",
            "cuLaunchKernel",
        ] {
            let expected = requested.get::<*const c_void>(symbol.as_bytes())?;
            let resolved = actual.get::<*const c_void>(symbol.as_bytes())?;
            ensure!(
                *expected == *resolved,
                "{symbol} did not resolve to the requested ZLUDA driver"
            );
        }
    }
    Ok(())
}
