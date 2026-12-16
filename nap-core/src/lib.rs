//! Synchronous worker interface. PipeWire's RT thread must use the ring adapter.
mod backend;
mod design;
mod live;
mod pipeline;
mod preset;
mod room;

pub use backend::{check_gpu, configure_backend, using_zluda};
pub use live::{LiveEngine, PresetSender};
pub use preset::{CompressorBand, EqBand, NapParams, PresetInfo};

use anyhow::{Context, Result, ensure};
use cudarc::driver::{CudaContext, CudaEvent, CudaGraph, CudaStream, PinnedHostSlice, sys};
use pipeline::Pipeline;
use std::sync::Arc;

/// CUDA event intervals in milliseconds. Transfers exclude Rust staging copies.
#[derive(Default, Clone, Copy, Debug)]
pub struct HopTiming {
    /// Pinned input to device, without the host staging copy.
    pub h2d_ms: f32,
    /// The complete graph, including FFTs and synthesis.
    pub gpu_ms: f32,
    /// Device to pinned output, without the final host copy.
    pub d2h_ms: f32,
}

// SAFETY: CUDA permits moving exclusive ownership of a graph. No graph APIs
// are exposed, all launch/teardown access is serialized through &mut Engine,
// and the underlying CUDA context is rebound on the receiving thread.
struct Replay(CudaGraph);
// SAFETY: Replay is private, never shared or cloned, and not Sync.
unsafe impl Send for Replay {}

/// One independent graph, stream, and fixed-size pinned I/O pair. Move an
/// engine only between hops. Replacing the whole engine keeps its graph's
/// device pointers valid until all pending work has stopped.
pub struct Engine {
    // Destruction order matters: the graph refers to the pipeline's allocations.
    replay: Replay,
    live_replay: Replay,
    pipe: Pipeline,
    stream: Arc<CudaStream>,
    input: PinnedHostSlice<f32>,
    output: PinnedHostSlice<f32>,
    events: [CudaEvent; 4],
    hop: usize,
    rate: u32,
    can_idle: bool,
}

fn pinned(ctx: &Arc<CudaContext>, length: usize) -> Result<PinnedHostSlice<f32>> {
    // SAFETY: length is at most 4096 f32 values. No host or GPU reader sees
    // the storage until every byte has been initialized below.
    let mut slice = unsafe { ctx.alloc_pinned_with_flags::<f32>(length, 0)? };
    // SAFETY: the fresh, uniquely owned allocation spans length f32s and
    // all-zero bits represent valid f32. There is no in-flight transfer.
    unsafe { slice.as_mut_ptr()?.write_bytes(0, length) };
    Ok(slice)
}

impl Engine {
    /// Allocate, compile and upload all kernels and warm the graph with silence.
    /// Call on a control thread, never from a PipeWire process callback.
    pub fn new(params: &NapParams, fft_size: usize, sample_rate: u32) -> Result<Self> {
        params.validate()?;
        ensure!(
            (256..=8192).contains(&fft_size) && fft_size.is_power_of_two(),
            "FFT size must be a power of two from 256 to 8192"
        );
        ensure!(
            (32000..=192000).contains(&sample_rate),
            "Sample rate must be 32000..192000 Hz"
        );
        let hop = fft_size / 4;
        backend::require_backend()?;
        let ctx = CudaContext::new(0).context("Opening CUDA device 0")?;
        let name = ctx.name().context("Querying the GPU name")?;
        ensure!(
            name.ends_with(" [ZLUDA]") == using_zluda(),
            "GPU {name:?} does not match the requested backend. Check NAP_ZLUDA_DIR and LD_LIBRARY_PATH"
        );
        // SAFETY: this private context wrapper and all its buffers use a
        // single stream; there are no cross-stream dependencies to record.
        unsafe { ctx.disable_event_tracking() };
        let (_, high) = cudarc::driver::result::stream::get_priority_range()?;
        let stream = ctx.new_stream_with_priority(high)?;
        let mut pipe = Pipeline::new(&stream, params, fft_size, sample_rate)?;
        let input = pinned(&ctx, 2 * hop)?;
        let mut output = pinned(&ctx, 2 * hop)?;
        let event = || ctx.new_event(Some(sys::CUevent_flags::CU_EVENT_DEFAULT));
        let events = [event()?, event()?, event()?, event()?];
        if using_zluda() {
            // Prime hipFFT outside capture so first-use setup can allocate.
            pipe.record(&stream)
                .context("Warming up ZLUDA and hipFFT")?;
            // Even silence advances the sub-octave oscillator. Discard this
            // preparation hop so both backends start at the same phase.
            pipe.reset_history(&stream)?;
        }
        stream.synchronize()?;
        let replay = Replay::capture(&stream, || pipe.record(&stream))?;
        // Pinned addresses stay fixed for the life of this second graph.
        // Capturing both copies avoids a host scheduling gap on either side
        // of the FFTs when the live worker submits a hop.
        let live_replay = Replay::capture(&stream, || {
            stream.memcpy_htod(&input, &mut pipe.input)?;
            pipe.record(&stream)?;
            stream.memcpy_dtoh(&pipe.output, &mut output)?;
            Ok(())
        })?;
        let mut engine = Self {
            replay,
            live_replay,
            pipe,
            stream,
            input,
            output,
            events,
            hop,
            rate: sample_rate,
            can_idle: params.can_idle(),
        };
        engine.run(true)?;
        engine.run(false)?;
        Ok(engine)
    }

