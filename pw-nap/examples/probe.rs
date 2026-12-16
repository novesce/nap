//! Synchronous test clients for tests/pipewire.sh. Capture dry and processed
//! ports in the same cycle so an async recorder cannot bias the delay.

use std::cell::Cell;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pipewire as pw;
use pw::loop_::{Signal, Timeout};
use pw::properties::properties;
use pw::spa::{self, pod, utils::Direction};
use pw::stream::{Stream, StreamBox, StreamFlags};

fn connect(stream: &Stream, direction: Direction, channels: usize) -> Result<()> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(48000);
    info.set_channels(channels as u32);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[..4].copy_from_slice(&[
        spa::sys::SPA_AUDIO_CHANNEL_FL,
        spa::sys::SPA_AUDIO_CHANNEL_FR,
        spa::sys::SPA_AUDIO_CHANNEL_RL,
        spa::sys::SPA_AUDIO_CHANNEL_RR,
    ]);
    info.set_position(position);
    let format = pod::Value::Object(pod::Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    });
    let bytes = pod::serialize::PodSerializer::serialize(Cursor::new(Vec::new()), &format)
        .map_err(|_| anyhow::anyhow!("could not encode test format"))?
        .0
        .into_inner();
    let params = pod::Pod::from_bytes(&bytes).context("invalid test format")?;
    stream.connect(
        direction,
        None,
        StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [params],
    )?;
    Ok(())
}

/// Fixed-seed stereo noise makes each frame identifiable after filtering.
fn generate(stream: &Stream, seed: &mut u32, quantum: usize) {
    let Some(mut buf) = stream.dequeue_buffer() else {
        return;
    };
    let Some(plane) = buf.datas_mut().first_mut() else {
        return;
    };
    let Some(bytes) = plane.data() else { return };
    let frames = quantum.min(bytes.len() / 8);
    for sample in bytes[..frames * 8].as_chunks_mut::<4>().0 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let value = *seed as i32 as f32 * (0.15 / i32::MAX as f32);
        sample.copy_from_slice(&value.to_le_bytes());
    }
    let chunk = plane.chunk_mut();
    *chunk.offset_mut() = 0;
    *chunk.stride_mut() = 8;
    *chunk.size_mut() = (frames * 8) as u32;
}

type Quad = [f32; 4];

struct Capture {
    samples: rtrb::Producer<Quad>,
    lost: Arc<AtomicBool>,
}

fn record(stream: &Stream, capture: &mut Capture) {
    let Some(mut buf) = stream.dequeue_buffer() else {
        return;
    };
    let Some(plane) = buf.datas_mut().first_mut() else {
        return;
    };
    let offset = plane.chunk().offset() as usize;
    let end = offset + plane.chunk().size() as usize;
    let Some(bytes) = plane.data().and_then(|b| b.get(offset..end)) else {
        return;
    };
    for frame in bytes.as_chunks::<16>().0 {
        let quad = std::array::from_fn(|channel| {
            let i = channel * 4;
            f32::from_le_bytes([frame[i], frame[i + 1], frame[i + 2], frame[i + 3]])
        });
        if capture.samples.push(quad).is_err() {
            capture.lost.store(true, Ordering::Relaxed);
            return;
        }
    }
}

fn analyze(samples: &[Quad], second: usize, bypass: bool, expected: usize) -> Result<()> {
    let start = 48000 * second;
    let window = &samples[start..start + 16000];
    for channel in 0..2 {
        let mut peak = (0, 0.0_f64);
        for delay in 0..expected + 512 {
            let sum = window
                .iter()
                .zip(&samples[start - delay..])
                .map(|(out, dry)| f64::from(out[channel]) * f64::from(dry[channel + 2]))
                .sum::<f64>();
            if sum > peak.1 {
                peak = (delay, sum);
            }
        }
        let error = window
            .iter()
            .zip(&samples[start - peak.0..])
            .map(|(out, dry)| f64::from(out[channel] - dry[channel + 2]).powi(2))
            .sum::<f64>();
        let power = window
            .iter()
            .map(|frame| f64::from(frame[channel + 2]).powi(2))
            .sum::<f64>();
        ensure!(power > 0.0, "silent test source");
        let relative_db = 10.0 * (error / power).log10();
        println!(
            "second={second} channel={channel} peak_delay={} difference_db={relative_db:.2}",
            peak.0
        );
        ensure!(peak.0 == expected, "expected a {expected}-frame delay");
        if bypass {
            ensure!(relative_db < -90.0, "bypass is not transparent");
        } else {
            ensure!(relative_db > -60.0, "no audible processing detected");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    ensure!(
        std::env::var("PIPEWIRE_REMOTE").as_deref() == Ok("nap-test"),
        "run this probe only through tests/pipewire.sh"
    );
    pw::init();
    let quantum = std::env::var("NAP_QUANTUM")?.parse::<usize>()?;
    ensure!(matches!(quantum, 64 | 128 | 512), "unexpected quantum");
    let expected = if quantum == 512 { 3184 } else { 472 };
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let running = Rc::new(Cell::new(true));
    let stop = running.clone();
    let _signal = mainloop
        .loop_()
        .add_signal_local(Signal::TERM, move || stop.set(false));
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let props = |name: &str, category: &str| {
        properties! {
            "node.name" => name,
            "media.type" => "Audio",
            "media.category" => category,
            "node.latency" => format!("{quantum}/48000"),
            "node.autoconnect" => "false",
            "stream.dont-remix" => "true",
        }
    };
    let source = StreamBox::new(&core, "TestSource", props("TestSource", "Playback"))?;
    let sink = StreamBox::new(&core, "TestSink", props("TestSink", "Capture"))?;
    let (tx, mut rx) = rtrb::RingBuffer::new(96000);
    let _play = source
        .add_local_listener_with_user_data(4731_u32)
        .process(move |stream, seed| generate(stream, seed, quantum))
        .register()?;
    let lost = Arc::new(AtomicBool::new(false));
    let _record = sink
        .add_local_listener_with_user_data(Capture {
            samples: tx,
            lost: lost.clone(),
        })
        .process(record)
        .register()?;
    connect(&source, Direction::Output, 2)?;
    connect(&sink, Direction::Input, 4)?;
    let mut samples = Vec::with_capacity(48000 * 40);
    while running.get() {
        mainloop
            .loop_()
            .iterate(Timeout::Finite(Duration::from_millis(10)));
        while let Ok(frame) = rx.pop() {
            samples.push(frame);
        }
        ensure!(samples.len() < 48000 * 60, "test exceeded one minute");
        ensure!(!lost.load(Ordering::Relaxed), "capture overrun");
    }
    sink.disconnect()?;
    source.disconnect()?;
    println!("captured_frames={}", samples.len());
    ensure!(samples.len() >= 30 * 48000, "less than 30 seconds captured");
    for second in [1, 9, 16, 24, 29] {
        analyze(&samples, second, second == 16, expected)?;
    }
    Ok(())
}
