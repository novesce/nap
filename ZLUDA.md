# Experimental AMD GPU processing through ZLUDA

NAP defaults to native NVIDIA CUDA. On Linux, you can opt into an AMD GPU
through ZLUDA for `pw-nap`, `nap-tune` and `nap-harness`. An AMD Radeon 780M passed the
[offline and private PipeWire checks](VERIFICATION.md#apex-clarity-deep-and-gpu-backends)
using ZLUDA v7-preview.25 on CachyOS. Test your own driver and GPU
before enabling desktop routing. Results on this laptop do not establish
compatibility with other GPUs or runtimes.

## Requirements

1. Check AMD's [ROCm compatibility matrix](https://rocm.docs.amd.com/en/latest/compatibility/compatibility-matrix.html)
   for your GPU, OS and ROCm release. An integrated GPU that drives your
   desktop may lack the compute support required by HIP or hipFFT.
2. Install a matching AMD compute stack, including the HIP runtime and
   hipFFT. On Arch, the relevant packages are
   [hip-runtime-amd](https://archlinux.org/packages/extra/x86_64/hip-runtime-amd/),
   [hipfft](https://archlinux.org/packages/extra/x86_64/hipfft/) and
   [rocminfo](https://archlinux.org/packages/extra/x86_64/rocminfo/).
   Run `rocminfo` as your normal user and confirm it lists your GPU.
3. Extract a trusted [ZLUDA Linux release](https://github.com/vosen/ZLUDA/releases)
   into a private directory. Keep the archive's symlinks intact. Both
   `libcuda.so` and `libcufft.so` must resolve inside that directory.
   Keep system CUDA libraries and global loader settings unchanged.
4. Follow [NAP's build instructions](README.md). Run `./install.sh --gui`
   to install the desktop app and service without enabling playback.
   Compiling from source still
   requires the CUDA toolkit's `nvcc` to emit PTX. The NVIDIA driver check
   applies only to native CUDA. The binaries resolve the driver and FFT
   libraries when a GPU command runs.

On Arch or CachyOS, install the AMD runtime packages with

```bash
sudo pacman -S --needed hip-runtime-amd hipfft rocminfo
rocminfo
```

Extract the Linux archive into `~/.local/opt/` so that
`~/.local/opt/zluda/libcuda.so` and `~/.local/opt/zluda/libcufft.so`
exist. The tested archive is available from the
[v7-preview.25 release](https://github.com/vosen/ZLUDA/releases/tag/v7-preview.25).
Verify the archive against the release digest before using it. If your
distribution keeps ROCm libraries outside the default dynamic linker
search path, ensure both `libamdhip64.so` and `libhipfft.so` are discoverable
by the user service and GUI.

## Test before enabling desktop playback

Adjust `zluda` to the absolute directory containing both libraries.
The probe exercises both GPU graphs with separate left and right impulses.
It plays no sound and opens no PipeWire connection.

```bash
zluda="$HOME/.local/opt/zluda"
NAP_ZLUDA_DIR="$zluda" ~/.local/bin/pw-nap --check-gpu
```

Look for `PASS` and your GPU name ending in `[ZLUDA]`. The test checks
frame alignment and sample values within 0.0001 at 48 kHz and FFT 2048.
It cannot establish sustained real-time performance. For a longer check,
render a test track and inspect the hop timing and missed deadlines.

```bash
bench=$(mktemp -d)
~/.local/bin/nap-harness --generate -o "$bench/dry.wav"
NAP_ZLUDA_DIR="$zluda" ~/.local/bin/nap-harness "$bench/dry.wav" \
    --preset apex-clarity-deep -o "$bench/deep.wav"
NAP_ZLUDA_DIR="$zluda" ~/.local/bin/nap-tune \
    --preset apex-clarity-deep --profile headphones
```

From the NAP source tree, run the [private PipeWire tests](pw-nap/tests/pipewire.sh)
with the dependencies listed in that script. These create a separate
software-only audio session and use the selected GPU.

```bash
NAP_ZLUDA_DIR="$zluda" NAP_TEST_SINK=1 NAP_QUANTUM=512 pw-nap/tests/pipewire.sh
NAP_ZLUDA_DIR="$zluda" NAP_TEST_ROUTER=1 pw-nap/tests/pipewire.sh
```

## Use the desktop service and GUI

For fixed AMD processing, create `~/.config/nap` if needed. Add one line to
`~/.config/nap/gpu.conf` (or `$XDG_CONFIG_HOME/nap/gpu.conf`), replacing
the example with the full path. Use a literal path without shell variables.

```ini
NAP_ZLUDA_DIR=/home/yourname/.local/opt/zluda
```

Start or restart the user service and reopen NAP's GUI. The GUI uses this setting
for tuning. Standalone terminal commands take the environment variable
shown above. Older installations may use `pw-gpudap.service`.

```bash
systemctl --user restart pw-nap.service
~/.local/bin/pw-nap --status
```

With an active output, look for `backend=zluda` in the status. To switch
to fixed NVIDIA processing, choose **NVIDIA · CUDA** in NAP or remove both
ZLUDA directory settings from `gpu.conf` and restart the service. Unset
both settings for native terminal commands. On a machine without native
CUDA, stop the service to use normal desktop playback.

## Automatic GPU switching

On a laptop with both GPUs, use these lines in `gpu.conf` after testing
each GPU. Remove any active `NAP_ZLUDA_DIR` line, even an empty one.

```ini
NAP_AC_ONLINE=/sys/class/power_supply/AC/online
NAP_BATTERY_ZLUDA_DIR=/home/yourname/.local/opt/zluda
NAP_NVIDIA_PCI=0000:01:00.0
```

Substitute your mains adapter's `online` file, absolute ZLUDA directory
and CUDA device 0's PCI address for [driver fault detection](README.md#optional-nvidia-laptop-protection).
Restart the service as above and reopen the GUI. **Processing GPU** now
offers **Automatic** and `pw-nap --status` shows `auto=1` when enabled.

NAP checks power every 100 ms on the control thread. It uses NVIDIA on AC
(`1`) and AMD on battery (`0`) or if the file becomes unreadable. When AC
returns, it waits for three stable seconds before switching back. Detected
NVIDIA loss keeps the session on AMD even on AC (`nvidia_lost=1`).
On unplug or NVIDIA loss, NAP keeps the PipeWire output open. A short
[crossfade](README.md#latency) brings in delay-matched unprocessed audio
while AMD starts. NAP fades into the new processed signal over 20 ms.

The private PipeWire tests simulate power changes and NVIDIA loss.
Use `battery` for AMD alone or `1` to test both GPUs while plugged in.

```bash
NAP_BATTERY_ZLUDA_DIR="$zluda" NAP_TEST_HYBRID=battery pw-nap/tests/pipewire.sh
NAP_BATTERY_ZLUDA_DIR="$zluda" NAP_TEST_HYBRID=1 pw-nap/tests/pipewire.sh
```

## What the compatibility checks cover

NAP applies the [upstream Linux library search order](https://github.com/vosen/ZLUDA/blob/v7-preview.25/docs/src/quick_start.md#linux)
only to the selected process. If necessary it re-executes itself with the
private directory first. It compares bound driver and FFT symbol addresses
against those files and checks the [device-name suffix](https://github.com/vosen/ZLUDA/blob/v7-preview.25/zluda_common/src/constants.rs).
In fixed AMD mode a failed check returns an error without switching GPUs.

The source reviewed for this implementation was [v7-preview.25](https://github.com/vosen/ZLUDA/releases/tag/v7-preview.25).
Its [FFT wrapper](https://github.com/vosen/ZLUDA/blob/v7-preview.25/zluda_fft/src/lib.rs)
includes NAP's 1D plans, stream selection and real/complex transforms.
The [driver](https://github.com/vosen/ZLUDA/blob/v7-preview.25/zluda/src/lib.rs)
and [HIP graph implementation](https://github.com/vosen/ZLUDA/blob/v7-preview.25/zluda/src/impl/graph.rs)
provide capture, instantiation and launch. NAP primes hipFFT before capture
and skips the optional `cuGraphUpload` call missing from this version.
It clears DSP history after priming so that the sub-octave oscillator
starts in the same phase as the native backend.
PTX translation, graph replay and timing events must still work. A live
ZLUDA filter repeats the stereo probe at its selected format before
connecting to PipeWire.

The [CPU-only commands](pw-nap/tests/control.rs) `--list-presets`, `--status`
and `--switch` never initialize the GPU. The latter two contact an already
running filter through its control socket.

Native NVIDIA testing covered both graphs, allocation-free steady state,
an offline 30-second render and tuning. [Failure-path tests](nap-harness/tests/backend.rs)
check relative paths, missing files, symlinks outside the private directory
and invalid objects. To run the optional sub-bass phase regression on a
machine with both GPUs, use the following command from the repository root.

```bash
NAP_TEST_ZLUDA_DIR="$HOME/.local/opt/zluda" cargo test --locked --release -p nap-harness --test backend -- --ignored
```