    /// Constant processing delay, excluding transport queues and any delay
    /// embedded in a user impulse. Bypass keeps identical scheduling.
    pub fn latency_frames(&self) -> usize {
        Self::latency_for_hop(self.hop)
    }

    /// Transport delay can be calculated without initializing a GPU driver.
    pub const fn latency_for_hop(hop: usize) -> usize {
        3 * hop + 64
    }

    /// Frames required per call, at 75 percent overlap.
    pub fn hop_frames(&self) -> usize {
        self.hop
    }

    /// Process exactly one stereo hop. This waits for the GPU but allocates
    /// no Rust heap storage on success. Discard the engine after a CUDA error.
    pub fn process_hop(
        &mut self,
        input: &[[f32; 2]],
        output: &mut [[f32; 2]],
    ) -> Result<HopTiming> {
        self.process(input, output, true)
    }

    fn process(
        &mut self,
        input: &[[f32; 2]],
        output: &mut [[f32; 2]],
        measure: bool,
    ) -> Result<HopTiming> {
        ensure!(
            input.len() == self.hop && output.len() == self.hop,
            "Expected {} stereo frames",
            self.hop
        );
        ensure!(
            input
                .as_flattened()
                .iter()
                .all(|x| x.is_finite() && x.abs() <= 64.),
            "Non-finite or out-of-range input"
        );
        self.input
            .as_mut_slice()?
            .copy_from_slice(input.as_flattened());
        let timing = self.run(measure)?;
        output
            .as_flattened_mut()
            .copy_from_slice(self.output.as_slice()?);
        Ok(timing)
    }

    fn run(&mut self, measure: bool) -> Result<HopTiming> {
        let stream = &self.stream;
        // Live playback only needs a completion fence. Leave the timing
        // events and driver queries for the offline harness.
        if !measure {
            self.live_replay.0.launch()?;
            stream.synchronize()?;
            return Ok(HopTiming::default());
        }
        let [start, uploaded, processed, done] = &self.events;
        start.record(stream)?;
        stream.memcpy_htod(&self.input, &mut self.pipe.input)?;
        uploaded.record(stream)?;
        self.replay.0.launch()?;
        processed.record(stream)?;
        stream.memcpy_dtoh(&self.pipe.output, &mut self.output)?;
        done.record(stream)?;
        done.synchronize()?;
        Ok(HopTiming {
            h2d_ms: start.elapsed_ms(uploaded)?,
            gpu_ms: uploaded.elapsed_ms(processed)?,
            d2h_ms: processed.elapsed_ms(done)?,
        })
    }
}

impl Replay {
    fn capture(stream: &Arc<CudaStream>, record: impl FnOnce() -> Result<()>) -> Result<Self> {
        stream.begin_capture(sys::CUstreamCaptureMode::CU_STREAM_CAPTURE_MODE_THREAD_LOCAL)?;
        let capture = record();
        // End capture even if a launch was rejected.
        let graph = stream.end_capture(sys::CUgraphInstantiate_flags(0));
        capture.context("Recording the GPU pipeline")?;
        let replay = Replay(graph?.context("Empty CUDA graph")?);
        // ZLUDA v7-preview.25 implements instantiate and launch, but lacks
        // cuGraphUpload. Engine startup already runs both graphs on silence.
        if !using_zluda() {
            replay.0.upload()?;
        }
        Ok(replay)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Also binds the context if a control thread is retiring the graph.
        let _ = self.stream.synchronize();
    }
}
