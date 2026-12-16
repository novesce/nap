# Verification on the RTX 5050 laptop

15 December 2026 · CachyOS Linux · NVIDIA GeForce RTX 5050 Laptop GPU ·
driver 620.85.02 · CUDA 13.5 · PipeWire 1.6.12 · Rust 1.100.1

**The 2048-point music preset passed the live test with zero xruns.**
Use the default for music. The earlier 256-point tests at 9.33 ms had
dropouts. Results below retain the delays measured with each build.
They exclude Bluetooth, DAC buffering and the acoustics of the headphones.

## Horizon loudness and audio transitions

17 December 2026 · RTX 5050 CUDA and Radeon 780M ZLUDA · 48 kHz · FFT 2048

The test compares the music section of a synthetic stereo probe against
its unprocessed input, at actual playback gain. Five variations change
the spectral balance of the same passage. Positive differences mean
Horizon played louder than bypass. The previous preset comes from
`5c0fbff`. Both GPUs agreed on the new differences to 0.01 LU.

| Mix | Previous difference (LU) | New difference (LU) | New peak (dBTP) |
|---|---:|---:|---:|
| Original | +1.39 | +0.51 | −2.20 |
| Lower midrange | −6.69 | −0.38 | −5.25 |
| Bright | −0.27 | +0.02 | −6.72 |
| Bass | +1.99 | +0.99 | −6.42 |
| Mixed | −1.64 | −0.07 | −5.97 |
| Midrange | −0.83 | +0.04 | −5.22 |

On the original probe, matching the two Horizon renders for loudness
left a −0.17 dB change at 30–80 Hz and −0.28 dB at 1–4 kHz. The latter
band's side-to-mid ratio changed by −0.02 dB. All five dynamics tests
retained a 30.00 dB input span. The phase-offset stress test peaked at
−1.29 dBTP with the limiter set to −1 dBTP. These checks cover the
digital output. Perceived loudness still depends on the track and device.

The private PipeWire graph switched between Apex, Horizon and bypass over
30 seconds with zero xruns. Both channels measured 3,184 frames (66.33 ms)
including 48 frames for the transition. Separate tests kept stereo audio
running through simulated unplug, replug, NVIDIA loss and AMD worker exit.
The callback tests inject missing and stale frames, check the fade slope
and verify unity bypass through repeated misses.

Reproduce from the repository root with NumPy and FFmpeg installed.
For the AMD render, set `NAP_ZLUDA_DIR` as described in [ZLUDA.md](ZLUDA.md).

```bash
cargo build --workspace --release --locked --bins --examples
python tests/verify_horizon.py
target/release/nap-dynamics --preset apex-horizon
cargo test --release --locked -p pw-nap --bin pw-nap
NAP_TEST_DYNAMICS=1 pw-nap/tests/pipewire.sh --no-build
```

## Apex dynamics and distortion

16 December 2026 · CUDA · 48 kHz · 2,048-point FFT · 512-frame hop

The Rust `nap-dynamics` harness renders through the same GPU engine as
the live filter. It fits tones and measures the remaining signal in
double precision on the host. The baseline uses the original presets
from `ba48735`. Each tone plays for two seconds at each peak level
(−36, −24, −12 and −6 dBFS). The analysis window spans 1.0–1.8 seconds
of each step, covering 75 whole hops and an integer number of cycles.

| Measurement | Apex before | Apex now | Horizon before | Horizon now |
|---|---:|---:|---:|---:|
| Loss of 30 dB contrast at 80 Hz | 4.91 dB | <0.01 dB | 7.38 dB | <0.01 dB |
| Loss at 1 kHz | 1.49 dB | <0.01 dB | 7.37 dB | <0.01 dB |
| Loss at 3.3 kHz | 2.16 dB | <0.01 dB | 4.26 dB | <0.01 dB |
| 80 Hz residual at −6 dBFS | −20.2 dB | −66.7 dB | −20.6 dB | −60.2 dB |
| 1 kHz residual at −6 dBFS | −54.8 dB | −114.9 dB | −43.4 dB | −121.1 dB |
| 3.3 kHz residual at −6 dBFS | −45.1 dB | −131.6 dB | −37.2 dB | −124.8 dB |
| Highest true peak including stress signal | −1.74 dBTP | −3.05 dBTP | −1.24 dBTP | −1.29 dBTP |

