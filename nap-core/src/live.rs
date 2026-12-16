//! Atomic transfers of complete graphs between a control and an audio worker.
use crate::{Engine, NapParams, using_zluda};
use anyhow::{Result, ensure};
use rtrb::{Consumer, Producer, RingBuffer};

/// The control half alone allocates, loads files and retires old engines.
pub struct PresetSender {
    install: Producer<Box<Engine>>,
    retired: Consumer<Box<Engine>>,
    spare: Option<Box<Engine>>,
}

/// The worker owns the active graphs. No reference to a graph may outlive
/// its transfer back to the control thread.
pub struct LiveEngine {
    active: Box<Engine>,
    incoming: Consumer<Box<Engine>>,
    retire: Producer<Box<Engine>>,
    next: Option<Box<Engine>>,
    scratch: Vec<[f32; 2]>,
    progress: usize,
    quiet_frames: Option<usize>,
}

impl NapParams {
    // Limit skipping to static processing with short, built-in tails. A
    // generated sub oscillator must keep its phase, and a user impulse or
    // slow adaptive envelope can still have history after a long pause.
    pub(crate) fn can_idle(&self) -> bool {
        self.bypass
            || (self.static_contour
                && self.ir.is_none()
                && self.sub_bass == 0.
                && self.leveler == 0.
                && self.transient == 0.
                && self.music_eq == 0.
                && self.bass_headroom == 0.
                && self.compressor_bands.is_empty()
                && self.compressor_ratio == 1.
                && self.limiter_release_ms <= 100.)
    }
}

impl PresetSender {
    /// Recover an inactive stream if its previous fade has completed.
    pub fn collect(&mut self) {
        if let Ok(old) = self.retired.pop() {
            self.spare = Some(old);
        }
    }

    /// The worker returns the previous graph only after the new one has
    /// taken over, including when switching on the idle tick.
    pub fn switching(&self) -> bool {
        self.spare.is_none() && self.retired.is_empty()
    }

    /// Publish only fully loaded parameters. At most one fade is pending.
    pub fn enqueue(&mut self, p: &NapParams) -> Result<()> {
        self.collect();
        p.validate()?;
        let Some(spare) = self.spare.as_mut() else {
            anyhow::bail!("Previous preset is still fading in");
        };
        if !spare.pipe.load(&spare.stream, p, spare.rate)? {
            **spare = Engine::new(p, spare.hop * 4, spare.rate)?;
        } else {
            spare.can_idle = p.can_idle();
        }
        if let Some(engine) = self.spare.take() {
            ensure!(self.install.push(engine).is_ok(), "Preset queue full");
        }
        Ok(())
    }
}

impl LiveEngine {
    /// Allocate a second stream before connecting any real-time ports.
    pub fn pair(active: Box<Engine>) -> Result<(Self, PresetSender)> {
        let spare = Engine::new(&NapParams::default(), active.hop * 4, active.rate)?;
        Ok(Self::with_spare(active, Some(Box::new(spare))))
    }

    /// A fixed-preset render process never needs a second CUDA graph.
    pub fn single(active: Box<Engine>) -> Self {
        Self::with_spare(active, None).0
    }

    fn with_spare(active: Box<Engine>, spare: Option<Box<Engine>>) -> (Self, PresetSender) {
        let (install, incoming) = RingBuffer::new(1);
        let (retire, retired) = RingBuffer::new(1);
        let controller = PresetSender {
            install,
            retired,
            spare,
        };
        let scratch = vec![[0.; 2]; active.hop];
        (
            Self {
                active,
                incoming,
                retire,
                next: None,
                scratch,
                progress: 0,
                quiet_frames: None,
            },
            controller,
        )
    }

    /// Keep the native CUDA context and both graphs resident. Sleep the
    /// submitting thread at completion fences and skip settled digital silence.
    /// Opt in once at startup, before handing the engine to the worker.
    pub fn enable_nvidia_guard(&mut self) -> Result<()> {
        ensure!(!using_zluda(), "NVIDIA guard requires native CUDA");
        self.active.stream.context().set_blocking_synchronize()?;
        self.enable_silence_skip();
        Ok(())
    }

    /// Skip only settled digital silence on eligible presets. Available
    /// independently of driver-specific scheduling flags on the AMD worker.
    pub fn enable_silence_skip(&mut self) {
        self.quiet_frames = Some(0);
    }

    /// Whether the last full hop was supplied without a CUDA submission.
    pub fn skipping_silence(&self) -> bool {
        // Render at least five complete seconds of tails before skipping
        // the first full silent hop. This also handles fractional hop counts.
        self.quiet_frames
            .is_some_and(|n| n >= 5 * self.active.rate as usize + self.active.hop)
    }

    fn accept(&mut self) {
        if self.next.is_none() {
            self.next = self.incoming.pop().ok();
            self.progress = 0;
        }
    }

    fn commit(&mut self) -> Result<()> {
        if let Some(candidate) = self.next.take() {
            let old = std::mem::replace(&mut self.active, candidate);
            if let Some(frames) = &mut self.quiet_frames {
                *frames = 0;
            }
            ensure!(self.retire.push(old).is_ok(), "Retirement queue full");
        }
        Ok(())
    }

    /// An inactive transport has no audible transition to crossfade.
    pub fn idle(&mut self) -> Result<()> {
        self.accept();
        self.commit()
    }

    /// Wait for an aligned output from the new graph, then fade over 10 ms.
    pub fn process_hop(&mut self, src: &[[f32; 2]], out: &mut [[f32; 2]]) -> Result<()> {
        self.accept();
        if let Some(frames) = &mut self.quiet_frames {
            if self.next.is_none()
                && self.active.can_idle
                && src.len() == self.active.hop
                && out.len() == self.active.hop
                && src.as_flattened().iter().all(|&s| s == 0.)
            {
                *frames = frames.saturating_add(src.len());
                if self.skipping_silence() {
                    out.fill([0.; 2]);
                    return Ok(());
                }
            } else {
                *frames = 0;
            }
        }
        self.active.process(src, out, false)?;
        let Some(next) = &mut self.next else {
            return Ok(());
        };
        next.process(src, &mut self.scratch, false)?;
        let delay = self.active.latency_frames();
        let fade = self.active.rate as usize / 100;
        for (current, new) in out.iter_mut().zip(&self.scratch) {
            let wet = (self.progress.saturating_sub(delay) as f32 / fade as f32).min(1.);
            for (v, s) in current.iter_mut().zip(new) {
                *v += wet * (*s - *v);
            }
            self.progress += 1;
        }
        if self.progress >= delay + fade {
            self.commit()?;
        }
        Ok(())
    }
}
