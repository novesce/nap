#!/usr/bin/env python3
"""Offline regression for Samsung Music + Tactile. Requires NumPy, ffmpeg and CUDA.

Run python tests/verify_hybrid.py after cargo build --release --locked.
Writes only synthetic audio, logs and metrics. Never opens a playback device.
"""

import argparse
import json
import re
import subprocess
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
RATE = 48_000
BASS = (40, 63, 73, 100, 120)
HYBRID = "samsung-music-tactile"
PRESETS = ("tactile-spatial-balanced", "dap-music", HYBRID)


def stimulus():
    # 0..6 s. Low-level, centered probes avoid the final limiter.
    t = np.arange(RATE) / RATE
    fade = np.minimum(1, np.minimum(t, 1 - t) * 50)

    def sin(hz):
        return np.sin(2 * np.pi * hz * t)

    parts = [np.repeat((0.06 * fade * sin(hz))[:, None], 2, axis=1)
             for hz in (*BASS, 1000)]
    # 6..7 s. Simultaneous mid and side components in bass and treble.
    mid = 0.04 * (sin(73) + sin(1500))
    side = 0.035 * (sin(63) + sin(2800))
    parts.append(fade[:, None] * np.column_stack((mid + side, mid - side)))
    # 7..15 s. Matched RMS, opposing tilts with many tones per analysis band.
    rng = np.random.default_rng(431)
    hz = np.arange(RATE // 2 + 1)
    phase = np.exp(1j * rng.uniform(0, 2 * np.pi, hz.size))
    for tilt in (-0.4, 0.4):
        power = (np.maximum(hz, 1) / 1600) ** (tilt - 0.5)
        power[(hz < 250) | (hz > 14_000)] = 0
        noise = np.fft.irfft(phase * power)
        noise = np.tile(noise * (0.065 / rms(noise)), 4)
        noise[:RATE // 2] *= fade[:RATE // 2]
        noise[-RATE // 2:] *= fade[-RATE // 2:]
        parts.append(np.repeat(noise[:, None], 2, axis=1))
    # 15..17 s. Kick/thump stress at high level. Then a full second of silence.
    kick = np.exp(-10 * (t % 0.25)) * sin(72)
    loud = fade * (0.66 * kick + 0.19 * sin(94) + 0.12 * sin(2813))
    parts.extend([np.column_stack((loud, loud))] * 2)
    # Center and stereo detail at a fixed level, with and without a loud bass line.
    # Measure the same frequencies across both windows to quantify gain ducking.
    center, edge = 0.012 * sin(1553), 0.009 * sin(4727)
    for bass in (0, 0.42):
        main = center + bass * sin(73)
        parts.append(fade[:, None] * np.column_stack((main + edge, main - edge)))
    parts.append(np.zeros((RATE, 2)))
    return np.vstack(parts)


def rms(x):
    return np.sqrt(np.mean(np.square(x)))


def db(ratio):
    return float(20 * np.log10(max(ratio, 1e-12)))


def spectrum(x):
    return np.abs(np.fft.rfft(x * np.hanning(len(x))))


def tone(x, hz):
    window = np.hanning(len(x))
    return abs(np.sum(x * window * np.exp(2j * np.pi * hz * np.arange(len(x)) / RATE)))


def tilt(x):
    spec = spectrum(x)
    return db(rms(spec[3000:11000]) / rms(spec[350:1500]))


def summarize(signal, dry):
    mid = signal.mean(axis=1)
    side = (signal[:, 0] - signal[:, 1]) / 2
    gains, sub = {}, {}
    for i, hz in enumerate(BASS):
        window = slice(i * RATE + RATE // 3, i * RATE + 5 * RATE // 6)
        fundamental = tone(mid[window], hz)
        gains[hz] = db(fundamental / tone(dry[window, 0], hz))
        if hz >= 60:
            sub[hz] = db(tone(mid[window], hz / 2) / fundamental)
    stereo = slice(6 * RATE, 7 * RATE)
    m, s = spectrum(mid[stereo]), spectrum(side[stereo])
    def change(x, f):
        quiet = x[17*RATE+RATE//3:18*RATE-RATE//12]
        loud = x[18*RATE+RATE//3:19*RATE-RATE//12]
        return db(tone(loud,f) / tone(quiet,f))
    return {
        "center_change_with_bass_db": change(mid,1553),
        "side_change_with_bass_db": change(side,4727),
        "bass_gain_db": gains,
        "suboctave_to_fundamental_db": sub,
        "center_leak_db": db(rms(side[RATE:6 * RATE]) / rms(mid[RATE:6 * RATE])),
        "bass_side_to_mid_db": db(s[63] / m[73]),
        "treble_side_to_mid_db": db(s[2800] / m[1500]),
        "dark_tilt_db": tilt(mid[10 * RATE:11 * RATE]),
        "bright_tilt_db": tilt(mid[14 * RATE:15 * RATE]),
        "sample_peak_dbfs": db(np.max(np.abs(signal))),
        "tail_dbfs": db(rms(signal[-RATE // 2:])),
    }


def render(work, harness, preset, dry):
    path = work / (preset.stem + ".wav")
    text = subprocess.check_output([harness, work / "probe.wav", "--preset", preset,
                                    "-o", path], text=True)
    path.with_suffix(".log").write_text(text)
    # Independent decode and BS.1770 measurements on the saved file.
    ff = ["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-i", path]
    raw = subprocess.check_output(ff + ["-v", "error", "-f", "f32le", "-"])
    signal = np.frombuffer(raw, dtype="<f4").reshape(-1, 2).astype(float)
    if signal.shape != dry.shape or not np.isfinite(signal).all():
        raise ValueError(f"invalid rendered audio from {preset}")
    metrics = summarize(signal, dry)
    meter = subprocess.run(ff + ["-af", "ebur128=peak=true:framelog=verbose",
                                 "-f", "null", "-"], capture_output=True, text=True, check=True)
    metrics["integrated_lufs"] = float(re.search(r"I:\s+([\d.-]+) LUFS", meter.stderr)[1])
    metrics["true_peak_dbtp"] = float(re.search(r"Peak:\s+([\d.-]+) dBFS", meter.stderr)[1])
    return metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "bench/hybrid-test")
    parser.add_argument("--harness", type=Path, default=ROOT / "target/release/nap-harness")
    parser.add_argument("--preset", type=Path, help="Optional installed hybrid JSON for comparison")
    args = parser.parse_args()
    work = args.out.resolve()
    work.mkdir(parents=True, exist_ok=True)
    dry = stimulus()
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(RATE),
                    "-ac", "2", "-i", "-", "-c:a", "pcm_f32le", work / "probe.wav"],
                   input=dry.astype("<f4").tobytes(), check=True)
    paths = [ROOT / "presets" / (name + ".json") for name in PRESETS]
    if args.preset:
        paths[-1] = args.preset.resolve()
    control = json.loads(paths[-1].read_text())
    if control["music_eq"] <= 0:
        raise ValueError("hybrid adaptation is disabled")
    control["music_eq"] = 0
    paths.append(work / "control.json")
    paths[-1].write_text(json.dumps(control))
    stats = {p.stem: render(work, args.harness.resolve(), p, dry) for p in paths}
    h, tactile, control = (stats[name] for name in (paths[2].stem, PRESETS[0], "control"))
    delta = max(abs(h["bass_gain_db"][f] - tactile["bass_gain_db"][f]) for f in BASS)
    sub = "suboctave_to_fundamental_db"
    sub_delta = max(abs(h[sub][f] - tactile[sub][f]) for f in h[sub])
    dark = h["dark_tilt_db"] - control["dark_tilt_db"]
    bright = h["bright_tilt_db"] - control["bright_tilt_db"]
    checks = {
        "quiet centered and stereo tones survive strong bass": all(
            abs(h[channel+"_change_with_bass_db"]) <= 1.0 for channel in ("center","side")),
        "bass within 1 dB of tactile": delta <= 1,
        "suboctave within 1 dB of tactile": sub_delta <= 1,
        "mono retained": h["center_leak_db"] < -60,
        "low side attenuated": h["bass_side_to_mid_db"] < -30,
        "treble side signal retained": -15 < h["treble_side_to_mid_db"] < 10,
        "tilt response changes with content": dark - bright > 0.1,
        "true peak <= -1 dBTP": h["true_peak_dbtp"] <= -1,
        "loudness within 2 LU of tactile": abs(h["integrated_lufs"] - tactile["integrated_lufs"]) < 2,
        "tail decays": h["tail_dbfs"] < -80,
    }
    result = dict(metrics=stats, max_bass_delta_db=delta, max_sub_delta_db=sub_delta,
                  dark_delta_db=dark, bright_delta_db=bright, checks=checks)
    output = json.dumps(result, indent=2, allow_nan=False)
    (work / "metrics.json").write_text(output + "\n")
    print(output)
    if not all(checks.values()):
        raise SystemExit("Check failed. Inspect metrics.json.")


if __name__ == "__main__":
    main()
