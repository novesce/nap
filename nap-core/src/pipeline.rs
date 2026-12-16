//! Allocation and graph capture. Launch builders are used only at construction.
use crate::{NapParams, design, room};
use anyhow::{Context, Result};
use cudarc::{
    cufft::{
        CudaFft,
        sys::{
            cufftType::{CUFFT_C2R, CUFFT_R2C},
            float2,
        },
    },
    driver::{CudaModule, CudaSlice, CudaStream, LaunchConfig, PushKernelArg},
    nvrtc::Ptx,
};
use std::sync::Arc;

pub(crate) struct Pipeline {
    module: Arc<CudaModule>,
    n: u32,
    parts: u32,
    pub(crate) input: CudaSlice<f32>,
    pub(crate) output: CudaSlice<f32>,
    window: CudaSlice<f32>,
    tick: CudaSlice<u32>,
    params: CudaSlice<f32>,
    table: CudaSlice<f32>,
    edges: CudaSlice<u32>,
    bands: CudaSlice<f32>,
    stats: CudaSlice<f32>,
    history: CudaSlice<float2>,
    time: CudaSlice<f32>,
    spec: CudaSlice<float2>,
    shaped: CudaSlice<float2>,
    inverse: CudaSlice<f32>,
    overlap: CudaSlice<f32>,
    stft: CudaFft,
    istft: CudaFft,
    block: CudaSlice<f32>,
    state: CudaSlice<f32>,
    ir: CudaSlice<float2>,
    past: CudaSlice<float2>,
    freq: CudaSlice<float2>,
    wet: CudaSlice<float2>,
    forward: CudaFft,
    backward: CudaFft,
    tail: CudaSlice<float2>,
    delay: CudaSlice<float2>,
    previous: CudaSlice<float2>,
    fir: CudaSlice<f32>,
    peaks: CudaSlice<f32>,
    gain: CudaSlice<f32>,
}

fn grid(count: u32) -> LaunchConfig {
    LaunchConfig {
        grid_dim: (count.div_ceil(128), 1, 1),
        block_dim: (128, 1, 1),
        shared_mem_bytes: 0,
    }
}

