//! Keep each GPU's driver and CUDA context in a separate worker process.
//! Only the DSP thread uses this private socket. PipeWire never waits on it.
use crate::audio::Format;
use anyhow::{Context, Result, ensure};
use nap_core::LiveEngine;
use std::{
    env,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

type Stereo = [f32; 2];
const HOP_TIMEOUT: Duration = Duration::from_millis(200);

// One native-endian stereo hop per request. Responses prepend a single
// silence flag. Both peers reuse the same allocation in each direction.
fn packet(format: Format) -> Vec<u8> {
    vec![0; 1 + format.hop() * size_of::<Stereo>()]
}

fn encode(samples: &[Stereo], bytes: &mut [u8]) {
    for (value, dst) in samples
        .as_flattened()
        .iter()
        .zip(bytes.as_chunks_mut::<4>().0)
    {
        *dst = value.to_ne_bytes();
    }
}

fn decode(bytes: &[u8], samples: &mut [Stereo]) {
    for (src, value) in bytes
        .as_chunks::<4>()
        .0
        .iter()
        .zip(samples.as_flattened_mut())
    {
        *value = f32::from_ne_bytes(*src);
    }
}

pub(crate) struct Remote {
    child: Option<Child>,
    socket: UnixStream,
    bytes: Vec<u8>,
    idle: bool,
}

impl Remote {
    /// Start and prime on a control thread. The inherited stdin descriptor
    /// survives ZLUDA's loader re-exec, with no filesystem listener or files.
    pub(crate) fn start(
        format: Format,
        preset: &str,
        priority: i32,
        zluda: Option<&Path>,
    ) -> Result<Self> {
        let (socket, peer) = UnixStream::pair()?;
        let mut cmd = Command::new(env::current_exe()?);
        cmd.args(["--render-worker", "--preset", preset])
            .arg("--fft-size")
            .arg(format.fft.to_string())
            .arg("--sample-rate")
            .arg(format.rate.to_string())
            .arg("--worker-priority")
            .arg(priority.to_string())
            .env_remove("NAP_BATTERY_ZLUDA_DIR")
            .env_remove("NAP_ZLUDA_DIR")
            .stdin(Stdio::from(OwnedFd::from(peer)))
            .stdout(Stdio::null());
        if let Some(dir) = zluda {
            cmd.env("NAP_ZLUDA_DIR", dir).env_remove("NAP_NVIDIA_PCI");
        } else {
            ensure!(
                crate::hybrid::native_allowed(),
                "NVIDIA no longer available on AC"
            );
        }
        let child = cmd.spawn().context("starting NAP render worker")?;
        drop(cmd); // Close our copy of the peer so an early exit signals EOF.
        let mut remote = Self {
            child: Some(child),
            socket,
            bytes: packet(format),
            idle: false,
        };
        // A cold ZLUDA installation may need to compile kernels here.
        let startup = Duration::from_secs(if zluda.is_some() { 105 } else { 7 });
        remote.socket.set_read_timeout(Some(startup))?;
        let mut ready = [0; 1];
        remote
            .socket
            .read_exact(&mut ready)
            .context("waiting for NAP render worker")?;
        ensure!(
            ready[0] == u8::from(zluda.is_some()),
            "unexpected render backend"
        );
        remote.socket.set_read_timeout(Some(HOP_TIMEOUT))?;
        remote.socket.set_write_timeout(Some(HOP_TIMEOUT))?;
        Ok(remote)
    }

    pub(crate) fn process(&mut self, src: &[Stereo], out: &mut [Stereo]) -> Result<()> {
        ensure!(
            src.len() == out.len() && size_of_val(src) == self.bytes.len() - 1,
            "invalid render hop"
        );
        encode(src, &mut self.bytes[1..]);
        let result = self
            .socket
            .write_all(&self.bytes[1..])
            .and_then(|()| self.socket.read_exact(&mut self.bytes));
        if let Err(e) = result {
            // A late or partial reply must never be reused for another hop.
            self.disconnect();
            // A driver stuck inside a hop can't observe EOF. Send the signal
            // without waiting here. Drop will reap this child off the DSP path.
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill();
            }
            return Err(e).context("NAP render worker unavailable");
        }
        ensure!(self.bytes[0] <= 1, "invalid render response");
        self.idle = self.bytes[0] != 0;
        decode(&self.bytes[1..], out);
        Ok(())
    }

    pub(crate) fn disconnect(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    pub(crate) fn skipping_silence(&self) -> bool {
        self.idle
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        let Some(mut child) = self.child.take() else {
            return;
        };
        let until = Instant::now() + Duration::from_millis(350);
        while Instant::now() < until {
            if child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        // Even SIGKILL may have to wait for a wedged kernel driver. Reap
        // this child off the control thread in that exceptional case.
        let _ = child.kill();
        let _ = thread::Builder::new()
            .name("nap-reap".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

pub(crate) fn render(format: Format, preset: &str, priority: i32) -> Result<()> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    ensure!(
        socket.local_addr()?.is_unnamed() && socket.peer_addr()?.is_unnamed(),
        "render worker requires an inherited socket pair"
    );
    // Recheck after exec in case the charger changed during process creation.
    if env::var_os("NAP_ZLUDA_DIR").is_none() {
        ensure!(crate::hybrid::native_allowed(), "AC power was disconnected");
    }
    nap_core::configure_backend()?;
    let zluda = nap_core::using_zluda();
    let mut engine = LiveEngine::single(format.prepare(preset)?);
    if zluda {
        engine.enable_silence_skip();
    } else if env::var_os("NAP_NVIDIA_PCI").is_some_and(|value| !value.is_empty()) {
        engine.enable_nvidia_guard()?;
    }
    let mut bytes = packet(format);
    let mut src = vec![[0.; 2]; format.hop()];
    let mut out = src.clone();
    crate::worker_priority(priority);
    engine.process_hop(&src, &mut out)?;
    socket.write_all(&[u8::from(zluda)])?;
    loop {
        match socket.read_exact(&mut bytes[1..]) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        decode(&bytes[1..], &mut src);
        engine.process_hop(&src, &mut out)?;
        bytes[0] = u8::from(engine.skipping_silence());
        encode(&out, &mut bytes[1..]);
        socket.write_all(&bytes)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_roundtrip_preserves_bits_and_silence_flag() {
        let input = [[0.25, -0.5], [-0., f32::from_bits(1)]];
        let mut bytes = [1; 1 + size_of::<[Stereo; 2]>()];
        encode(&input, &mut bytes[1..]);
        let mut out = [[0.; 2]; 2];
        decode(&bytes[1..], &mut out);
        assert_eq!(bytes[0], 1);
        for (left, right) in input.as_flattened().iter().zip(out.as_flattened()) {
            assert_eq!(left.to_bits(), right.to_bits());
        }
    }

    #[test]
    fn partial_reply_times_out_without_publishing_or_reusing_samples() -> Result<()> {
        let (socket, mut peer) = UnixStream::pair()?;
        socket.set_read_timeout(Some(Duration::from_millis(20)))?;
        peer.set_read_timeout(Some(Duration::from_millis(100)))?;
        let input = [[0.5, -0.25]; 64];
        let mut output = [[0.; 2]; 64];
        let mut remote = Remote {
            child: None,
            socket,
            bytes: vec![0; 1 + size_of_val(&input)],
            idle: false,
        };
        assert!(remote.process(&input[..63], &mut output).is_err());
        let mut reply = remote.bytes.clone();
        reply[0] = 1;
        peer.write_all(&reply)?;
        remote.process(&input, &mut output)?;
        assert!(remote.skipping_silence());
        peer.read_exact(&mut reply[1..])?;
        decode(&reply[1..], &mut output);
        assert_eq!(output, input);
        peer.write_all(&reply[..3])?;
        output.fill([0.; 2]);
        assert!(remote.process(&input, &mut output).is_err());
        assert_eq!(output, [[0.; 2]; 64]);
        assert!(remote.process(&input, &mut output).is_err());
        Ok(())
    }
}
