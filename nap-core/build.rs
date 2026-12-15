use std::{env, error::Error, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=src/dsp.cu");
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    println!("cargo:rerun-if-env-changed=NVCC");
    println!("cargo:rustc-link-lib=cufft");
    let dir = PathBuf::from(env::var("OUT_DIR")?);
    let nvcc = env::var_os("NVCC").unwrap_or_else(|| "nvcc".into());
    let status = Command::new(nvcc)
        .args(["--ptx", "-arch=compute_75", "-O3", "src/dsp.cu", "-o"])
        .arg(dir.join("dsp.ptx"))
        .status()?;
    if !status.success() {
        return Err("CUDA kernel compilation failed".into());
    }
    Ok(())
}
