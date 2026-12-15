#!/usr/bin/env python3
"""Measure NAP's kick/quiet-detail tradeoff. Requires CUDA, NumPy and ffmpeg.

Run python tests/verify_apex.py after cargo build --release --locked.
All input is synthetic. Comparisons cover NAP presets, not a phone renderer.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
FS = 48_000
CASES = [(hz, level) for hz in (57, 68, 79, 91, 115, 136) for level in (.48, .8)]
KICKS = [(hz, decay) for hz in (46, 61, 78, 96) for decay in (.05, .18, .45)]
TONES = (44, 66, 84, 108, 132)
REFERENCE = "samsung-music-tactile"
PILOTS = {"mid": 1677, "side": 3929}


def stimulus(swept=False):
    t = np.arange(FS) / FS

    def sine(hz):
        return np.sin(2 * np.pi * hz * t)

    # Constant quiet probes, 300 ms of centered bass with rounded 8 ms edges.
    mid = .018 * sine(PILOTS["mid"])
    side = .014 * sine(PILOTS["side"])
    env = np.sin(np.pi / 2 * np.clip(np.minimum(t - .35, .65 - t) / .008, 0, 1)) ** 2
    sections = []
    # An alternate set of pitched kicks drops 90 Hz toward the target
    # frequency. Vary the decay while keeping the peak fixed.
    u = np.clip(t - .35, 0, .31)
    rng = np.random.default_rng(65536)
    for hz, value in (KICKS if swept else CASES):
        if swept:
            drum = np.sin(2 * np.pi * (hz * u + 2.25 * (1 - np.exp(-u / .025))))
            drum += .15 * np.sin(4 * np.pi * hz * u) + .13 * np.sin(3 * np.pi * hz * u)
            drum += .055 * rng.normal(size=t.shape) * np.exp(-u / .003)
            drum *= np.clip(u / .001, 0, 1) * np.clip((.31 - u) / .03, 0, 1) * np.exp(-u / value)
            center = mid + .81 * drum / np.max(abs(drum))
        else:
            center = mid + value * env * sine(hz)
        sections.append(np.column_stack((center + side, center - side)))
    # Isolated, centered steady tones to measure gain and actual harmonics.
    fade = np.minimum(1, np.minimum(t, 1 - t) * 50)
    for level in (.06, .65):
        for hz in TONES:
            x = level * fade * sine(hz)
            sections.append(np.column_stack((x, x)))
    sections.append(np.zeros((FS, 2)))
    return np.vstack(sections).astype("<f4")


def db(x):
    return 20 * np.log10(np.maximum(x, 1e-10))


def rms(x):
    return np.mean(x * x, axis=-1) ** .5


def amplitude(x, hz):
    """Hann-weighted projection at an exact frequency, even between FFT bins."""
    n = x.shape[-1]
    w = np.hanning(n)
    kernel = w * np.exp(-2j * np.pi * hz * np.arange(n) / FS)
    return abs((x * kernel).sum(axis=-1)) * (2 / w.sum())


def residual(high, hz):
    """Energy unexplained by a steady fundamental and intentional octave.

    A least-squares fit also works for windows covering fractional periods.
    The remainder includes AM and oscillator drift as well as harmonics.
    """
    phase = 2 * np.pi * hz * np.arange(len(high)) / FS
    terms = [np.sin(phase), np.cos(phase)]
    if hz >= 60:
        terms.extend([np.sin(phase / 2), np.cos(phase / 2)])
    basis = np.column_stack(terms)
    fit = basis @ np.linalg.lstsq(basis, high, rcond=None)[0]
    return db(rms(high - fit) / rms(high))


def probe_metrics(wet, swept=False):
    stereo = wet.reshape(-1, FS, 2)
    mid = stereo.mean(axis=2)
    side = (stereo[:, :, 0] - stereo[:, :, 1]) / 2
    cases = KICKS if swept else CASES
    n = len(cases)
    frames = np.arange(150, 951, 10)
    samples = frames[:, None] * 48 + np.arange(-960, 960)  # centered 40 ms
    result = {}
    rows = [{} for _ in cases]
    for name, audio in (("mid", mid), ("side", side)):
        level = db(amplitude(audio[:n, samples], PILOTS[name]))
        base = np.median(level[:, frames <= 300], axis=1)
        change = level - base[:, None]
        active = change[:, (frames >= 350) & (frames <= 650)]
        dips = np.maximum(0, -active.min(axis=1))
        # Average absolute error also penalizes excessive gain compensation.
        result[name + "_pilot_dbfs"] = np.median(base)
        result[name + "_worst_dip_db"] = dips.max()
        result[name + "_mean_abs_change_db"] = np.mean(abs(active))
        result[name + "_recovery_error_db"] = abs(change[:, frames >= 700]).max()
        for row, dip in zip(rows, dips):
            row[name + "_dip_db"] = dip
    for (hz, value), x, row in zip(cases, mid, rows):
        row["decay_s" if swept else "amplitude"] = value
        row.update(hz=hz,
                   attack_dbfs=db(rms(x[350 * 48:430 * 48])),
                   sustained_dbfs=db(rms(x[460 * 48:610 * 48])))
    result["bursts"] = rows
    result["mean_attack_dbfs"] = np.mean([r["attack_dbfs"] for r in rows])
    result["mean_sustained_dbfs"] = np.mean([r["sustained_dbfs"] for r in rows])
    # The octave divider intentionally produces f/2. Exclude it from the
    # harmonic sum. This is a partial measure, not full THD+N.
    result["bass_gain_db"] = {}
    result["sub_relative_db"] = {}
    result["harmonics_2_9_dbc"] = {}
    result["residual_db"] = {}
    window = slice(350 * 48, 900 * 48)
    for i, hz in enumerate(TONES):
        low = mid[n + i, window]
        high = mid[n + len(TONES) + i, window]
        fundamental = amplitude(low, hz)
        result["bass_gain_db"][hz] = db(fundamental / .06)
        if hz >= 60:
            result["sub_relative_db"][hz] = db(amplitude(low, hz / 2) / fundamental)
        harm = np.linalg.norm([amplitude(high, hz * k) for k in range(2, 10)])
        result["harmonics_2_9_dbc"][hz] = db(harm / amplitude(high, hz))
        result["residual_db"][hz] = residual(high, hz)
    result["center_leak_db"] = db((rms(side[n:-1, window]) / rms(mid[n:-1, window])).max())
    result["tail_dbfs"] = db(rms(wet[-FS // 2:].ravel()))
    return result


def render(harness, work, preset, swept):
    src, dst = work / "probe.wav", work / f"{preset}.wav"
    path = ROOT / "presets" / f"{preset}.json"
    with dst.with_suffix(".log").open("w") as log:
        sp.run([harness, src, "--preset", path, "-o", dst], stdout=log, check=True)
    ff = ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-i", dst]
    pcm = sp.check_output(ff + ["-v", "error", "-f", "f32le", "-"])
    wet = np.frombuffer(pcm, dtype="<f4").reshape(-1, 2).astype(float)
    count = len(KICKS if swept else CASES)
    if len(wet) != FS * (count + 2 * len(TONES) + 1) or not np.isfinite(wet).all():
        raise ValueError(f"Invalid render for {preset}")
    data = probe_metrics(wet, swept)
    meter = sp.run(ff + ["-af", "ebur128=peak=true:framelog=verbose", "-f", "null", "-"],
                   capture_output=True, text=True, check=True).stderr
    data["true_peak_dbtp"] = float(re.search(r"Peak:\s+([\d.-]+) dBFS", meter)[1])
    data["integrated_lufs"] = float(re.search(r"I:\s+([\d.-]+) LUFS", meter)[1])
    return data


def compare(new, ref):
    delta = {k: new[k] - ref[k] for k in ref if np.isscalar(ref[k])}
    for key in ("bass_gain_db", "sub_relative_db", "harmonics_2_9_dbc", "residual_db"):
        delta[key] = {hz: new[key][hz] - v for hz, v in ref[key].items()}
    delta["worst_attack_loss_db"] = max(
        b["attack_dbfs"] - a["attack_dbfs"] for a, b in zip(new["bursts"], ref["bursts"]))
    return delta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--harness", type=Path, default=ROOT / "target/release/nap-harness")
    parser.add_argument("--out", type=Path, default=ROOT / "bench/apex-test")
    parser.add_argument("--baseline-only", action="store_true")
    parser.add_argument("--swept", action="store_true", help="use pitched kicks instead of bass bursts")
    args = parser.parse_args()
    work = args.out.resolve()
    if args.swept:
        work /= "swept"
    work.mkdir(parents=True, exist_ok=True)
    sp.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(FS), "-ac", "2",
            "-i", "-", "-c:a", "pcm_f32le", work / "probe.wav"],
           input=stimulus(args.swept).tobytes(), check=True)
    presets = [REFERENCE, "dap-music"]
    if not args.baseline_only:
        presets.append("apex")
    metrics = {p: render(args.harness.resolve(), work, p, args.swept) for p in presets}
    report = {"metrics": metrics, "delta_vs_hybrid": {
        p: compare(metrics[p], metrics[REFERENCE]) for p in presets[1:]}}
    for preset, row in metrics.items():
        print(preset)
        for k, v in row.items():
            if k != "bursts":
                print(f"  {k}: {v:.3f}" if np.isscalar(v) else
                      f"  {k}: " + ", ".join(f"{f} Hz {a:.2f}" for f, a in v.items()))
    checks = {}
    if not args.baseline_only:
        a = metrics["apex"]
        d = report["delta_vs_hybrid"]["apex"]
        checks = {
            "center retained": a["center_leak_db"] < -60,
            "peak controlled": a["true_peak_dbtp"] <= -1.,
            "silent tail": a["tail_dbfs"] < -80,
            "similar loudness": abs(d["integrated_lufs"]) <= 1.5,
            "similar low-level bass": max(map(abs, d["bass_gain_db"].values())) <= 1.,
            "similar subharmonic": max(map(abs, d["sub_relative_db"].values())) <= 1.,
            "kick retained": d["mean_attack_dbfs"] >= -1.5,
            "stable held notes": max(d["residual_db"].values()) <= 2.,
            "worst harmonic sum within 1 dB of reference or lower": (
                max(a["harmonics_2_9_dbc"].values())
                <= max(metrics[REFERENCE]["harmonics_2_9_dbc"].values()) + 1),
        }
        for ch in PILOTS:
            checks[ch + " quieter parts retained"] = abs(d[ch + "_pilot_dbfs"]) <= 1.
            checks[ch + " less ducking"] = d[ch + "_worst_dip_db"] < 0.
            checks[ch + " improved stability"] = d[ch + "_mean_abs_change_db"] < 0.
            checks[ch + " recovered after 50 ms"] = a[ch + "_recovery_error_db"] < .5
        report["checks"] = {name: bool(ok) for name, ok in checks.items()}
    (work / "metrics.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    for name, passed in checks.items():
        print("PASS" if passed else "FAIL", name)
    if not all(checks.values()):
        raise SystemExit("Check failed. See metrics.json for detailed changes.")


if __name__ == "__main__":
    main()
