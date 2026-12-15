# Verification on the RTX 5050 laptop

15 December 2026 · CachyOS Linux · NVIDIA GeForce RTX 5050 Laptop GPU ·
driver 620.85.02 · CUDA 13.5 · PipeWire 1.6.12 · Rust 1.100.1

**The 2048-point music preset passed the live test with zero xruns. The
256-point mode met the offline timing target, but the final live tests at
9.33 ms had dropouts.** Use the default for music. The reported delays
exclude Bluetooth, DAC buffering and the acoustics of the headphones.

## Apex Clarity Deep and GPU backends

The desktop release was checked with a fresh home directory, the built-in
presets and no Swift Audio or EasyEffects installation. On NVIDIA the
embedded Deep preset and the original JSON rendered **byte-identical WAV
files** from the same 20-second [hybrid probe](tests/verify_hybrid.py).
The desktop graph was also tested on an AMD Radeon 780M with
[ZLUDA v7-preview.25](ZLUDA.md) and HIP/hipFFT from the Arch and CachyOS
10.2 packages. Qt 6.12.1 ran the offscreen GUI tests.

| 20-second Deep render, 48 kHz, 512-frame hop | RTX 5050 CUDA | Radeon 780M ZLUDA |
|---|---:|---:|
| Integrated loudness | −12.5542 LUFS | −12.5542 LUFS |
| True peak | −1.7425 dBTP | −1.7425 dBTP |
| p99 wall time per hop, representative run | 0.313 ms | 1.633 ms |
| Hops exceeding 10.667 ms | 0 / 1,879 | 0 / 1,879 |

The RMS difference between the two renders was 96.4 dB below the NVIDIA
signal. Both backends chose the same parameter values for the laptop
profile from nine candidates. The laptop GPU regression checks attenuation
at 36 Hz, kick gain at 160 Hz and midrange level against the original.
These are digital checks. They do not measure headphone response, speaker
distortion, perceived bass or room acoustics.

Both GPUs completed a 30-second hardware-disabled PipeWire test at 48 kHz
and quantum 512 with 3,136 frames of graph latency and zero xruns.
An earlier AMD run recorded one xrun on the test source. The NAP filter
reported no underruns or overruns in that run. Results can change under load.
The routing tests use simulated stereo outputs to check default changes,
pinned streams, reconnections, idle switches and preset persistence.
Qt tests use a simulated controller to click through the device and global
scopes, playback selection, tuning and GPU dialogs.

## NAP Apex

Two 48 kHz tests mixed quiet center and stereo tones at 1,677 and 3,929 Hz
with centered bass. Each test used 12 cases. The first varied the frequency
and level of 300 ms bass bursts. The second swept the pitch of a synthetic
kick down toward one of four notes with three different decay times.
The table shows the biggest drop from the pre-hit level across the cases,
measured in 40 ms windows every 10 ms. Smaller drops mean steadier tones.

| Test | Music + Tactile Spatial | Apex | NAP `dap-music` |
|---|---:|---:|---:|
| Bass burst, center drop | 1.85 dB | 0.17 dB | 0.41 dB |
| Bass burst, stereo drop | 2.14 dB | 0.18 dB | 0.42 dB |
| Pitched kick, center drop | 1.63 dB | 0.63 dB | 0.63 dB |
| Pitched kick, stereo drop | 1.52 dB | 0.48 dB | 0.24 dB |
| Low-level 84 Hz gain | +7.46 dB | +7.46 dB | +0.54 dB |
| Highest true peak on either test | −1.7 dBTP | −1.7 dBTP | −1.2 dBTP |

Compared with the hybrid, the first 80 ms averaged 0.93 dB lower on bass
bursts and 0.50 dB lower on pitched kicks. The largest individual losses
were 1.68 and 1.04 dB respectively. Low-level bass gain stayed within
0.01 dB at 44, 66, 84, 108 and 132 Hz. The embedded hybrid still rendered
the original 20-second reference byte for byte.

On the burst test, host time including CUDA averaged 0.138 ms per hop with
a 0.312 ms 99th percentile. All 2,160 calls finished within the 10.67 ms
hop budget. A separate 30-second private PipeWire test switched into Apex,
bypass and Tactile Spatial Balanced. Both channels retained a 3,136-frame
delay with zero xruns. The virtual sink test also switched into Apex.

These tests cover digital NAP output with centered bass. Results can differ
for off-center bass, other mixes and playback devices. No Samsung device
output was measured. The [blind listening test](tests/listen/README.md)
uses matched loudness to compare NAP presets on music.

