//! Atomic transfers of complete graphs between a control and an audio worker.
use crate::{Engine, NapParams};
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
        let (install, incoming) = RingBuffer::new(1);
        let (retire, retired) = RingBuffer::new(1);
        let controller = PresetSender {
            install,
            retired,
            spare: Some(Box::new(spare)),
        };
        let scratch = vec![[0.; 2]; active.hop];
        Ok((
            Self {
                active,
                incoming,
                retire,
                next: None,
                scratch,
                progress: 0,
            },
            controller,
        ))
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
