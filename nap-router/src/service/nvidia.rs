//! Opt-in NVIDIA fault handling. Read the kernel journal without issuing
//! driver calls, polling GPU power state, or changing laptop power policy.
use super::Process;
use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

static LOST: AtomicBool = AtomicBool::new(false);

pub(super) fn lost() -> bool {
    LOST.load(Ordering::Relaxed)
}

pub(super) fn automatic() -> bool {
    env::var_os("NAP_ZLUDA_DIR").is_none()
        && ["NAP_BATTERY_ZLUDA_DIR", "NAP_AC_ONLINE"]
            .iter()
            .all(|key| env::var_os(key).is_some_and(|s| !s.is_empty()))
}

pub(super) fn must_release() -> bool {
    lost() && !automatic()
}

// The NVIDIA kernel message omits the PCI function on most drivers.
fn slot(address: &str) -> Result<String> {
    ensure!(
        address.len() == 12
            && address.bytes().enumerate().all(|(i, c)| match i {
                4 | 7 => c == b':',
                10 => c == b'.',
                11 => c == b'0',
                _ => c.is_ascii_hexdigit(),
            }),
        "NAP_NVIDIA_PCI must be a PCI address like 0000:01:00.0"
    );
    Ok(address[..10].to_ascii_lowercase())
}

fn fatal(line: &str, slot: &str) -> bool {
    let Some((pci, message)) = line
        .strip_prefix("NVRM: Xid (PCI:")
        .and_then(|line| line.split_once("): "))
    else {
        return false;
    };
    pci.strip_suffix(".0")
        .unwrap_or(pci)
        .eq_ignore_ascii_case(slot)
        && (message.starts_with("79,")
            || (message.starts_with("154,") && message.trim_end().ends_with("(OS Reboot)")))
}

fn report(slot: &str) {
    if !LOST.swap(true, Ordering::Relaxed) {
        let action = if automatic() {
            "Keeping NAP on ZLUDA for this boot."
        } else {
            "Releasing NAP and suspending automatic retries for this boot."
        };
        eprintln!("NVIDIA {slot} lost or requires an OS reboot. {action}");
    }
}

fn journal() -> Command {
    let mut cmd = Command::new("journalctl");
    cmd.args([
        "-k",
        "-b",
        "-o",
        "cat",
        "--no-pager",
        "--quiet",
        "-g",
        "^NVRM: Xid ",
    ]);
    cmd
}

pub(super) struct Guard {
    slot: String,
    follower: Option<Process>,
}

impl Guard {
    pub(super) fn start() -> Result<Option<Self>> {
        let Ok(address) = env::var("NAP_NVIDIA_PCI") else {
            return Ok(None);
        };
        if address.is_empty() || env::var_os("NAP_ZLUDA_DIR").is_some() {
            return Ok(None);
        }
        let mut guard = Self {
            slot: slot(&address)?,
            follower: None,
        };
        guard.check_boot();
        if !lost()
            && let Err(e) = guard.follow()
        {
            eprintln!("NVIDIA live journal monitoring unavailable: {e:#}");
        }
        Ok(Some(guard))
    }

    pub(super) fn check_boot(&self) {
        match journal().output() {
            Ok(out)
                if String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|line| fatal(line, &self.slot)) =>
            {
                report(&self.slot)
            }
            // journalctl --grep returns 1 when nothing matches.
            Ok(out) if out.status.success() || out.status.code() == Some(1) => (),
            _ => eprintln!("NVIDIA boot journal check unavailable"),
        }
    }

    fn follow(&mut self) -> Result<()> {
        // Replay the boot as well, closing the race between the initial
        // snapshot and starting the follower. Only Xid records reach us.
        let mut follower = Process(
            journal()
                .args(["-f", "--no-tail"])
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let pipe = follower.0.stdout.take().context("reading NVIDIA journal")?;
        let slot = self.slot.clone();
        thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if fatal(&line, &slot) {
                    report(&slot);
                    return;
                }
            }
            if !super::stopping() {
                eprintln!("NVIDIA journal follower stopped. Retaining checks on worker failure.");
            }
        });
        self.follower = Some(follower);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_device_loss_or_reboot_for_selected_gpu_stops_nap() {
        let id = slot("0000:0A:00.0").unwrap();
        assert!(fatal(
            "NVRM: Xid (PCI:0000:0a:00): 79, GPU has fallen off the bus.",
            &id
        ));
        assert!(fatal(
            "NVRM: Xid (PCI:0000:0A:00.0): 154, GPU recovery action changed from 0x0 (None) to 0x2 (OS Reboot)",
            &id
        ));
        for line in [
            "NVRM: Xid (PCI:0000:0a:00): 154, GPU recovery action changed from 0x2 (OS Reboot) to 0x0 (None)",
            "NVRM: Xid (PCI:0000:0a:00): 790, unrelated",
            "NVRM: Xid (PCI:0000:0a:00.1): 79, other function",
            "NVRM: Xid (PCI:0000:0b:00): 79, other card",
            "NVRM: Xid (PCI:0000:0a:00): 13, Graphics Exception",
        ] {
            assert!(!fatal(line, &id));
        }
        for malformed in ["", "*", "0a:00.0", "0000:0a:00.1", "0000:gg:00.0"] {
            assert!(slot(malformed).is_err());
        }
    }
}
