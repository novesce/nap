# NAP — Novesce Audio Processor

NAP is a standalone stereo audio processor for Linux and NVIDIA GPUs.
Use **pw-nap** for live PipeWire playback or **nap-harness** to render
WAV and FLAC files and compare the processed signal with the original.

Both tools include seven presets, a 40-band adaptive equalizer, sub-octave
synthesis, transient shaping, stereo convolution and a true-peak limiter.
The Tactile Spatial impulse is built in. **You can build and run NAP without
Swift Audio or EasyEffects.**

[Installation](#install-on-arch-or-cachyos) · [Presets](#presets) · [Latency](#latency) · [Test results](VERIFICATION.md) · [GPLv3](LICENSE)

## Install on Arch or CachyOS

You need a working NVIDIA driver with CUDA 13 support, a GPU that can run
`compute_75` PTX and a current Rust toolchain. If you already use rustup,
omit `rust` from the package command. Run the installer as your normal user.

```bash
sudo pacman -S --needed git base-devel rust pkgconf clang-libs cuda libmysofa libpipewire pipewire wireplumber
git clone https://github.com/novesce/nap.git
cd nap
export CUDA_PATH=/opt/cuda
export PATH="$CUDA_PATH/bin:$PATH"
nvidia-smi
nvcc --version
./install.sh
```

The installer builds the release binaries with the locked dependencies
and installs them under `~/.local/bin`. To build only, run
`cargo build --release --locked`. Set `NVCC` to an absolute path if needed.
The Rust engine uses the CUDA driver, cuFFT and libmysofa. The DSP runs on
the GPU. Python is only needed for the optional headphone router and some tests.

### Automatic Bluetooth headphone routing

For a PipeWire desktop with WirePlumber, pipewire-pulse and systemd user
services, select your physical stereo Bluetooth headphones as the default
output first. Run these commands after installation.

```bash
sudo pacman -S --needed python pipewire-pulse libpulse
./install.sh --no-build --headphones
~/.local/bin/pw-nap --status
```

The [router](desktop/nap-headphones) starts at login. When the configured
headphones connect, it links **NAP Headphones** to the CUDA filter and both
outputs to the device. It releases the filter when they disconnect. It
leaves other physical outputs alone. Use a single automatic playback
processor to avoid processing the same stream twice.

Connection settings live in `~/.config/nap/headphones.conf`. To start with
Apex on every connection, set `NAP_PRESET=apex` in that file, keep your
device line and run `systemctl --user restart pw-nap.service`. A live switch
lasts until the next connection or service restart.

```bash
~/.local/bin/pw-nap --switch tactile-spatial-balanced
~/.local/bin/pw-nap --switch samsung-music-tactile
~/.local/bin/pw-nap --switch apex
systemctl --user status pw-nap.service
```

To return to direct playback, run `systemctl --user stop pw-nap.service`.
Use `disable --now` in place of `stop` to disable login startup too. To
restore the service, use `systemctl --user enable --now pw-nap.service`.
Upgrades from gpudap that already use `pw-gpudap.service` retain that unit
name. The internal PipeWire node IDs and control socket also remain stable
so saved routes and existing controllers keep working.

If sound goes silent, check headphone volume and test direct playback.
If direct playback is silent too, pause playback and temporarily select
the SBC profile in your sound settings before returning to AAC. Check the
volume before resuming. GPU counters cannot confirm Bluetooth delivery.

## Presets

| ID | Tuning |
|---|---|
| [`apex`](presets/apex.json) | Music + Tactile Spatial with steadier quiet parts during heavy bass and selective stereo lift. |
| `samsung-music-tactile` | Music-inspired adaptive EQ, strong bass and the built-in spatial response. Headphone service default. |
| `tactile-spatial-balanced` | Focused bass, transient shaping and lightweight stereo cues. Standalone CLI default. |
| `dap-music` | Gentle bass shelf with modest stereo widening. |
| `dap-dynamic` | Stronger leveling and attack, with a wider stereo image. |
| `rich-spatial` | Wider stereo presentation and room reflections. |
| `bypass` | Direct comparison at the same processing delay. |

## NAP Apex

Apex keeps the bass EQ, sub-octave synthesis and headphone response of
Samsung Music + Tactile Spatial. It trades a little attack on loud kicks
for less of a dip in quiet parts of the mix. Three optional CUDA controls
accept values from 0 to 1 and default to zero in other presets.

* `bass_headroom` estimates the centered bass peak after EQ and compression.
  When that peak approaches the limiter ceiling, NAP reduces bass below
  300 Hz first. The estimate reuses the existing analysis window and adds
  no buffering. It turns off when FFT bin spacing exceeds 95 Hz.
* `eq_persistence` gives sustained sounds more influence over the adaptive
  Music EQ so a short percussion hit has less effect on the following notes.
* `spatial_detail` lifts a quiet stereo difference when a stronger centered
  part shares its frequency. The lift fades out at the low and high ends
  and leaves the center signal alone.

Try the [blind listening test](tests/listen/README.md) with the included
groove or a clip of your own. Apex, the original hybrid and `dap-music` are
all NAP presets. The [measurements](VERIFICATION.md#nap-apex) compare their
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

The callback copies only stereo frames through two bounded lock-free SPSC
queues. A dedicated worker executes the GPU stream. A missed deadline yields
time-aligned dry audio and increments the counters. Check `--status` and
`pw-top` under your actual GPU load. The worker requests Linux round-robin
priority 1 and falls back to regular scheduling if denied. Use
`--worker-priority 0` to disable the request. Match the graph rate at startup.
The filter stops if the running graph changes sample rate.

## Latency

For FFT length N, the hop H is N/4. Choose a power of two from 256 to 8192.
The engine's delay is 3H + 64 frames. PipeWire adds one hop for alignment
and C cycles of the negotiated graph quantum Q. The filter advertises
N + 64 + C × Q frames using SPA latency parameters. By default it requests
the larger of H and 128. A request of at least two hops uses C = 1.
Smaller requests use C = 2 to allow for worker scheduling. PipeWire may
negotiate a different Q. Read the actual delay from `--status`.

| FFT | Hop | Requested and actual Q | C | Bin spacing at 48 kHz | Engine delay | Filter delay |
|---:|---:|---:|---:|---:|---:|---:|
| 256 | 64 | 128 | 1 | 187.5 Hz | 5.33 ms | 9.33 ms |
| 256 | 64 | 64 | 2 | 187.5 Hz | 5.33 ms | 9.33 ms |
| 256 | 64 | 256 | 1 | 187.5 Hz | 5.33 ms | 12.00 ms |
| 2048 (default) | 512 | 512 | 2 | 23.44 Hz | 33.33 ms | 65.33 ms |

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
   A linked lookahead limiter uses four phases with a 32-tap interpolator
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

Run from the repository root on a machine with a CUDA device.

```bash
sudo pacman -S --needed jq dbus python python-numpy ffmpeg libpulse pipewire-pulse
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
cargo test --release --locked
python tests/verify_hybrid.py
python tests/verify_apex.py
python tests/verify_apex.py --swept
python tests/listen/build.py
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