Residual is the RMS of everything left after removing the fitted sine
relative to that sine. It includes nonharmonic artifacts and any
deliberately added harmonics. The harness also measures harmonics 2–5
separately, a three-tone stereo signal and intermodulation around 7 kHz
with 60 Hz bass at four times the amplitude. A final phase-offset peak
stress signal reaches +3.13 dBTP before processing. The limiter remains
active for overloads. These are digital measurements. The source codec,
Bluetooth link, transducers and listening preferences can change what
you hear.

The separate 24-second music probe shows the tradeoff in playback level.

| Music section | Apex before | Apex now | Horizon before | Horizon now |
|---|---:|---:|---:|---:|
| Loudness (LUFS) | −11.88 | −16.31 | −7.95 | −14.33 |
| Crest factor (dB) | 10.86 | 14.06 | 8.18 | 14.34 |
| Left sweep separation (dB) | 25.68 | 25.64 | 21.05 | 20.99 |
| Center drop during bass bursts (dB) | 0.13 | <0.01 | 0.63 | <0.01 |

With loudness matched, the 350 Hz–4 kHz side-to-mid ratio changed by
+0.46 dB for Apex and +0.33 dB for Horizon. The 30–80 Hz band changed
by +0.01 dB and +0.65 dB respectively. Removing the generated sub-octave
also reduced 20–40 Hz energy on this probe by about 8 dB. A separate
1.5 kHz stereo fixture checks side-to-mid ratios of 0.259 and 0.445 at
both listening levels. A private 30-second PipeWire run switched from
Apex to Horizon, bypass and back to Apex with 3,136 frames of delay on
both channels and zero xruns.

```bash
cargo build --release --locked -p nap-harness
mkdir -p bench
target/release/nap-harness --generate-probe -o bench/probe.wav
for name in apex apex-horizon; do
    git show "ba48735:presets/$name.json" > "bench/old-$name.json"
    target/release/nap-dynamics --preset "$name" --baseline "bench/old-$name.json"
    target/release/nap-harness bench/probe.wav --preset "bench/old-$name.json" -o "bench/old-$name.wav"
    target/release/nap-harness bench/probe.wav --preset "$name" --probe --reference "bench/old-$name.wav" -o "bench/new-$name.wav"
done
NAP_TEST_DYNAMICS=1 pw-nap/tests/pipewire.sh
```

## Local Atmos files

