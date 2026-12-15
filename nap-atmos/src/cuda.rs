//! Stream oadec's virtual speakers to the GPU without staging a multichannel file.
use crate::immersive::{MAX_SECONDS, RATE, decode_to, headphones};
use anyhow::{Context, Result, ensure};
use cudarc::{
    driver::{CudaContext, CudaFunction, CudaSlice, CudaStream, LaunchConfig, PushKernelArg},
    nvrtc::{CompileOptions, Ptx, compile_ptx_with_opts},
};
use oadec_engine::{
    output::{Container, PcmForm},
    render::{LFE_DB, RenderTo, lfe_gain, virtual_layout},
};
use std::{
    io::{self, Read},
    os::fd::AsRawFd,
    path::Path,
    sync::Arc,
};

const CHANNELS: usize = 12;
const TAPS: usize = 256;
const HISTORY: usize = TAPS - 1;
const CHUNK: usize = 16384;
pub(crate) const PTX: &str = include_str!(concat!(env!("OUT_DIR"), "/binaural.ptx"));

struct Fold {
    stream: Arc<CudaStream>,
    kernel: CudaFunction,
    filters: CudaSlice<f32>,
    feeds: CudaSlice<f32>,
    ears: CudaSlice<f32>,
    lfe: i32,
    gain: f64,
}

impl Fold {
    fn new(zluda: bool) -> Result<Self> {
        // SAFETY: only load the installed CUDA driver and compiler, using
        // the same dynamic loader as the live engine. CPU mode skips both.
        ensure!(
            unsafe { cudarc::driver::sys::is_culib_present() },
            "CUDA needs the NVIDIA driver"
        );
        let context = CudaContext::new(0).context("Open CUDA device 0")?;
        ensure!(
            context.name()?.contains("ZLUDA") == zluda,
            "GPU driver does not match the requested backend"
        );
        let stream = context.default_stream();
        let ptx = if PTX.is_empty() {
            // SAFETY: see above. NVRTC is only needed for builds without nvcc.
            ensure!(
                unsafe { cudarc::nvrtc::sys::is_culib_present() },
                "This build needs NVRTC for CUDA"
            );
            compile_ptx_with_opts(
                include_str!("binaural.cu"),
                CompileOptions {
                    arch: Some("compute_75"),
                    ..Default::default()
                },
            )?
        } else {
            Ptx::from_src(PTX)
        };
        let kernel = context.load_module(ptx)?.load_function("binaural")?;
        let layout = virtual_layout();
        let hrir = headphones()?.set;
        let lfe = layout
            .speakers
            .iter()
            .position(|s| s.lfe)
            .context("Missing LFE")?;
        ensure!(
            layout.channels() == CHANNELS
                && hrir.directions().len() == CHANNELS - 1
                && hrir.taps() == TAPS,
            "Unexpected KEMAR layout"
        );
        // The bank is already in the virtual layout's non-LFE speaker order.
        let mut coeffs = Vec::with_capacity((CHANNELS - 1) * TAPS * 2);
        for ch in 0..CHANNELS - 1 {
            let [left, right] = hrir.ears(ch);
            for (l, r) in left.into_iter().zip(right) {
                coeffs.extend([l, r]);
            }
        }
        Ok(Self {
            kernel,
            lfe: lfe as i32,
            gain: lfe_gain(LFE_DB)?,
            filters: stream.clone_htod(&coeffs)?,
            feeds: stream.alloc_zeros((HISTORY + CHUNK) * CHANNELS)?,
            ears: stream.alloc_zeros(CHUNK * 2)?,
            stream,
        })
    }

    fn block(&mut self, input: &[f32], stereo: &mut [f32]) -> Result<()> {
        let frames = (stereo.len() / 2) as i32;
        ensure!(
            (1..=CHUNK as i32).contains(&frames)
                && input.len() == (frames as usize + HISTORY) * CHANNELS,
            "Invalid 7.1.4 block"
        );
        self.stream.memcpy_htod(input, &mut self.feeds)?;
        let config = LaunchConfig {
            grid_dim: ((frames as u32).div_ceil(128), 1, 1),
            block_dim: (128, 1, 1),
            shared_mem_bytes: 0,
        };
        // SAFETY: the kernel reads only the 12-channel block and its 255
        // preceding frames. Device allocations are 8-byte aligned for float2
        // and output is bounded by frames. All copies use this same stream.
        unsafe {
            self.stream
                .launch_builder(&self.kernel)
                .arg(&self.feeds)
                .arg(&self.filters)
                .arg(&mut self.ears)
                .arg(&frames)
                .arg(&self.lfe)
                .arg(&self.gain)
                .launch(config)?;
        }
        self.stream
            .memcpy_dtoh(&self.ears.slice(..stereo.len()), stereo)?;
        self.stream.synchronize()?;
        Ok(())
    }