impl Pipeline {
    pub(crate) fn new(s: &Arc<CudaStream>, p: &NapParams, n: usize, rate: u32) -> Result<Self> {
        let h = n / 4;
        let bins = n / 2 + 1;
        let win: Vec<f32> = (0..n)
            .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos()) as f32)
            .collect();
        let (table, edges) = design::tables(p, n, rate);
        let (mut ir, parts) = room::partitions(p, rate, h)?;
        // Reserve enough partitions for short BRIRs and both shipped room
        // reflections so live switches can reuse the same cuFFT plans.
        let parts = parts.max(2048_u32.div_ceil(h as u32));
        ir.resize(parts as usize * 4 * (h + 1), float2 { x: 0., y: 0. });
        let code = include_str!(concat!(env!("OUT_DIR"), "/dsp.ptx"));
        let module = s.context().load_module(Ptx::from_src(code))?;
        Ok(Self {
            module,
            n: n as u32,
            parts,
            input: s.alloc_zeros(h * 2)?,
            output: s.alloc_zeros(h * 2)?,
            window: s.clone_htod(&win)?,
            tick: s.alloc_zeros(2)?,
            params: s.clone_htod(&design::controls(p, h, rate, &edges))?,
            table: s.clone_htod(&table)?,
            edges: s.clone_htod(&edges)?,
            bands: s.alloc_zeros(7 * design::BANDS)?,
            stats: s.alloc_zeros(3 * bins)?,
            history: s.alloc_zeros(n)?,
            time: s.alloc_zeros(n * 2)?,
            spec: s.alloc_zeros(bins * 2)?,
            shaped: s.alloc_zeros(bins * 4)?,
            inverse: s.alloc_zeros(n * 4)?,
            overlap: s.alloc_zeros(n * 2)?,
            stft: CudaFft::plan_1d(n as i32, CUFFT_R2C, 2, s.clone())?,
            istft: CudaFft::plan_1d(n as i32, CUFFT_C2R, 4, s.clone())?,
            block: s.alloc_zeros(4 * h)?,
            // Existing 11 DSP controls, four K-weighting filter histories
            // of four samples each, and five loudness tracker values.
            state: s.alloc_zeros(11 + 4 * 4 + 5)?,
            ir: s.clone_htod(&ir)?,
            past: s.alloc_zeros(parts as usize * 2 * (h + 1))?,
            freq: s.alloc_zeros(2 * (h + 1))?,
            wet: s.alloc_zeros(2 * (h + 1))?,
            forward: CudaFft::plan_1d((h * 2) as i32, CUFFT_R2C, 2, s.clone())?,
            backward: CudaFft::plan_1d((h * 2) as i32, CUFFT_C2R, 2, s.clone())?,
            tail: s.alloc_zeros(h)?,
            delay: s.alloc_zeros(h + 96)?,
            previous: s.alloc_zeros(96)?,
            fir: s.clone_htod(&design::interpolator())?,
            peaks: s.alloc_zeros(h + 64)?,
            gain: s.alloc_zeros(h)?,
        })
    }

    /// Reuse an idle graph without disturbing the live CUDA stream.
    pub(crate) fn load(&mut self, s: &Arc<CudaStream>, p: &NapParams, rate: u32) -> Result<bool> {
        let h = self.n as usize / 4;
        let (mut ir, count) = room::partitions(p, rate, h)?;
        if count > self.parts {
            return Ok(false);
        }
        ir.resize(self.ir.len(), float2 { x: 0., y: 0. });
        let (table, edges) = design::tables(p, self.n as usize, rate);
        let controls = design::controls(p, h, rate, &edges);
        s.memcpy_htod(&table, &mut self.table)?;
        s.memcpy_htod(&ir, &mut self.ir)?;
        s.memcpy_htod(&controls, &mut self.params)?;
        self.reset_history(s)?;
        s.synchronize()?;
        Ok(true)
    }

    pub(crate) fn reset_history(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        s.memset_zeros(&mut self.tick)?;
        s.memset_zeros(&mut self.stats)?;
        s.memset_zeros(&mut self.bands)?;
        s.memset_zeros(&mut self.history)?;
        s.memset_zeros(&mut self.overlap)?;
        s.memset_zeros(&mut self.past)?;
        s.memset_zeros(&mut self.state)?;
        s.memset_zeros(&mut self.tail)?;
        s.memset_zeros(&mut self.previous)?;
        Ok(())
    }

    pub(crate) fn record(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        self.spectral(s)?;
        self.synthesis(s)?;
        self.convolution(s)?;
        self.limit(s)
    }

    fn spectral(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        let n = self.n;
        let frame = self.module.load_function("frame")?;
        let measure = self.module.load_function("measure")?;
        let balance = self.module.load_function("music_balance")?;
        let shape = self.module.load_function("shape")?;
        let protect = self.module.load_function("bass_headroom")?;
        // SAFETY: signatures match dsp.cu. The aligned CUDA input contains
        // 2H floats, history N pairs, time 2N floats and the window N floats.
        unsafe {
            s.launch_builder(&frame)
                .arg(&self.input)
                .arg(&mut self.history)
                .arg(&mut self.time)
                .arg(&self.window)
                .arg(&self.tick)
                .arg(&n)
                .launch(grid(n))?;
        }
        self.stft.exec_r2c(&self.time, &mut self.spec)?;
        let warp = LaunchConfig {
            grid_dim: (design::BANDS as u32, 1, 1),
            block_dim: (32, 1, 1),
            shared_mem_bytes: 0,
        };
        // SAFETY: each measure warp owns seven state floats and a seven-float
        // row following the shared controls. One 32-lane warp then updates the
        // correction in all 40 bands before the shape kernel. Edges partition
        // N/2+1 bins. Each shape thread has 6 coefficients and 3 state slots.
        // One 256-thread block previews the shaped bins before modifying
        // them in place. Only its first thread writes state[9].
        // All pointers remain owned by this pipeline until graph teardown.
        unsafe {
            s.launch_builder(&measure)
                .arg(&self.spec)
                .arg(&mut self.bands)
                .arg(&self.edges)
                .arg(&self.params)
                .arg(&n)
                .launch(warp)?;
            s.launch_builder(&balance)
                .arg(&mut self.bands)
                .arg(&self.params)
                .launch(LaunchConfig {
                    grid_dim: (1, 1, 1),
                    ..warp
                })?;
            s.launch_builder(&shape)
                .arg(&self.spec)
                .arg(&mut self.shaped)
                .arg(&mut self.stats)
                .arg(&self.bands)
                .arg(&self.table)
                .arg(&self.params)
                .arg(&n)
                .launch(grid(n / 2 + 1))?;
            s.launch_builder(&protect)
                .arg(&mut self.shaped)
                .arg(&mut self.state)
                .arg(&self.params)
                .arg(&n)
                .launch(LaunchConfig {
                    grid_dim: (1, 1, 1),
                    block_dim: (256, 1, 1),
                    shared_mem_bytes: 0,
                })?;
        }
        Ok(())
    }

    fn synthesis(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        let n = self.n;
        let h = n / 4;
        let synth = self.module.load_function("synthesize")?;
        let tactile = self.module.load_function("tactile")?;
        self.istft.exec_c2r(&mut self.shaped, &mut self.inverse)?;
        // SAFETY: the four N-sample transforms and two N-sample overlap lanes
        // feed two padded 2H blocks. The oscillator alone owns state[0..8].
        unsafe {
            s.launch_builder(&synth)
                .arg(&self.inverse)
                .arg(&mut self.overlap)
                .arg(&mut self.block)
                .arg(&self.window)
                .arg(&self.params)
                .arg(&n)
                .launch(grid(h * 2))?;
            s.launch_builder(&tactile)
                .arg(&mut self.block)
                .arg(&mut self.state)
                .arg(&self.params)
                .arg(&h)
                .launch(single())?;
        }
        Ok(())
    }

    fn convolution(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        let h = self.n / 4;
        let convolution = self.module.load_function("convolve")?;
        let assemble = self.module.load_function("assemble")?;
        self.forward.exec_r2c(&self.block, &mut self.freq)?;
        // SAFETY: P nonempty partitions have four IR paths and two history
        // channels each, with H+1 bins per lane. tick[1] wraps at P.
        unsafe {
            s.launch_builder(&convolution)
                .arg(&self.freq)
                .arg(&mut self.past)
                .arg(&self.ir)
                .arg(&mut self.wet)
                .arg(&self.tick)
                .arg(&self.parts)
                .arg(&h)
                .launch(grid(h + 1))?;
        }
        self.backward.exec_c2r(&mut self.wet, &mut self.block)?;
        let mut guard = self
            .delay
            .try_slice_mut(..96)
            .context("Missing guard storage")?;
        s.memcpy_dtod(&self.previous, &mut guard)?;
        // SAFETY: two 2H time signals produce H stereo samples following
        // the 96-frame prefix. The H stereo overlap tails are disjoint.
        unsafe {
            s.launch_builder(&assemble)
                .arg(&self.block)
                .arg(&mut self.tail)
                .arg(&mut self.delay)
                .arg(&self.params)
                .arg(&h)
                .launch(grid(h))?;
        }
        Ok(())
    }

    fn limit(&mut self, s: &Arc<CudaStream>) -> Result<()> {
        let h = self.n / 4;
        let loudness = self.module.load_function("match_loudness")?;
        let detect = self.module.load_function("detect")?;
        let anticipate = self.module.load_function("anticipate")?;
        let release = self.module.load_function("release_gain")?;
        let finish = self.module.load_function("finish")?;
        // SAFETY: one block meters one of four H-frame history slots and
        // the H new frames at delay[96..], using state[11..32] and the
        // existing 40 band records. The 96 guard frames accommodate all 32 FIR taps for H+64
        // peaks. H targets each read 64 peaks. A single thread updates the
        // release and hold state (8, 10). Finish writes exactly H pairs and saves 96 frames.
        unsafe {
            s.launch_builder(&loudness)
                .arg(&self.history)
                .arg(&self.tick)
                .arg(&mut self.delay)
                .arg(&mut self.state)
                .arg(&self.bands)
                .arg(&self.params)
                .arg(&h)
                .launch(grid(128))?;
            s.launch_builder(&detect)
                .arg(&self.delay)
                .arg(&self.fir)
                .arg(&mut self.peaks)
                .arg(&h)
                .launch(grid(h + 64))?;
            s.launch_builder(&anticipate)
                .arg(&self.peaks)
                .arg(&mut self.gain)
                .arg(&self.params)
                .arg(&h)
                .launch(grid(h))?;
            s.launch_builder(&release)
                .arg(&mut self.gain)
                .arg(&mut self.state)
                .arg(&self.params)
                .arg(&h)
                .launch(single())?;
            s.launch_builder(&finish)
                .arg(&self.delay)
                .arg(&self.gain)
                .arg(&mut self.output)
                .arg(&mut self.previous)
                .arg(&mut self.tick)
                .arg(&self.parts)
                .arg(&h)
                .launch(grid(h.max(96)))?;
        }
        Ok(())
    }
}

fn single() -> LaunchConfig {
    LaunchConfig {
        grid_dim: (1, 1, 1),
        block_dim: (1, 1, 1),
        shared_mem_bytes: 0,
    }
}
