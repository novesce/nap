//! Control requests run outside both audio threads. Only a complete,
//! successfully primed engine crosses the worker boundary.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use crate::audio::{Format, Stats, Switches};

pub fn socket_path(path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = path {
        return Ok(path);
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .context("set XDG_RUNTIME_DIR or specify --socket PATH")?;
    Ok(PathBuf::from(base).join("pw-gpudap.sock"))
}

pub fn request(path: &Path, preset: Option<String>) -> Result<()> {
    let mut stream =
        UnixStream::connect(path).with_context(|| format!("connecting to {}", path.display()))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    if let Some(name) = preset {
        let target = if Path::new(&name).is_file() {
            fs::canonicalize(&name)?.to_string_lossy().into_owned()
        } else {
            name
        };
        write!(stream, "load {target}")?;
    } else {
        stream.write_all(b"status")?;
    }
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.take(8192).read_to_string(&mut reply)?;
    ensure!(reply.starts_with("ok "), "control request failed: {reply}");
    println!("{}", reply.trim_end());
    Ok(())
}

pub struct Socket {
    listener: UnixListener,
    path: PathBuf,
    inode: u64,
}

impl Socket {
    pub fn bind(path: &Path) -> Result<Self> {
        let listener = UnixListener::bind(path)
            .with_context(|| format!("binding control socket {}", path.display()))?;
        let socket = Self {
            listener,
            path: path.to_owned(),
            inode: fs::symlink_metadata(path)?.ino(),
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        socket.listener.set_nonblocking(true)?;
        Ok(socket)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| m.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct Service {
    socket: Socket,
    switches: Switches,
    format: Format,
    algorithm: usize,
    preset: String,
}

impl Service {
    pub fn new(
        socket: Socket,
        switches: Switches,
        format: Format,
        algorithm: usize,
        preset: String,
    ) -> Self {
        Self {
            socket,
            switches,
            format,
            algorithm,
            preset,
        }
    }

    pub fn poll(&mut self, stats: &Stats) -> Result<()> {
        match &mut self.switches {
            Switches::Fixed(s) => s.collect(),
            Switches::Auto(s) => s.collect(&mut self.preset)?,
        }
        let mut stream = match self.socket.listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        if let Err(error) = self.respond(&mut stream, stats) {
            let _ = writeln!(stream, "error {error:#}");
        }
        Ok(())
    }

    fn respond(&mut self, stream: &mut UnixStream, stats: &Stats) -> Result<()> {
        let timeout = Some(Duration::from_millis(250));
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        let mut request = String::new();
        stream.take(4097).read_to_string(&mut request)?;
        ensure!(request.len() <= 4096, "oversized message");
        if request == "status" {
            writeln!(stream, "ok {}", self.status(stats))?;
            return Ok(());
        }
        let name = request.strip_prefix("load ").context("unknown request")?;
        ensure!(
            !name.is_empty() && !name.contains(char::is_control),
            "invalid preset name"
        );
        let preset = nap_core::NapParams::load(name)?;
        match &mut self.switches {
            Switches::Fixed(s) => {
                s.enqueue(&preset)?;
                self.preset = name.to_owned();
            }
            Switches::Auto(s) => s.enqueue(name)?,
        }
        writeln!(stream, "ok queued {name}")?;
        Ok(())
    }

    pub fn status(&self, stats: &Stats) -> String {
        let quantum = stats.quantum.load(Ordering::Relaxed);
        let fixed = (self.algorithm + self.format.hop()) as u64;
        let cycles = self.format.cycles() as u64;
        let latency = match quantum {
            0 => format!("{fixed}+{cycles}q"),
            n => (fixed + n * cycles).to_string(),
        };
        let (switching, amd, auto) = match &self.switches {
            Switches::Fixed(s) => (s.switching(), nap_core::using_zluda(), ""),
            Switches::Auto(s) => (
                s.switching(),
                s.amd(),
                if crate::hybrid::nvidia_lost() {
                    "auto=1 nvidia_lost=1 "
                } else {
                    "auto=1 "
                },
            ),
        };
        let transition = if switching { "switching=1 " } else { "" };
        let idle = if stats.idle.load(Ordering::Relaxed) {
            "idle=1 "
        } else {
            ""
        };
        let backend = if amd { "backend=zluda " } else { "" };
        format!(
            "rate={} quantum={quantum} latency_frames={latency} frames={} underruns={} overruns={} {transition}{idle}{auto}{backend}preset={}",
            self.format.rate,
            stats.frames.load(Ordering::Relaxed),
            stats.underruns.load(Ordering::Relaxed),
            stats.overruns.load(Ordering::Relaxed),
            self.preset,
        )
    }
}