The [standalone renderer](README.md#local-atmos-files) passed a clean
`cargo build --release --locked --offline -p nap-atmos` in a Linux
sandbox with cached dependencies, an empty target directory, no GPU
devices and no CUDA toolkit. The six regular tests passed there. The
additional CUDA test passed on the RTX 5050. Clippy passed with warnings
denied. The default and full desktop workspace builds also succeeded.

The fixture checks used the [oadec test scenes](https://github.com/blast1see/oadec/tree/9592dc198e078647ff8e9ea0c5ed90c45185571d/crates/oadec-cli/tests/fixtures)
and [E-AC-3 test tones](https://github.com/blast1see/oadec/tree/9592dc198e078647ff8e9ea0c5ed90c45185571d/crates/oadec-eac3/tests/fixtures)
at the locked revision. Each row compares both the RTX 5050 CUDA render
and the Radeon 780M ZLUDA render to the CPU output. All six files decoded
to stereo float32 WAV at 48 kHz. Errors are absolute sample differences
relative to full scale.

| Source | Inputs tested | Output frames per file | Largest GPU error |
|---|---|---:|---:|
| `authored-scene.mlp`, TrueHD Atmos | Raw, Matroska audio | 96,000 | 4.48 × 10⁻⁸ |
| `authored-scene.ec3`, E-AC-3 JOC | Raw, MP4, multitrack Matroska | 96,512 | 6.34 × 10⁻⁸ |
| `joc-512-tones.ec3`, height and LFE | Raw | 36,608 | 1.79 × 10⁻⁷ |

FFmpeg 9.1 remuxed the container inputs by stream copy. The CPU WAVs
from raw and remuxed inputs matched byte for byte. The multitrack case
had ordinary AC-3 first, followed by JOC and TrueHD. It selected JOC.
The stereo and channel-only 7.1 E-AC-3 controls both failed without
publishing output. With GPU devices hidden, explicit CUDA and ZLUDA
failed, and both automatic modes produced the same CPU WAV.

The CUDA regression compares 262,151 frames across 16,384-frame
boundaries, including LFE and a final seven-frame block. Peak error was
2.09 × 10⁻⁷. With both renderers initialized, one run took 27.3 ms for
the CPU binaural mix and 15.5 ms for GPU mixing including transfers and
the WAV write. This excludes object decoding and GPU initialization.
For the **complete command**, 60 copies of the raw JOC scene joined
into a 120.95-second stream took a median of **2.12 s on CPU and 2.45 s
on CUDA** over three runs each. GPU startup and feeding the 12 channels
matter. These checks measure numerical agreement and elapsed time on
this laptop. They do not assess headphone fit or perceived direction.

Run the regular tests first. The last command requires native NVIDIA CUDA.

```bash
cargo test --release --locked -p nap-atmos
cargo clippy --release --locked -p nap-atmos --all-targets -- -D warnings
cargo test --release --locked -p nap-atmos -- --ignored --nocapture
```

## Apex Reference

At 48 kHz with a 2,048-point FFT, the music section of the same
24-second probe gave the following results before loudness matching.

| Measurement | Bypass | Apex Reference | Original Apex Horizon |
|---|---:|---:|---:|
| Integrated loudness | −15.72 LUFS | −17.72 LUFS | −7.95 LUFS |
| True peak | −1.39 dBTP | −3.35 dBTP | −1.20 dBTP |
| Crest factor | 15.68 dB | 15.62 dB | 8.18 dB |

The volume difference depends on the recording. Reference leaves 2.5 dB
of input headroom. On a separate multitone test, its 40 Hz response was
1.18 dB above 1 kHz and its 6 kHz response was 0.38 dB below 1 kHz. A
90° phase difference at 40 Hz stayed at 90°. The opposite channel remained
silent during steady hard-left and hard-right tests. These measurements
describe the digital output before any headphone, speaker or room response.

The CUDA regression checks a 24 dB level step below the limiter using
opposite-polarity bass, a centered midrange tone and a hard-right treble
tone. It checks gain, channel isolation and contrast for all three.

```bash
cargo test --release --locked -p nap-core --test spatial reference_preserves
cargo build --release --locked -p nap-harness
mkdir -p bench
target/release/nap-harness --generate-probe -o bench/probe.wav
target/release/nap-harness bench/probe.wav --preset bypass -o bench/bypass.wav
target/release/nap-harness bench/probe.wav --preset apex-reference \
  --reference bench/bypass.wav --probe -o bench/reference.wav
```

## Apex Horizon

This original comparison predates the [dynamics update](#apex-dynamics-and-distortion).
Running the commands below now measures the updated preset.

The 48 kHz probe compared Horizon with Apex Clarity Deep on the RTX 5050
at the default 2,048-point FFT. Both used identical input and output trims.

| Measurement | Apex Clarity Deep | Apex Horizon |
|---|---:|---:|
| Left sweep separation | 11.45 dB | 21.05 dB |
| Right sweep separation | 11.44 dB | 21.04 dB |
| Music loudness | −8.12 LUFS | −7.95 LUFS |
| Music true peak | −1.19 dBTP | −1.20 dBTP |
| Worst center tone drop under bass bursts | 0.66 dB | 0.63 dB |
| Worst side tone drop under bass bursts | 0.66 dB | 0.65 dB |

On the 280 Hz to 9.6 kHz part of each hard-panned sweep, the opposite
channel was about 9.6 dB quieter relative to the intended channel with
Horizon. The combined stereo level on those sections changed by less than
0.02 dB RMS. The music section gained 0.17 LU and the 30–80 Hz band gained
0.17 dB before loudness matching. The AMD ZLUDA render of Horizon agreed
with the NVIDIA readings above to two decimal places.

The listening tradeoff is a more distinct hard pan with less of the
inverted copy in the opposite ear. Some mixes may sound narrower.
The added impulse cancels in mono. The adaptive level correction can
still change the mono level of sounds panned to one side. The measurements
cannot predict perceived elevation or listening preference.

Run the comparison from the repository root after a release build.

```bash
mkdir -p bench
target/release/nap-harness --generate-probe -o bench/probe.wav
target/release/nap-harness bench/probe.wav --preset apex-clarity-deep -o bench/deep.wav
target/release/nap-harness bench/probe.wav --preset apex-horizon \
  --reference bench/deep.wav --probe -o bench/horizon.wav
```

The matrix tests cover 32, 44.1, 48, 96 and 192 kHz. They check that
Horizon fits in Deep's existing partitions, keeps mono centered and
limits the extra response below 120 Hz. The CUDA regression checks
centered bass and midrange alongside two hard-panned tones. On a private
PipeWire graph the Qt picker and step buttons switched between Deep and
Horizon twice. Captured stereo cues changed with each selection, and
the per-device choice survived reopening the app. A 30-second graph test
switching through Deep, Horizon, bypass and Apex Voice measured 3,136
frames of latency on both channels at 48 kHz with zero xruns.

## Samsung reference comparison

The Rust [reference harness](README.md#compare-against-a-recording)
compared NAP with recordings of a Samsung phone playing two synthetic
stereo test tracks over Bluetooth aptX. The phone was set to Dolby Atmos
Music, Movie or Voice. The NAP signal was measured digitally before
Bluetooth encoding. These measurements include the phone's output chain
and codec. They cannot isolate a particular Dolby algorithm, predict how
headphones fit or establish a listening preference.

### How much do bass hits mask the center?

Four bass bursts at 57, 79, 91 and 115 Hz played under steady tones.
For each burst, the test compared the median pre-burst level to the
lowest level during the burst in 40 ms Hann windows, 10 ms apart.
The table shows the worst **center drop** at 1,677 Hz. Smaller values
mean that more of the steady tone survived the hit.

| Track and phone mode | Samsung | NAP preset | NAP |
|---|---:|---|---:|
| Quiet music | 0.45 dB | Apex Clarity Deep | <0.01 dB |
| Full music | 8.26 dB | Apex Clarity Deep | 0.67 dB |
| Full movie | 2.68 dB | Apex Movie | 0.15 dB |
| Full voice | 5.94 dB | Apex Voice | 0.15 dB |

The full-level Music recording's 3,929 Hz side pilot was too weak
to score. No stereo dip is inferred for that comparison. The Voice
recordings had a weak first sync marker. Both continuous music sections
agreed within 0.03 dB across seven bands, but the worst center dip
varied between 5.94 and 9.76 dB. The table uses the smaller reading.
Treat these as observations on this setup. The public generator uses
the same full-level pilot protocol with a different musical passage.
The phone recordings are private.

Deep uses a slow estimate of midrange and treble energy to reduce the
lift on dense passages. Deep bass is excluded from that estimate.
Movie and Voice use left/right covariance to favor centered sounds
in the speech band. All three Apex profiles reserve bass headroom
before full-band limiting. A different 77 Hz stress test still caused a
1.49 dB center dip on Apex Movie and 0.92 dB on Apex Voice.

### What changed at equal loudness?

Each 12-second musical section was matched by integrated loudness.
Values are NAP minus the corresponding Samsung mode. Stereo is the
side/mid ratio within 350–4,000 Hz. It measures relative energy, not
localization or listener preference. The tracks are instrumentals.
No dialogue intelligibility test was performed.

| NAP preset and track | 30–80 Hz | 80–160 Hz | 350–4,000 Hz | Stereo |
|---|---:|---:|---:|---:|
| Deep Original, quiet | +3.23 dB | +0.07 dB | −5.69 dB | −3.45 dB |
| Deep, quiet | +2.17 dB | −0.58 dB | +0.85 dB | +1.00 dB |
| Deep Original, full | +2.21 dB | +1.04 dB | −3.24 dB | −3.72 dB |
| Deep, full | +0.50 dB | −0.41 dB | +0.86 dB | +0.48 dB |
| Movie, full | −0.19 dB | −0.37 dB | −0.12 dB | −1.05 dB |
| Apex Movie, full | +0.76 dB | −0.30 dB | −0.01 dB | −0.68 dB |
| Voice, full | −0.18 dB | −0.34 dB | 0.00 dB | −0.74 dB |
| Apex Voice, full | 0.00 dB | +0.30 dB | 0.00 dB | −3.71 dB |

Samsung Music retained slightly more upper bass after matching.
It also left more room for peaks relative to average power. The full
track's crest factor was 16.05 dB on the phone, 9.79 dB on Deep Original
and 9.35 dB on Deep. The extra average level comes with a tradeoff in
transient contrast.
Deep's midrange lost 1.18 dB on mono fold-down on the full track,
compared with 1.07 dB on the phone. Apex Voice intentionally reduces
side content. The standard Voice preset stays closer to the phone's
balance. Preserve the original playback levels when checking whether
a preset actually weakened the kick or lowered the volume.

### Checks against the previous release

On the two musical sections at **unchanged gain**, Deep gained 1.56 and
1.68 LU over Deep Original. The 30–80 Hz level changed by +0.50
and −0.03 dB, respectively. On the separate [synthetic bass and stereo
test](tests/verify_deep.py), sustained sub-bass rose by 0.14 and 0.15 dB,
and kick attack rose by 0.66 and 0.04 dB. Deep's preset ceiling changed
from −1.5 to −1.0 dBTP. The 21-second render measured −1.24 dBTP.

The 21 Deep checks and 15 [Movie and Voice checks](tests/verify_modes.py)
passed on both the NVIDIA GPU and the Radeon 780M via ZLUDA. On the
21-second test the NVIDIA run had one host hop over 10.67 ms out of
1,972, and the AMD run had zero. Offline timing includes host scheduling.
The original Deep preset rendered byte-identically to the saved JSON
on the NVIDIA GPU. It remains available as `apex-clarity-deep-original`.

The 30-second private PipeWire test switched from Deep to Apex Movie,
bypass and Apex Voice at quantum 512. Both channels retained a 3,136-frame
delay at 48 kHz with zero xruns. The bypass residual was below −128 dB.
Run `NAP_TEST_MODES=1 pw-nap/tests/pipewire.sh` to repeat it.

## Apex Clarity Deep and GPU backends

These earlier results describe **Deep Original**. The desktop release was checked with a fresh home directory, the built-in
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
scopes, playback selection, tuning and GPU dialogs. They also check that
cancelled or rejected changes restore the previous selection.

### Live preset changes

In a separate test, QtTest selected presets in the release application
while a panned 1,200 Hz tone played continuously through the CUDA engine.
The [router test](pw-nap/tests/router.inc.sh) captures the same sequence
at a simulated stereo output. It compares the power of the difference
between the channels with that of their sum over the final 200 ms.

| Selection | Side/center power |
|---|---:|
| Apex Clarity Deep | −3.27 dB |
| Apex Voice | −16.54 dB |
| Apex Clarity Deep again | −3.27 dB |
| Bypass | −9.54 dB |

The matching Deep readings show that the switch back restored the original
stereo balance. This test checks digital playback before Bluetooth encoding.

## NAP Apex

These results use the original preset. See [Apex dynamics and distortion](#apex-dynamics-and-distortion)
for the current version.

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