    fn write(
        &mut self,
        mut pcm: impl Read,
        mut wav: hound::WavWriter<impl io::Write + io::Seek>,
    ) -> Result<()> {
        let mut buffer = vec![0u8; CHUNK * CHANNELS * 4];
        let mut feeds = vec![0.; (CHUNK + HISTORY) * CHANNELS];
        let mut ears = vec![0.; CHUNK * 2];
        let mut total = 0;
        loop {
            let mut bytes = 0;
            while bytes < buffer.len() {
                let n = pcm.read(&mut buffer[bytes..])?;
                if n == 0 {
                    break;
                }
                bytes += n;
            }
            if bytes == 0 {
                break;
            }
            ensure!(bytes.is_multiple_of(CHANNELS * 4), "Incomplete 7.1.4 frame");
            let frames = bytes / (CHANNELS * 4);
            total += frames;
            ensure!(
                total <= (MAX_SECONDS * RATE) as usize,
                "Choose a track up to 30 minutes long"
            );
            let end = (HISTORY + frames) * CHANNELS;
            for (dst, word) in feeds[HISTORY * CHANNELS..end]
                .iter_mut()
                .zip(buffer[..bytes].as_chunks::<4>().0)
            {
                *dst = f32::from_le_bytes(*word);
            }
            let stereo = &mut ears[..frames * 2];
            self.block(&feeds[..end], stereo)?;
            for &sample in stereo.iter() {
                ensure!(sample.is_finite(), "Non-finite CUDA audio");
                wav.write_sample(sample)?;
            }
            // Same causal length as oadec. Carry filter history between
            // blocks, and discard only ringing beyond the final input frame.
            feeds.copy_within(frames * CHANNELS..end, 0);
        }
        wav.finalize()?;
        Ok(())
    }
}

fn wav_writer(output: &Path) -> Result<hound::WavWriter<io::BufWriter<std::fs::File>>> {
    Ok(hound::WavWriter::create(
        output,
        hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?)
}

pub(crate) fn render(input: &Path, output: &Path, zluda: bool) -> Result<bool> {
    let mut gpu = Fold::new(zluda)?;
    let wav = wav_writer(output)?;
    // oadec accepts an output path. Linux exposes a pipe's write endpoint
    // as a private file descriptor. Keep it open until the producer exits.
    let (reader, writer) = io::pipe()?;
    // A larger buffer lets decoding overlap a GPU transfer. The kernel
    // default remains valid on systems with a lower per-user limit.
    let _ = rustix::pipe::fcntl_setpipe_size(&writer, 1 << 20);
    let path = format!("/proc/self/fd/{}", writer.as_raw_fd());
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let _writer = writer;
            let speakers = RenderTo::speakers(virtual_layout(), PcmForm::of(Container::Pcm));
            decode_to(input, Path::new(&path), speakers)
        });
        let folded = gpu.write(reader, wav);
        let result = worker
            .join()
            .map_err(|_| anyhow::anyhow!("Object decoder failed"))?;
        folded?;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oadec_render::binaural::{Binaural, BinauralOptions};
    use std::time::Instant;

    #[test]
    #[ignore = "requires a CUDA GPU"]
    fn cuda_matches_oadec_across_chunks_and_final_partial_block() -> Result<()> {
        let mut gpu = Fold::new(false)?;
        let layout = virtual_layout();
        let mut cpu = Binaural::new(layout, &headphones()?.set, RATE, BinauralOptions::default())?;
        // Exercise every speaker and the unfiltered LFE at both sides of a
        // chunk boundary. The last seven frames contain a partial filter tail.
        let frames = CHUNK * 16 + 7;
        let mut feeds = vec![0f32; frames * CHANNELS];
        for (i, x) in feeds.iter_mut().enumerate() {
            let noise = (i as u32).wrapping_mul(0x9e3779b9) as i32;
            *x = 0.05 * noise as f32 / i32::MAX as f32;
        }
        for channel in 0..CHANNELS {
            feeds[(CHUNK + channel - 6) * CHANNELS + channel] = 0.5;
        }
        feeds[(frames - 7) * CHANNELS] = 0.5;
        feeds[(frames - 1) * CHANNELS + gpu.lfe as usize] = -0.5;

        let mut reference = Vec::with_capacity(frames * 2);
        let start = Instant::now();
        cpu.process(&feeds, &mut reference);
        cpu.finish(&mut reference);
        let cpu_time = start.elapsed();
        let raw = feeds
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let out = tempfile::NamedTempFile::new()?;
        let wav = wav_writer(out.path())?;
        let start = Instant::now();
        gpu.write(&raw[..], wav)?;
        let gpu_time = start.elapsed();
        let actual = hound::WavReader::open(out.path())?
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(actual.len(), frames * 2);
        assert_eq!(actual.len(), reference.len());
        let error = actual
            .iter()
            .zip(reference)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f32::max);
        eprintln!(
            "{frames} frames, CPU fold {cpu_time:?}, CUDA fold including transfers and WAV write {gpu_time:?}, maximum absolute error {error}"
        );
        assert!(error < 2.0e-6);
        Ok(())
    }
}
