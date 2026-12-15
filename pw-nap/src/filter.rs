//! PipeWire 0.10 exposes pw_filter through its sys bindings. Keep ownership
//! and callback borrows inside this module.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result, ensure};
use pipewire::{
    context::ContextRc, core::CoreRc, loop_::Loop, main_loop::MainLoopRc, node::Node,
    properties::properties, spa::sys as spa, sys as pw,
};

use crate::audio::{Format, Realtime};

struct Callback {
    audio: Realtime,
    rate: u32,
    ports: [*mut c_void; 4],
}

/// The filter owns the process callback and borrows the loop until destruction.
pub struct Filter<'a> {
    handle: NonNull<pw::pw_filter>,
    _main_loop: &'a Loop,
    callback: Box<UnsafeCell<Callback>>,
    cycles: usize,
}

static EVENTS: pw::pw_filter_events = pw::pw_filter_events {
    version: pw::PW_VERSION_FILTER_EVENTS,
    destroy: None,
    state_changed: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
    command: None,
};

// SAFETY: Called serially by PipeWire with our live callback allocation.
// All DSP ports are mapped mono f32 blocks valid for this cycle only.
unsafe extern "C" fn process(data: *mut c_void, position: *mut spa::spa_io_position) {
    if data.is_null() || position.is_null() {
        return;
    }
    // SAFETY: RT processing starts after port initialization. Only this
    // callback accesses its allocation until pw_filter_destroy returns.
    let (callback, clock) = unsafe { (&mut *data.cast::<Callback>(), &(*position).clock) };
    let Ok(count) = u32::try_from(clock.duration) else {
        return;
    };
    let [left, right, out_left, out_right] = callback.ports.map(|port| {
        // SAFETY: Ports belong to this filter and count is its current quantum.
        unsafe { pw::pw_filter_get_dsp_buffer(port, count).cast::<f32>() }
    });
    let rate_ok = clock.rate.denom == callback.rate;
    if !rate_ok {
        callback
            .audio
            .stats
            .wrong_rate
            .store(u64::from(clock.rate.denom), Ordering::Relaxed);
    }
    callback.audio.process(
        count as usize,
        |i| {
            [left, right].map(|ptr| {
                if ptr.is_null() || !rate_ok {
                    return 0.0;
                }
                // SAFETY: The DSP buffer contains count samples and i < count.
                unsafe { ptr.add(i).read() }
            })
        },
        |i, samples| {
            for (ptr, sample) in [out_left, out_right].into_iter().zip(samples) {
                if !ptr.is_null() {
                    // SAFETY: PipeWire grants write access to count output samples.
                    unsafe { ptr.add(i).write(if rate_ok { sample } else { 0.0 }) }
                }
            }
        },
    );
}

/// The adapter implements the raw formats, volume and mute expected by
/// desktop mixers. Its monitor pair feeds the separate CUDA filter. Drop the
/// node before its owning core and never leave an orphan sink on exit.
pub fn sink(mainloop: &MainLoopRc, rate: u32) -> Result<(Node, CoreRc)> {
    let core = ContextRc::new(mainloop, None)?.connect_rc(None)?;
    let sink = core.create_object::<Node>(
        "adapter",
        &properties! {
            "factory.name" => "support.null-audio-sink",
            "node.name" => "pw-gpudap-sink",
            "node.description" => "NAP Headphones",
            "media.class" => "Audio/Sink",
            "audio.channels" => "2",
            "audio.position" => "[ FL FR ]",
            "audio.rate" => rate.to_string(),
            "node.virtual" => "true",
            "node.driver" => "false",
            "monitor.channel-volumes" => "true",
            "object.linger" => "false",
            "priority.session" => "-100",
        },
    )?;
    Ok((sink, core))
}

