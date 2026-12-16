#!/usr/bin/env python3
"""Check Apex Horizon against bypass at actual output level on the GPU.

Build nap-harness in release mode first. Requires NumPy and FFmpeg.
No system audio, network, or private recordings are used.
"""

import json
from pathlib import Path
import subprocess as sp
from tempfile import TemporaryDirectory

import numpy as np


ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT / "target/release/nap-harness"
# Stress the meter with the same notes and timing but different tonal balances.
# Curves are deliberately exaggerated, especially in the lower midrange.
MIXES = {
    "original": [],
    "warm": [(0, -10), (90, -12), (190, 10), (305, 12), (500, -6), (800, -12), (16000, -8)],
    "bright": [(0, -18), (900, -14), (3000, 0), (15000, 9)],
    "bass": [(0, 12), (100, 10), (200, -6), (3000, -6), (16000, 0)],
    "mixed": [(0, 0), (120, 0), (200, 8), (320, 6), (500, -4), (3000, 5), (15000, 9)],
    "midrange": [(0, -20), (150, -18), (260, 7), (450, 1), (1200, 0), (3500, 6), (4800, 7), (16000, 1)],
}


def variant(source, curve, target):
    # Match the harness music interval while retaining all sync and stress tests.
    audio = source.copy()
    music = audio[72000:648000]
    frequency = np.fft.rfftfreq(len(music), 1 / 48000)
    gain = 10 ** (np.interp(frequency, *zip(*curve)) / 20)
    music[:] = np.fft.irfft(np.fft.rfft(music, axis=0) * gain[:, None], axis=0)
    music *= 0.52 / np.max(np.abs(music))
    sp.run(["ffmpeg", "-v", "error", "-f", "f32le", "-ar", "48000", "-ac", "2",
            "-i", "-", "-c:a", "pcm_f32le", target],
           input=audio.astype("<f4").tobytes(), check=True)


def check(folder):
    probe = folder / "probe.wav"
    sp.run([HARNESS, "--generate-probe", "-o", probe], check=True)
    raw = sp.check_output(["ffmpeg", "-v", "error", "-i", probe, "-f", "f32le", "-"])
    samples = np.frombuffer(raw, dtype="<f4").reshape(-1, 2).astype(float)
    for name, curve in MIXES.items():
        path = probe
        if curve:
            path = folder / (name + ".wav")
            variant(samples, curve, path)
        result = json.loads(sp.check_output([
            HARNESS, path, "--preset", ROOT / "presets/apex-horizon.json",
            "--reference", path, "--probe", "--json", "-o", folder / (name + "-out.wav")
        ]))
        wet, dry = result["nap"], result["reference"]
        delta = wet["lufs"] - dry["lufs"]
        peak = wet["true_peak_dbtp"]
        print(f"{name:10}  dry {dry['lufs']:6.2f}  Horizon {wet['lufs']:6.2f} LUFS"
              f"  difference {delta:+.2f} LU  peak {peak:.2f} dBTP", flush=True)
        assert abs(delta) < 1.15 and peak <= -1, (name, delta, peak)
        if not curve:
            bands = result["bands_hz"]
            assert bands["30-80"]["absolute_db"] > -0.2
            assert bands["1000-4000"]["absolute_db"] > -0.5
            assert bands["1000-4000"]["side_mid_delta_db"] > 3
            assert wet["worst_center_dip_db"] < 0.05


if __name__ == "__main__":
    with TemporaryDirectory() as directory:
        check(Path(directory))
