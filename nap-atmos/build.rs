use std::{env, fs, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=src/binaural.cu");
    println!("cargo:rerun-if-env-changed=NVCC");
    println!("cargo:rerun-if-env-changed=PATH");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("binaural.ptx");
    let nvcc = env::var_os("NVCC").unwrap_or_else(|| "nvcc".into());
    // A binary built on a CPU-only machine can still compile via NVRTC
    // on a CUDA machine. Embed PTX when available to avoid that startup cost.
    match Command::new(nvcc)
        .args(["--ptx", "-O3", "-arch=compute_75", "src/binaural.cu", "-o"])
        .arg(&output)
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound && env::var_os("NVCC").is_none() => {
            fs::write(output, "")
        }
        Ok(_) => Err(io::Error::other("CUDA binaural compilation failed")),
        Err(e) => Err(e),
    }
}
