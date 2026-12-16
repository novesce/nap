# NAP — Novesce Audio Processor

NAP processes stereo audio on Linux using native NVIDIA CUDA or
[AMD GPUs through ZLUDA](ZLUDA.md). The desktop app, routing service,
tuner and processing engine are written in Rust, with a Qt 6 Quick
interface and CUDA DSP kernels. NAP runs independently of Swift Audio
and EasyEffects.

**Apex Clarity Deep** is the default for new desktop installations.
Choose from 15 built-in presets, set a default for every device or
save a different sound for your speakers, headphones and earbuds.
Closing the app leaves the audio service running.

**[nap-atmos](#local-atmos-files)** renders local TrueHD Atmos and
E-AC-3 JOC tracks to stereo WAV for headphones. This standalone command
supports CPU, NVIDIA CUDA and experimental AMD ZLUDA processing.

[Install](#install-on-arch-or-cachyos) · [Devices](#devices-and-presets) · [GPU tuning](#tune-a-device) · [AMD setup](ZLUDA.md) · [Latency](#latency) · [Tests](VERIFICATION.md) · [GPLv3](LICENSE)

![NAP showing Apex Clarity Deep on example stereo outputs](desktop/nap.png)

NAP uses your Qt desktop palette. The screenshot shows KDE's Solaris CDE
Default scheme with Solaris CDE Pixel and Pixel Mono installed. The fonts
are optional. NAP falls back to system fonts and leaves desktop settings alone.

## Install on Arch or CachyOS

For **live stereo processing**, use your normal account for the installer.
You need Rust 1.99 or newer, the CUDA toolkit to compile PTX and a working
GPU runtime. For local files only, skip to the [standalone install](#local-atmos-files).
If you already use rustup, omit `rust` from the package list. These
steps assume a PipeWire desktop with WirePlumber and systemd user services.

```bash
sudo pacman -S --needed git base-devel rust pkgconf clang-libs cuda libmysofa libpipewire pipewire wireplumber pipewire-pulse libpulse qt6-base qt6-declarative qt6-svg
git clone https://github.com/novesce/nap.git
cd nap
export CUDA_PATH=/opt/cuda
export PATH="$CUDA_PATH/bin:$PATH"
nvcc --version
```

**NVIDIA** requires a CUDA 13 driver, cuFFT and a GPU capable of running
`compute_75` PTX. Verify your driver with `nvidia-smi`.
**AMD** users should follow the [ZLUDA setup and GPU probe](ZLUDA.md)
before enabling playback. The CPU brand does not determine the backend.
The Qt desktop requires Qt 6 Quick Controls, dialogs and layouts, which
the tested Arch packages provide through `qt6-declarative`.

```bash
./install.sh --gui
~/.local/bin/pw-nap --check-gpu  # for AMD, set NAP_ZLUDA_DIR as described in ZLUDA.md
./install.sh --no-build --gui --outputs
~/.local/bin/nap-gui
```

You can also run `./install.sh --gui --outputs` in one step on a configured
machine. Look for **NAP** in your application menu. **--outputs** enables
automatic routing at login and resets a previously pinned output to
Automatic. It preserves preset assignments. Cargo fetches the pinned oadec
libraries on the first build. All installer modes include `nap-atmos`.
For MP4 and Matroska input, also run `sudo pacman -S --needed ffmpeg`.

* `./install.sh` installs the CLI tools under `~/.local/bin`. Building without
  the GUI needs no Qt packages. Set `NVCC` or `QMAKE` if the compiler or Qt 6
  qmake has a different location. The default Qt command is `qmake6`.
* `./install.sh --gui` adds the application and service definition. To keep
  playback unchanged, leave **Start NAP at login** off. This checkbox also
  starts or stops the service immediately.
* `./install.sh --headphones` retains a previous selection or pins the current
  physical stereo Bluetooth output on a fresh installation.

### Upgrade an active installation

From the updated checkout, run these commands to preserve your current
output selection and preset assignments. Restarting the service briefly
interrupts audio. Reopen the desktop app afterwards. If you still use the
older `pw-gpudap.service` unit, use that name in the restart command.

```bash
./install.sh --gui
systemctl --user restart pw-nap.service
```

## Local Atmos files

Use `nap-atmos` when you have the original, unencrypted object track.
It decodes the objects with [oadec](THIRD_PARTY.md#apex-horizon-and-nap-atmos),
places them on a virtual 7.1.4 layout and uses measured KEMAR ear responses
to produce a binaural mix. The result is a 48 kHz, two-channel float32 WAV.

**Standalone install on Arch or CachyOS** requires Rust 1.99 or newer. Skip
`rust` in the package list if you use rustup. Building this package alone
requires no CUDA toolkit, GPU, PipeWire service or Qt installation. If you
already ran `./install.sh`, skip to the render command below.

```bash
sudo pacman -S --needed base-devel git rust ffmpeg
git clone https://github.com/novesce/nap.git
cd nap
cargo build --release --locked -p nap-atmos
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/nap-atmos" "$HOME/.local/bin/nap-atmos"
```

Replace the input path with your track and choose a new `.wav` filename
in an existing folder. Temporary files use that same folder. Allow about
2 GiB of free space for a long render.

```bash
~/.local/bin/nap-atmos "$HOME/Music/scene.mka" "$HOME/Music/scene-headphones.wav"
```

* **Input** must be 48 kHz, up to 30 minutes, with an encoded audio
  track under 512 MiB. Raw extensions are `.thd`, `.truehd`, `.mlp`
  (TrueHD Atmos), `.ec3` and `.eac3` (JOC).
* **Containers** up to 16 GiB can be `.mp4`, `.m4a`, `.m4v`, `.mov`,
  `.mka` or `.mkv`. FFprobe and FFmpeg select and copy one compatible
  stream, preferring a profile marked Atmos. If several tracks qualify,
  extract the desired language first. The decoder checks the audio itself
  for object data. Plain stereo and channel-only 7.1 are rejected.
* **Output** is saved only on success. Existing files are preserved.
  A single gain adjustment keeps sample peaks at or below 0.89 full scale
  without boosting quiet mixes. The command prints one JSON line with the
  actual `backend`, `format`, `objects` when known, `rate`, `frames` and
  `gain_db`. The `lossy` flag indicates a loss of program information
  reported by oadec. It does not describe the source codec's compression.

Rendering changes no desktop settings and applies no Apex preset. Play
the WAV in your usual player. If live NAP is active, select **Bypass** to
hear the render alone. The live path receives stereo from PipeWire.
[Apex Horizon](#apex-horizon) can spatialize that stereo mix, but cannot
recover the original objects. Protected Apple Music streams cannot be
imported into `nap-atmos`. See the [offline checks](VERIFICATION.md#local-atmos-files).

### Choose a rendering backend

The CPU decodes and positions the objects. The GPU option runs the
256-tap filter for each of 11 speakers and both ears, then adds the
low-frequency effects channel to both ears. GPU startup and transfers
can make the complete job slower than a CPU render.

| `--backend` | Behavior |
|---|---|
| `auto` (default) | Tries ZLUDA if `NAP_ZLUDA_DIR` is set, otherwise native CUDA. Falls back to CPU if the GPU path fails. |
| `cpu` | Uses oadec's CPU renderer without initializing a GPU. |
| `cuda` | Requires the NVIDIA driver and a compatible GPU. Builds without embedded PTX also need NVRTC. |
| `zluda` | Requires embedded PTX, a compatible AMD GPU, HIP and a trusted private ZLUDA directory. Defaults to `~/.local/opt/zluda` if `NAP_ZLUDA_DIR` is unset. |

The command-line option overrides `NAP_ATMOS_BACKEND`. Explicit GPU
requests fail if the selected driver is unavailable. To embed PTX,
install `cuda` and make `nvcc` available on `PATH` before building, or
set `NVCC=/opt/cuda/bin/nvcc` on the Cargo command. For AMD, see the
[ZLUDA setup](ZLUDA.md#requirements). The standalone renderer needs
the private `libcuda.so` and uses direct convolution without cuFFT.

```bash
~/.local/bin/nap-atmos --backend cpu scene.ec3 reference.wav
~/.local/bin/nap-atmos --backend cuda scene.ec3 nvidia.wav
NAP_ZLUDA_DIR="$HOME/.local/opt/zluda" ~/.local/bin/nap-atmos --backend zluda scene.ec3 amd.wav
```

## Devices and presets

Choose your current output under **Preset scope**. Pick a preset from the
menu or use the previous and next buttons to compare presets while music
plays. The change takes effect immediately. **Switching…** appears during the
crossfade. **Active** means the engine has finished switching and NAP
is the desktop's default output.

* Choosing a preset for another device saves it for later. Click **Play
  here** to switch playback to that device now.
* **Use default** removes the selected device's override.
* **All devices** changes the default. If any devices have their own
  presets, choose **Default only** to keep those overrides or **Apply to
  all** to replace them, including settings for disconnected devices.

**Playback output** selects where the sound goes. Automatic follows the
desktop output and newly connected accessories. It can fall back to the
laptop speakers when headphones disconnect. Pin one output to release NAP
when it disconnects. The desktop can still play directly through another
device. **Bypass** temporarily disables processing with the same delay.
**Restore** loads the current output's assigned preset.

If a player still sounds unchanged, check its output in the desktop
volume mixer. A player pinned directly to hardware bypasses NAP.
Select **NAP Output** for that player to hear preset changes.

The [router](nap-router/src/service.rs) links **NAP Output** to one physical
stereo output at a time. It recognizes Bluetooth stereo, built-in speakers,
analog jacks, USB and HDMI/DisplayPort sinks exposed by BlueZ or ALSA with
front-left and front-right channels. It preserves streams explicitly pinned
to other physical devices. Inactive ports, mono, call profiles, surround
and virtual sinks are excluded from routing.

**Headphones missing during a call?** When an app uses the headset mic,
Bluetooth may switch to mono HFP/HSP. NAP shows the unavailable headset
and its call codec when PipeWire exposes the output. Select the laptop
or USB microphone in the calling app, then return the headphones to
A2DP stereo in the system sound settings. A pinned headset becomes
eligible again when its stereo output returns.
NAP leaves profiles, codecs, mute state and device volume alone. Use one
automatic playback processor at a time to avoid double processing.

The EQ preview shows the mean left/right static filter gain in dB at 48 kHz.
Mid/side EQ, dynamics, adaptive Music EQ, spatial processing and the physical
speaker or headphone response are outside this graph.

## Tune a device

**Processing GPU** appears when NAP finds ZLUDA in `~/.local/opt/zluda`
or a path recorded in `~/.config/nap/gpu.conf`. Choose **NVIDIA · CUDA**
or **AMD · ZLUDA** to keep one GPU on all power sources. Dual-GPU laptops
can also [enable **Automatic**](ZLUDA.md#automatic-gpu-switching) for
NVIDIA on AC and AMD on battery. Confirming a change tests the GPU and
restarts the running audio service. The choice applies to playback and
tuning across devices. Each output still has its own preset.

1. Select the device and an original preset. Check the device type inferred
   from the active output. Correct it if needed.
2. Optionally add a measured response CSV. Click **Analyze preset** to
   render a reference and nine candidates on the selected GPU. NAP uses
   an internal multitone and kick probe at 48 kHz. It plays no test tones
   and opens no microphone.
3. Review the digital probe peak and bass relative to the midrange.
   **Save to device** creates a local preset and assigns it only to that
   output. **Discard** leaves the assignment alone. Start from an original
   preset for each analysis to avoid stacking corrections.

The headphone target preserves the original bass balance within limits.
Earbuds get more conservative sub-bass and width. Speaker profiles remove
headphone-specific spatial cues. Laptop mode rolls off deep bass and targets
kick around 160 Hz. **Without a CSV, two devices of the same type can get
the same tuning.** A device name cannot reveal acoustic response, fit,
speaker excursion or room acoustics. Listen at a comfortable volume.

For measured correction, provide a local CSV of the device's response
**before NAP, relative to your chosen acoustic target**. Positive values
mean louder than desired. The following numbers illustrate the format only.

```csv
hz,error_db
40,-1.2
160,2.0
1000,0
5000,1.3
12000,-0.5
```

Use at least two rows in strictly increasing order, 20–20,000 Hz and
−40 to +40 dB, up to 2 MiB. Span at least one [probe frequency](nap-tune/src/probe.rs).
NAP smooths the error across ±⅓ octave, targets 60% compensation and caps
each correction target at ±3 dB. It avoids low-frequency boosts below
150 Hz for laptops and 60 Hz for speakers. The reported score reflects
agreement with a digital target. It cannot rate perceived sound quality.

## Terminal controls

Run `nap-headphones --list-outputs` to find a stable device ID. Bluetooth
IDs ignore the changing connection suffix. Analog IDs include the active
port so the jack and built-in speakers can have different presets.

```bash
export PATH="$HOME/.local/bin:$PATH"
pw-nap --list-presets
nap-headphones --list-outputs
nap-headphones --set-output auto
nap-headphones --set-preset apex-clarity-deep
# Replace DEVICE_ID with an ID from --list-outputs
nap-headphones --set-preset apex --device 'DEVICE_ID'
nap-headphones --clear-preset 'DEVICE_ID'
nap-tune --preset apex-clarity-deep --profile laptop
pw-nap --status
pw-nap --switch bypass
pw-nap --switch apex-clarity-deep
```

`--switch` is temporary. Router changes persist in
`~/.config/nap/headphones.conf` and tuned presets in `~/.config/nap/presets/`.
`nap-headphones --set-preset apex-clarity-deep --all` clears all device
overrides. To enable processing at login, use
`systemctl --user enable --now pw-nap.service`. To return to direct playback
and disable login startup, use `systemctl --user disable --now pw-nap.service`.
Older installations keep the unit name `pw-gpudap.service`, existing
PipeWire node IDs and control socket.

If audio goes silent, check the physical output volume and try direct
playback. With Bluetooth, pause playback and test the SBC profile before
returning to AAC. Check the volume before resuming. GPU counters cannot
confirm Bluetooth delivery.

### Optional NVIDIA laptop protection

To keep using native CUDA on battery and AC, select **NVIDIA · CUDA**.
For laptops with intermittent GPU disconnects, you can also enable the
following safeguards in the desktop service.

1. Find the NVIDIA GPU used by CUDA device 0 with `lspci -D`. On a
   multi-GPU system, check which device is visible to the service.
2. Add `NAP_NVIDIA_PCI=0000:01:00.0` to `~/.config/nap/gpu.conf`, replacing
   the example with that GPU's full PCI address. The address identifies
   which driver errors to watch. It does not change CUDA device ordering.
3. Pause playback and restart the user unit with
   `systemctl --user restart pw-nap.service`. For an older installation use
   `pw-gpudap.service`. Remove the line and restart to disable protection.

The protected NVIDIA worker uses blocking synchronization and keeps its
graphs loaded. With NVIDIA protection or AMD ZLUDA, Apex, Apex Horizon
and bypass skip GPU submissions after five seconds of exact digital
silence. `pw-nap --status` shows `idle=1` while this happens.
The first nonzero sample resumes processing. Presets with a sub oscillator,
external impulse response or slow adaptive processing continue running.

The router needs `journalctl` and permission to read the kernel journal
for fault detection. It checks the current boot and watches for NVIDIA
Xid 79 or Xid 154 requesting an OS reboot on the specified GPU. In fixed
NVIDIA mode a match releases the virtual output, attempts to restore the
hardware route and stops the service so systemd won't keep restarting CUDA.
**Automatic** keeps the virtual output and switches to AMD. Fixed AMD
ignores this option. NAP leaves ASUS settings, firmware, clocks and system
power services alone. It cannot repair a PCIe fault or prevent a kernel hang.

## Presets

| ID | Tuning |
|---|---|
| [`apex-clarity-deep`](presets/apex-clarity-deep.json) | Music. Adaptive midrange, stereo detail, deep kick and Tactile Spatial. Desktop default. |
| [`apex-horizon`](presets/apex-horizon.json) | Headphone music. Fixed midrange clarity, deep bass and a binaural scene with less spill on hard pans. |
| [`apex-reference`](presets/apex-reference.json) | Slightly warm stereo for headphones or speakers. Preserves the original panning and stereo bass. |
| [`apex-movie`](presets/apex-movie.json) | Films. Centered dialogue, wider effects and tactile sub-bass. |
| [`apex-voice`](presets/apex-voice.json) | Speech. Strongest center focus, level control and extra bass weight. |
| [`movie`](presets/movie.json) | Samsung Movie-inspired balance with moderate dialogue focus and wide effects. |
| [`voice`](presets/voice.json) | Samsung Voice-inspired balance with reduced rumble and steadier speech levels. |
| [`apex-clarity-deep-original`](presets/apex-clarity-deep-original.json) | The previous Deep tuning, saved for comparison. |
| [`apex`](presets/apex.json) | Tactile bass EQ, selective stereo detail and wide dynamics. |
| `samsung-music-tactile` | Music-inspired adaptive EQ, strong bass and the built-in spatial response. |
| `tactile-spatial-balanced` | Focused bass, transient shaping and lightweight stereo cues. Standalone CLI default. |
| `dap-music` | Gentle bass shelf with modest stereo widening. |
| `dap-dynamic` | Stronger leveling and attack, with a wider stereo image. |
| `rich-spatial` | Wider stereo presentation and room reflections. |
| `bypass` | Direct comparison at the same processing delay. |

## Apex Reference

Choose **Apex Reference** for a natural, slightly warm sound. It sits
one step after **Apex Horizon** in the preset menu. Try it on an acoustic
recording with a centered singer and instruments at the edges of the mix.

Reference uses the same two broad EQ filters on both channels. A +1.2 dB
low shelf at 120 Hz adds a little weight to bass notes. A −0.4 dB bell at
5.6 kHz gently softens the edge of cymbals. Reference preserves the
recording's stereo bass, panning and relative channel timing. Spatial
effects, bass synthesis, adaptive EQ, multiband compression and leveling
are off.

The 2.5 dB input trim leaves room for the shelf. The −1 dBTP limiter
remains available for peaks. Expect a lower playback level than Horizon,
especially on dynamic tracks. Try the [level-matched listening test](tests/listen/README.md)
or see the [digital measurements](VERIFICATION.md#apex-reference).

## Apex Horizon

For stereo music, choose your headphones under **Preset scope**, then
select **Apex Horizon**. It sits directly after **Apex Clarity Deep**.
Use the previous and next buttons on the same passage to compare them.
Try a centered singer with instruments panned far left and right.
They share the same deep bass filters and stereo width. Horizon adds a
230 Hz bell to fill in the lower midrange and keeps the clarity lift
steady as the music gets louder.

Horizon also matches its loudness to bypass. The GPU compares the same
passage before and after processing using K-weighted energy over roughly
2.5 seconds. One gradual gain adjustment applies to both channels before
peak limiting. It can raise a quiet mix or ease back a loud one. The
adjustment stays between −1.35 and +4 dB and moves at most 1.5 dB per
second during music. Very sparse passages and strong peaks can still
differ from bypass. See the [measurements](VERIFICATION.md#horizon-loudness-and-audio-transitions).

To enable this in a custom preset, set `"bypass_loudness": true`. It
defaults to false and only Apex Horizon enables it among the built-ins.

Horizon sends the difference between the stereo channels through
[oadec-render](https://github.com/blast1see/oadec/tree/9592dc198e078647ff8e9ea0c5ed90c45185571d/crates/oadec-render).
It places a forward pair and a quieter rear reflection on a virtual
7.1.4 layout and folds them down to two ears using measured KEMAR responses.
NAP prepares this filter when loading the preset. Playback uses the existing
GPU convolution with no extra buffering. A CUDA control reduces excess
widening when one channel dominates and compensates for the level change.
Centered mono signals pass through the added scene unchanged.

This is a stereo headphone effect for sources such as Spotify. It cannot
recover Atmos objects from a stereo mix. The perceived direction depends
on your ears and headphones. See the [test results](VERIFICATION.md#apex-horizon).

In custom JSON, `oadec_scene` sets the strength of both the scene and
hard-pan correction from `0` (default, off) to `1` (full). It works with
`tactile_spatial` and excludes an external `ir`. The laptop and speaker
profiles in **Analyze preset** disable both binaural filters.

## NAP Apex

Use **Apex Clarity Deep** for music, **Apex Movie** for films or
**Apex Voice** for speech. Select the device or **All devices** in the
desktop app and apply the preset. These are stereo mixes for any supported
stereo output. Use **Analyze preset** for small speakers or earbuds. Saved custom
tunings keep their own settings until you tune them again.

The standard Movie and Voice presets were tuned against a Samsung phone's
Bluetooth output. The Apex versions add bass synthesis and increase center
focus. The [comparison results](VERIFICATION.md#samsung-reference-comparison)
explain what was measured and where the profiles differ.

**Apex** and **Apex Horizon** retain centered vocals and stereo detail.
Both preserve the contrast between quiet and loud passages.
They use the bass already in the recording. Sub-octave synthesis, harmonic
excitation, transient enhancement, band compression, the fixed-target
leveler and adaptive EQ are off. The safety limiter can still reduce a
loud peak. Horizon's loudness matching follows the source level.

In a custom JSON preset, `static_contour: true` fixes how much the clarity,
presence and stereo detail curves depend on level. The stereo processor
still reacts to panning. `limiter_hold_ms` sets the delay before gain
recovers after a peak (0–100 ms, default 0). Both presets use an 18 ms
hold and a 55 ms release to smooth the gain between bass peaks.

Run the [CUDA dynamics tests](VERIFICATION.md#apex-dynamics-and-distortion)
without playing anything. The optional baseline can be a preset name or a
saved JSON file. Add `--json` for per-level readings.

```bash
~/.local/bin/nap-dynamics --preset apex
~/.local/bin/nap-dynamics --preset apex-horizon --baseline apex
```

The following CUDA controls accept values from 0 to 1 and default to zero
when omitted.

* `bass_headroom` estimates the centered bass peak after EQ and compression.
  When that peak approaches the limiter ceiling, NAP reduces bass below
  300 Hz first. The estimate reuses the existing analysis window and adds
  no buffering. It turns off when FFT bin spacing exceeds 95 Hz.
* `eq_persistence` gives sustained sounds more influence over the adaptive
  Music EQ so a short percussion hit has less effect on the following notes.
* `spatial_detail` lifts a quiet stereo difference when a stronger centered
  part shares its frequency. The lift fades out at the low and high ends
  and leaves the center signal alone.
* `clarity` brings the midrange forward on quiet material and reduces
  the lift on dense mixes. Its level detector excludes deep bass. Stereo
  expansion tapers off for negatively correlated signals.
* `dialogue` emphasizes shared left/right content in the speech range.
  It can also bring centered instruments forward. It cannot isolate a
  speaker from music or recover missing audio.

Try the [blind listening test](tests/listen/README.md) with the included
groove or a clip of your own. Apex, the original hybrid and `dap-music` are
all NAP presets. The [original measurements](VERIFICATION.md#nap-apex) compare their
digital output. A comparison to a phone requires a separate reference.

## Samsung Music + Tactile Spatial

The hybrid uses the relative shape of the 20-point Samsung Music target.
NAP's stereo-linked EQ tracks 40 bands and fades in above 200 Hz
to leave the bass contour intact. At the Music setting of 5/16, correction
is limited to ±2.5 dB. The reference span, smoothing, bass compressor and
60° side delay model are independent tuning choices. Dialogue enhancement
and ducking are off. This stereo processor does not decode Atmos objects
or reproduce Samsung's proprietary algorithms exactly.

The embedded Tactile Spatial response uses KEMAR measurements
by Bill Gardner and Keith Martin, MIT Media Laboratory, 1994. See the
[data notice](nap-core/assets/MIT-KEMAR-data.txt). The original 48 kHz
taps are used directly and other rates are resampled once during setup.
The four-channel difference response is added to the dry signal to preserve
centered vocals. In a custom JSON, use `"tactile_spatial": true` without an
external `ir` to enable the built-in response.

## Render and measure

```bash
mkdir -p bench
target/release/nap-harness --generate -o bench/dry.wav
target/release/nap-harness bench/dry.wav -o bench/balanced.wav
target/release/nap-harness bench/dry.wav --fft-size 256 -o bench/low.wav
target/release/nap-harness bench/dry.wav --preset bypass -o bench/bypass.wav
target/release/nap-harness song.flac --preset rich-spatial -o song-rich.wav
```

The generator produces 30 seconds of 48 kHz stereo with controlled kicks,
center tones, side bass, asymmetric upper tones, percussion and a level sweep.
Use a stereo WAV or FLAC at 32–192 kHz. The harness holds the track in RAM,
zero pads the final hop, flushes the fixed delay, aligns the result to the
input, and writes the original frame count as float32 WAV. Reverb beyond the
end is trimmed. Use a different output filename to preserve earlier renders.

Four CUDA events measure H2D, graph replay including cuFFT, and D2H. Host
wall time includes staging, GPU work and synchronization. The report gives
mean, p99, maximum and the share of the hop budget used. Add `--per-hop` to
append CSV rows after the summary. The timers exclude setup, decoding,
measurement and file writes. Offline budget misses and live PipeWire xruns
are counted separately.

Dry and wet metrics include EBU R128 integrated loudness, true peak, crest
factor, transient/steady RMS contrast, and five bands of signed stereo
correlation and phase coherence. Transient windows are selected on the dry
signal and reused for both tracks. Coherence measures phase consistency, so
an inverted pair can have high coherence and negative correlation. Compare
presets at matched loudness when listening.

### Compare against a recording

Use `--reference` with an aligned stereo recording of the **same source**
at the same sample rate and frame count. The example below compares the
new Deep with the previous version. Replace `previous.wav` with a recording
of the test processed on another device to measure that device.

```bash
mkdir -p bench
nap-harness --generate-probe -o bench/probe.wav
nap-harness bench/probe.wav --preset apex-clarity-deep-original -o bench/previous.wav
nap-harness bench/probe.wav --preset apex-clarity-deep --reference bench/previous.wav \
  --probe --json -o bench/deep.wav > bench/comparison.json
```

Omit `--json` for a terminal table. Omit `--probe` when comparing ordinary
music. External captures need trimming and clock alignment before the
comparison. On the generated 24-second probe, align the two noise markers
at 0.8 and 22.35 seconds. Check for dropouts and keep the source and
playback volume fixed between recordings.

The Rust harness renders on the GPU, then uses batched 8,192-point cuFFT
transforms on overlapping Hann windows for the comparison. It matches
integrated loudness for the spectral differences and leaves the rendered
WAV unchanged. Values are NAP minus reference. In probe mode the loudness,
peak and spectrum cover 1.5–13.5 seconds. The separate stress section
measures the largest drop of a center tone and a side tone during four
bass bursts. A weak or missing pilot gives `n/a` or JSON `null` for that
channel. A missing pair invalidates the probe.

The left and right separation readings compare the intended channel with
the opposite channel on the 280 Hz to 9.6 kHz portion of each hard-panned
sweep. A larger positive value means less relative spill. Negative values
indicate that the opposite side was louder. A silent channel makes the
ratio undefined and gives `n/a` or JSON `null`.

A positive side/mid change means stronger channel differences. Check the
mono fold-down alongside it. A larger negative fold value means more
level is lost when the channels are summed. A brighter, wider or louder
signal does not establish a listening preference.

## Manual PipeWire playback

Skip this section while the service is running. The standalone default passed the live
switching test without xruns on the test laptop.

```bash
target/release/pw-nap
```

Leave the process running. In a graph manager such as qpwgraph, route the
music player's FL/FR outputs into **NAP** and its FL/FR outputs to the
playback device. Remove any parallel dry connection to avoid comb filtering
and avoid applying the same EasyEffects chain twice. This filter creates four
ports and leaves the default sink and session policy alone. To wire ports
manually, first find the actual player and sink names using `pw-link -io`.

```bash
pw-link 'PLAYER:output_FL' pw-gpudap:input_FL
pw-link 'PLAYER:output_FR' pw-gpudap:input_FR
pw-link pw-gpudap:output_FL 'SINK:playback_FL'
pw-link pw-gpudap:output_FR 'SINK:playback_FR'
```

In a second terminal, check active latency or switch while music is playing.

```bash
target/release/pw-nap --status
target/release/pw-nap --switch dap-music
target/release/pw-nap --switch dap-dynamic
target/release/pw-nap --switch rich-spatial
target/release/pw-nap --switch bypass
target/release/pw-nap --switch tactile-spatial-balanced
target/release/pw-nap --switch samsung-music-tactile
target/release/pw-nap --switch apex
```

Resend `--switch /absolute/path.json` to reload edits. A mode 0600 Unix socket
at `$XDG_RUNTIME_DIR/pw-gpudap.sock` carries requests. Use the same
`--socket PATH` on server and client for a second instance. The control thread
validates and prepares an inactive graph. The worker takes ownership at a hop
boundary, waits out its delay and fades across 10 ms. A second request during
the fade is rejected. Long IRs beyond preallocated capacity can require a
new graph. Load those at startup to minimize deadline risk. Stop with Ctrl+C.

The callback exchanges stereo frames with a GPU worker through two bounded
lock-free SPSC queues. If processed audio arrives late, the callback fades
to time-aligned dry audio and back. Both channels follow the same curve.
The fade also covers the start of a GPU handoff. Only missed deadlines
increment the underrun counter. Check `--status` and
`pw-top` under your actual GPU load. The worker requests Linux round-robin
priority 1 and falls back to regular scheduling if denied. Use
`--worker-priority 0` to disable the request. Match the graph rate at startup.
The filter stops if the running graph changes sample rate.

## Latency

For FFT length N, the hop H is N/4. Choose a power of two from 256 to 8192.
The engine's delay is 3H + 64 frames. PipeWire adds one hop for alignment
and C cycles of the negotiated graph quantum Q. The callback buffers a
further F frames to begin fading before a missing sample reaches the output.
F is 1 ms rounded to whole frames, or 0.5 ms for FFT 256. The filter advertises
N + 64 + C × Q + F frames using SPA latency parameters. By default it requests
the larger of H and 128. A request of at least two hops uses C = 1.
Smaller requests use C = 2 to allow for worker scheduling. PipeWire may
negotiate a different Q. Read the actual delay from `--status`.

| FFT | Hop | Requested and actual Q | C | Bin spacing at 48 kHz | Engine delay | Filter delay |
|---:|---:|---:|---:|---:|---:|---:|
| 256 | 64 | 128 | 1 | 187.5 Hz | 5.33 ms | 9.83 ms |
| 256 | 64 | 64 | 2 | 187.5 Hz | 5.33 ms | 9.83 ms |
| 256 | 64 | 256 | 1 | 187.5 Hz | 5.33 ms | 12.50 ms |
| 2048 (default) | 512 | 512 | 2 | 23.44 Hz | 33.33 ms | 66.33 ms |

The 2048 default prioritizes bass and EQ resolution. Its 512-frame hop alone
takes 10.67 ms at 48 kHz. For sub-10 ms filter delay, use FFT 256 and a
64- or 128-frame graph quantum at that rate. Both low-delay configurations
had occasional dropouts on this laptop. Treat them as experimental. Try
`target/release/pw-nap --fft-size 256 --quantum 64` after stopping the
default instance. Short windows merge more low-frequency
content into each bin. These numbers exclude device queues, Bluetooth codec
delay, other graph nodes and time offsets within a custom impulse. Worker
computation normally fits inside the queued time.

## Native tuning and spatial profiles

Use [the default JSON](presets/tactile-spatial-balanced.json) as a template.
Partial JSON starts from neutral processing with mono bass below 120 Hz and
the limiter enabled. The complete field definitions and ranges are in
[preset.rs](nap-core/src/preset.rs). The following example uses the default SOFA file
from libmysofa.

```json
{
  "name": "Room",
  "ir": "/usr/share/libmysofa/default.sofa",
  "orientation": [1, 0, 0, 0],
  "ir_mix": 0.3,
  "ir_dry": 0.7,
  "room": 0.12,
  "distance_m": 1.1,
  "width": 1.08,
  "ceiling_db": -1.0
}
```

SOFA uses two virtual sources at ±45° with inverse head rotation from a unit
quaternion ordered w, x, y, z. Reload the profile to change orientation.
There is no sensor input service. WAV and WAV-encoded IRS files must match
the graph sample rate and span at most four seconds. Mono applies to both
ears, stereo is diagonal, and four channels use source-first LL, LR, RL, RR.
The default preset requires no external HRTF. Early reflections and distance
attenuation are optional.

### Processing stages

1. A pre-recorded CUDA graph runs periodic Hann analysis and synthesis with
   four overlapping windows and float32 cuFFT transforms. The worker reuses
   pinned host buffers, device memory, plans and timing events.
2. Forty ERB-spaced bands with a minimum of one bin track energy and positive
   flux. Linked attack/release, bounded upward leveling, compression and
   sharpness-sensitive transient gains act on the same spectra. Real-valued
   gains apply EQ and adaptive upper-mid presence without rotating bin phase.
3. Smoothed cross power and channel balance protect centered content. A
   tapered side mask folds bass into the mid signal. A continuous octave
   divider tracks 60–160 Hz bass to create 30–80 Hz mono weight. The harmonic
   generator drives its quadratic and cubic terms from a separate spectrum
   that falls to zero by 0.15 times the sample rate to limit aliasing.
4. Uniform partitioned stereo convolution runs as a 2×2 matrix on the GPU.
   Optional bypass loudness matching follows convolution. A linked
   lookahead limiter uses four phases with a 32-tap interpolator
   and 0.25 dB of margin below the selected ceiling. Bypass keeps the actual
   FFT, overlap-add, identity convolution and fixed delay, disabling gain
   changes and limiting.

## Optional preset import

Use a JSON path as `--preset` or `--switch`. Native presets are searched in
`~/.config/nap/presets/`, the legacy `~/.config/gpudap/presets/` directory,
`./presets/` and the embedded collection. XDG directory overrides are
respected. A preset can also reference WAV, IRS or SOFA files.

The optional EasyEffects importer reads an exported output JSON directly.
It maps supported controls to NAP's own processing stages. It never launches
plugins. Conversion can retain an external impulse path, so keep that file if
you use a custom convolver. The built-in presets require no external IR.

```bash
mkdir -p ~/.config/nap/presets
~/.local/bin/nap-harness --convert-ee /path/to/output.json -o ~/.config/nap/presets/imported.json
```

## Verification

For the standalone CPU renderer, run
`cargo test --release --locked -p nap-atmos` from the repository root.
The full desktop suite below needs Qt 6 and a working native CUDA device.

```bash
sudo pacman -S --needed jq dbus python python-numpy ffmpeg libpulse pipewire-pulse
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --release --locked
cargo test --workspace --release --locked -- --test-threads=1
QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software /usr/lib/qt6/bin/qmltestrunner -input nap-gui/tests
cargo test --release --locked -p nap-harness --bin nap-harness -- --ignored --test-threads=1
python tests/verify_deep.py
python tests/verify_modes.py
python tests/verify_hybrid.py
python tests/verify_apex.py
python tests/verify_apex.py --swept
python tests/verify_horizon.py
python tests/listen/build.py
NAP_TEST_ROUTER=1 pw-nap/tests/pipewire.sh
NAP_TEST_MODES=1 pw-nap/tests/pipewire.sh
NAP_TEST_SINK=1 NAP_QUANTUM=512 pw-nap/tests/pipewire.sh
NAP_QUANTUM=512 pw-nap/tests/pipewire.sh
```

The PipeWire tests start a private software graph. They check sink volume,
mute, stereo routing, preset changes, latency, bypass reconstruction and
xrun counters. See [verification results](VERIFICATION.md) for known limits.

## License and credits

NAP is licensed under the [GNU General Public License version 3](LICENSE)
(`GPL-3.0-only`). See [third-party credits](THIRD_PARTY.md) for the
KEMAR data notice and the origin of the embedded spatial response.