impl<'a> Filter<'a> {
    pub fn connect(loop_: &'a Loop, format: Format, audio: Realtime, fixed: i32) -> Result<Self> {
        let props = properties! {
            "node.name" => "pw-gpudap",
            "node.description" => "NAP",
            "media.type" => "Audio",
            "media.category" => "Filter",
            "media.class" => "Audio/Filter",
            "media.role" => "DSP",
            "node.virtual" => "true",
            "wireplumber.is-virtual" => "true",
            "node.latency" => format!("{}/{}", format.quantum, format.rate),
            "node.rate" => format!("1/{}", format.rate),
        };
        let callback = Box::new(UnsafeCell::new(Callback {
            audio,
            rate: format.rate,
            ports: [ptr::null_mut(); 4],
        }));
        // SAFETY: PipeWire takes ownership of props. The callback and static
        // vtable outlive the filter, and the event loop outlives this wrapper.
        let raw = unsafe {
            pw::pw_filter_new_simple(
                loop_.as_raw_ptr(),
                c"pw-gpudap".as_ptr(),
                props.into_raw(),
                &EVENTS,
                callback.get().cast(),
            )
        };
        let handle = NonNull::new(raw).context("creating PipeWire filter")?;
        let filter = Self {
            handle,
            _main_loop: loop_,
            callback,
            cycles: format.cycles(),
        };
        let ports = [
            filter.port(spa::SPA_DIRECTION_INPUT, "input_FL", "FL", fixed)?,
            filter.port(spa::SPA_DIRECTION_INPUT, "input_FR", "FR", fixed)?,
            filter.port(spa::SPA_DIRECTION_OUTPUT, "output_FL", "FL", fixed)?,
            filter.port(spa::SPA_DIRECTION_OUTPUT, "output_FR", "FR", fixed)?,
        ];
        let mut buf = [0_u64; 64];
        let mut latency = latency_pod(&mut buf, fixed, filter.cycles, None)?;
        // SAFETY: Before connect there are no RT callbacks. The POD is copied
        // during connect. PipeWire serializes process callbacks thereafter.
        let result = unsafe {
            (*filter.callback.get()).ports = ports;
            pw::pw_filter_connect(
                raw,
                pw::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                &mut latency,
                1,
            )
        };
        ensure!(result >= 0, "connecting PipeWire filter failed ({result})");
        Ok(filter)
    }

    fn port(&self, direction: u32, name: &str, channel: &str, fixed: i32) -> Result<*mut c_void> {
        let props = properties! {
            "format.dsp" => "32 bit float mono audio",
            "audio.channel" => channel,
            "port.name" => name,
        };
        let mut buf = [0_u64; 64];
        let mut latency = latency_pod(&mut buf, fixed, self.cycles, Some(direction))?;
        // SAFETY: The unconnected filter owns all ports, takes props and
        // copies the provided latency parameter during this call.
        let port = unsafe {
            pw::pw_filter_add_port(
                self.handle.as_ptr(),
                direction,
                pw::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                props.into_raw(),
                &mut latency,
                1,
            )
        };
        ensure!(!port.is_null(), "creating {name} port");
        Ok(port)
    }

    pub fn check(&self) -> Result<()> {
        // SAFETY: Only the main loop thread checks the live filter state.
        let state = unsafe { pw::pw_filter_get_state(self.handle.as_ptr(), ptr::null_mut()) };
        ensure!(
            state > pw::pw_filter_state_PW_FILTER_STATE_UNCONNECTED,
            "PipeWire filter disconnected"
        );
        Ok(())
    }
}

impl Drop for Filter<'_> {
    fn drop(&mut self) {
        // SAFETY: This is the only owning handle. Destroy synchronizes with
        // the data loop before the callback storage is freed.
        unsafe { pw::pw_filter_destroy(self.handle.as_ptr()) }
    }
}

/// Seed the unlinked ports with Latency. PipeWire propagates ProcessLatency
/// plus neighboring nodes' delays when the links are negotiated.
fn latency_pod(
    buf: &mut [u64; 64],
    fixed: i32,
    cycles: usize,
    port: Option<u32>,
) -> Result<*const spa::spa_pod> {
    let mut builder = MaybeUninit::<spa::spa_pod_builder>::uninit();
    let quantum = cycles as f32;
    // SAFETY: The SPA builder initializes its storage and bounds-checks the
    // aligned backing array. The resulting POD points into the caller's array.
    let pod = unsafe {
        spa::spa_pod_builder_init(
            builder.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            size_of_val(buf) as u32,
        );
        if let Some(direction) = port {
            let info = spa::spa_latency_info {
                direction,
                min_rate: fixed,
                max_rate: fixed,
                min_quantum: quantum,
                max_quantum: quantum,
                min_ns: 0,
                max_ns: 0,
            };
            spa::spa_latency_build(builder.as_mut_ptr(), spa::SPA_PARAM_Latency, &info)
        } else {
            let info = spa::spa_process_latency_info {
                quantum,
                rate: fixed,
                ns: 0,
            };
            spa::spa_process_latency_build(
                builder.as_mut_ptr(),
                spa::SPA_PARAM_ProcessLatency,
                &info,
            )
        }
    };
    ensure!(!pod.is_null(), "building SPA latency parameter");
    Ok(pod)
}