```bash
python tests/verify_apex.py
python tests/verify_apex.py --swept
python tests/listen/build.py
```

The metrics and per-hit results are in `bench/apex-test/metrics.json` and
`bench/apex-test/swept/metrics.json`.

## Original standalone NAP build

The release build used a fresh home directory with Swift Audio and EasyEffects
unavailable, a local Cargo registry cache and networking disabled. The installed
`nap-harness` rendered the hybrid in an empty directory with no external preset
or impulse. The output matched the previous 48 kHz reference byte for byte.

On a private PipeWire server, the 30-second stereo test recorded 1,461,760
frames. All ten channel and time comparisons measured a delay of 3,136
frames. The test reported no graph errors, worker underruns or overruns.
The separate sink test verified volume, mute and a live switch into the hybrid.

## Samsung Music + Tactile Spatial

The embedded preset rendered a byte-identical 20-second test file at 48 kHz
in an empty home directory compared with loading the original local impulse
file. Tests at 32, 44.1, 48, 96 and 192 kHz verified that the difference
response preserves the direct mono sum. The isolated virtual sink test
covered stereo, volume, mute, switching and removal of the sink.

| Digital measurement | Result |
|---|---|
| Largest bass difference vs Tactile Spatial Balanced at 40, 63, 73, 100 and 120 Hz | 0.125 dB or less |
| Largest relative sub-octave difference at 63, 73, 100 and 120 Hz | 0.033 dB or less |
| Change to quiet center and side probes when a loud 73 Hz tone was added | +0.073 dB and −0.014 dB |
| Change in upper/lower spectral balance vs adaptation off, dark and bright probes | +2.10 and −2.22 dB |
| Integrated loudness and highest true peak on the test signal | −13.6 LUFS and −1.7 dBTP |

These measurements describe the digital signal. They cannot establish acoustic
loudness, Bluetooth delivery or subjective similarity to a phone. Reproduce
after a release build with Python, NumPy, FFmpeg, jq and PipeWire tools.

```bash
python tests/verify_hybrid.py
NAP_TEST_SINK=1 NAP_QUANTUM=512 bash pw-nap/tests/pipewire.sh --no-build
```

## Build and correctness

| Check | Observed result |
|---|---|
| `cargo fmt --check` | Passed |
| `cargo clippy --all-targets -- -D warnings` | Passed without warnings |
| `cargo build --release` | Both Linux binaries built |
| `cargo test --release --locked` | 26 passed, 0 failed, 0 ignored |
| Bypass, 48,037 frames including nonzero endpoints | −128.963 dB RMS error relative to input, target below −110 dB |
| Host allocator instrumentation | 0 allocations, reallocations or frees over 64 steady hops and a separate live graph switch |
| Inter-sample peak stress, ceiling −1 dBTP | −1.247 dBTP at both FFT sizes |
| Stereo convolver | Four-channel matrix matched direct convolution across partitions. Additive IR preserved the mono sum |
| SOFA | Both ears received the impulse and changed with head yaw |
| Synthetic DSP checks | Center preservation, low-bass folding, 46.875 Hz subharmonic, attack decay, quiet lift, loud reduction, separate compressor regions and harmonic foldback checks passed |

The limiter signal combines a quarter-rate tone offset by 45°, a higher
frequency tone, and pulses on hop boundaries. An independent EBU R128 meter
measured the output. Tested peaks and harmonic probes cannot establish a
guarantee for every possible signal, IR, codec or downstream gain.

## Offline benchmark from the original engine build

