//! Exercise selection and re-exec without depending on GPU hardware or ROCm.
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

#[test]
fn invalid_zluda_requests_fail_before_rendering() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("private libraries");
    fs::create_dir(&dir)?;
    let harness = |path: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nap-harness"));
        cmd.current_dir(tmp.path())
            .env_remove("LD_LIBRARY_PATH")
            .env("NAP_ZLUDA_DIR", path);
        cmd
    };
    let check = |path: &Path, message: &str| -> anyhow::Result<()> {
        let output = harness(path).args(["dry.wav", "-o", "wet.wav"]).output()?;
        let error = String::from_utf8(output.stderr)?;
        assert_eq!(output.status.code(), Some(1), "{error}");
        assert!(error.contains(message), "{error}");
        assert!(!tmp.path().join("wet.wav").exists());
        Ok(())
    };

    // Signal generation is CPU-only, even with an invalid GPU selection.
    assert!(
        harness(&dir)
            .args(["--generate", "-o", "dry.wav"])
            .status()?
            .success()
    );
    check(Path::new("private libraries"), "absolute path")?;
    check(&dir, "libcuda.so")?;
    fs::write(dir.join("libcuda.so"), b"not a shared object")?;
    check(&dir, "libcufft.so")?;
    symlink("../dry.wav", dir.join("libcufft.so"))?;
    check(&dir, "Expected private ZLUDA library")?;
    fs::remove_file(dir.join("libcufft.so"))?;
    fs::write(dir.join("libcufft.so"), [])?;
    // Both files exist, so we reach the private loader after re-exec. Even
    // on a system with CUDA installed, never fall back to the native driver.
    check(&dir, "Loading ZLUDA libcuda.so")?;
    Ok(())
}

/// Optional cross-device regression. A silent extra warm-up hop advances
/// the free-running sub-bass oscillator by nearly half a cycle at 48 kHz.
#[test]
#[ignore = "requires both GPUs and NAP_TEST_ZLUDA_DIR"]
fn deep_bass_phase_matches_on_both_gpus() -> anyhow::Result<()> {
    let zluda = std::env::var("NAP_TEST_ZLUDA_DIR")?;
    let tmp = tempfile::tempdir()?;
    let mut dry = hound::WavWriter::create(
        tmp.path().join("dry.wav"),
        hound::WavSpec {
            channels: 2,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    for i in 0..96000 {
        let phase = std::f64::consts::TAU * i as f64 / 48000.;
        let signal = (0.055 * (73. * phase).sin()) as f32;
        dry.write_sample(signal)?;
        dry.write_sample(signal)?;
    }
    dry.finalize()?;
    let render = |path: &str, amd: bool| -> anyhow::Result<Vec<f32>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nap-harness"));
        command
            .current_dir(tmp.path())
            .env_remove("NAP_ZLUDA_DIR")
            .env("HOME", tmp.path())
            .env_remove("XDG_CONFIG_HOME");
        if amd {
            command.env("NAP_ZLUDA_DIR", &zluda);
        }
        let output = command
            .args(["dry.wav", "--preset", "apex-clarity-deep", "-o", path])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(hound::WavReader::open(tmp.path().join(path))?
            .samples::<f32>()
            .collect::<hound::Result<_>>()?)
    };
    let a = render("cuda.wav", false)?;
    let b = render("zluda.wav", true)?;
    assert_eq!(a.len(), 192000);
    assert_eq!(b.len(), a.len());
    let signal = a.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
    let error = a
        .iter()
        .zip(b)
        .map(|(&x, y)| f64::from(x - y).powi(2))
        .sum::<f64>();
    let difference = 10. * (error / signal).log10();
    assert!(
        signal > 1. && difference < -60.,
        "relative difference {difference:.2} dB"
    );
    Ok(())
}