The same deterministic 1,440,000-frame stereo input from `--generate` was
processed at 48 kHz with the bundled `tactile-spatial-balanced` preset.
See the [reproduction commands](README.md#render-and-measure). Timings are
milliseconds per hop, including the final flush hops. Host time includes the
GPU, copies and synchronization. The last row adds the fixed engine delay.

| Stage | FFT 2048 mean / p99 / max | FFT 256 mean / p99 / max |
|---|---:|---:|
| Upload | 0.0057 / 0.0140 / 0.1624 | 0.0038 / 0.0095 / 0.0553 |
| GPU DSP and cuFFT | 0.1172 / 0.1260 / 0.2540 | 0.0384 / 0.0437 / 0.1831 |
| Download | 0.0076 / 0.0156 / 0.0468 | 0.0050 / 0.0118 / 0.0457 |
| Total CUDA events | 0.1305 / 0.1540 / 0.2873 | 0.0472 / 0.0635 / 0.1907 |
| Host wall time | 0.1440 / 0.1924 / 1.2074 | 0.0550 / 0.0814 / 0.3076 |
| Engine delay plus wall time | 33.4773 / 33.5258 / 34.5407 | 5.3883 / 5.4147 / 5.6409 |

| Throughput | FFT 2048 | FFT 256 |
|---|---:|---:|
| Processing time for 30 seconds | 0.4078 s | 1.2429 s |
| Realtime factor | 73.57× | 24.14× |
| Hop budget used, mean | 1.35% | 4.12% |
| Calls over budget | 0 / 2,816 | 0 / 22,504 |

Offline execution submits hops back to back.
Scheduling and GPU wakeups change during real-time playback. Offline
measurements do not count PipeWire xruns.

| Audio measure | Dry | Balanced 2048 | Balanced 256 | Imported 2048 |
|---|---:|---:|---:|---:|
| Integrated LUFS | −15.97 | −11.77 | −14.09 | −11.69 |
| Peak dBTP | −1.28 | −1.71 | −1.70 | −1.71 |
| Crest dB | 16.11 | 10.76 | 13.24 | 10.68 |
| Transient / steady dB | 5.68 | 5.49 | 6.05 | 5.53 |

| Band in Hz | Dry correlation / coherence | Balanced 2048 | Balanced 256 |
|---|---:|---:|---:|
| 20–120 | 0.9240 / 0.9448 | 1.0000 / 1.0000 | 1.0000 / 1.0000 |
| 120–500 | 0.9998 / 0.9999 | 0.9998 / 0.9999 | 1.0000 / 1.0000 |
| 500–2000 | 0.1871 / 0.9691 | 0.3520 / 0.9971 | 0.3530 / 0.9951 |
| 2000–6000 | 0.3099 / 0.3912 | 0.4216 / 0.5169 | 0.4089 / 0.5023 |
| 6000–20000 | 0.3077 / 0.3868 | 0.2602 / 0.3305 | 0.2468 / 0.3143 |

The default raised loudness by 4.20 LU and reduced crest factor on this
signal. Match playback levels before judging the effect. Compared with the
dry track, the default reduced transient contrast slightly and the short
window increased it. The benchmark does not measure listening preference.

## EasyEffects and file compatibility

An optional AirPods Max 2 Tactile Spatial Balanced import produced 72 EQ
entries, one compressor range from 0 to 200 Hz, and independent unity dry
and wet gains for Swift Audio Tactile Spatial.irs. Direct import and
`--convert-ee` followed by native load produced byte-identical output WAVs
on the same input, confirmed with `cmp`. The WAV SHA-256 was
`42059d8d48771bdd22306ee0c40d808e7b171e466098cb06e6f2f5a318dd8118`.
This comparison tests conversion consistency within NAP. It does not
compare samples against the original EasyEffects plugin host. A stereo FLAC
was also rendered with DAP Music, DAP Dynamic and Rich Spatial.

## Live PipeWire verification from the original engine build

The original [test script](pw-nap/tests/pipewire.sh) used a separate software
server and a fixed-seed stereo source. It captured the direct and processed
branches together, verified the four mono float32 DSP ports and SPA latency,
and switched from Balanced to DAP Music, bypass and back to Balanced.
On both channels at seconds 1, 9, 16, 24 and 29, the cross-correlation peak matched the reported
delay. Results below use the final worker implementation.

| FFT / quantum | Frames | Delay | Worker underruns / overruns | Filter ERR in pw-top | Result |
|---|---:|---:|---:|---:|---|
| 2048 / 512 | 3136 | 65.33 ms | 0 / 0 | 0 | Pass |
| 256 / 64 | 448 | 9.33 ms | 8 / 0 | 9 | Fail |
| 256 / 128 | 448 | 9.33 ms | 242 / 0 | 3 | Fail |

The default capture included 1,490,944 frames, 31 active graph observations,
and a live bypass residual of −128.95 dB left and −128.87 dB right. Its
longest worker hop took 7.45 ms, inside the 10.67 ms budget. Low-latency
runs varied with load. The longest worker hops were 5.54 and 6.07 ms in
the 64- and 128-frame runs. A late worker output causes a delay-matched
dry substitution. A graph error is a separate scheduling event. These
counts cannot be added to obtain the number of audible glitches.

An earlier development run completed 30 seconds at 448 frames with zero
errors, but that result did not hold across repeat runs. The sub-10 ms
zero-xrun target remains open on this system. This verification used no
physical input or output and made no change to the desktop audio route.
