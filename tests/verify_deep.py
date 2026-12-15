#!/usr/bin/env python3
"""Compare Apex Clarity Deep with its original tuning on a synthetic stereo mix.

Run python tests/verify_deep.py after cargo build --release --locked.
Requires NumPy, FFmpeg and a working NAP GPU. No playback or device capture.
Side/mid measures the relative energy of stereo information, not localization.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp

import numpy as np

from verify_apex import FS, ROOT, amplitude, db, rms

NOTES = (31., 35., 39., 43.)
LEVELS = {"quiet": .52, "full": 1.20}
HITS = (.52, 1.52)
BAR = 2 * FS


def stimulus():
    """A mono intro, four bars at two levels, an anti-phase tone and silence."""
    t = np.arange(BAR) / FS
    fade = np.clip(np.minimum(t, 2 - t) / .06, 0, 1)

    def tone(hz):
        return np.sin(2 * np.pi * hz * t)

    mono = (.07 * tone(84) + .012 * tone(1250)) * fade
    parts = [np.column_stack((mono, mono))]
    for level in LEVELS.values():
        for i, note in enumerate(NOTES):
            # Steady pitched lines, softer stereo harmony and a moving kick.
            # The two melody registers occupy different parts of the speech band.
            bass = .20 * tone(note) + .027 * tone(2 * note) + .018 * tone(3 * note)
            lead = .023 * tone(note * 16) + .018 * tone(note * 40) + .008 * tone(note * 72)
            # Two different panned lines. Keep them in phase across channels.
            left = .015 * tone(note * 19) + .008 * tone(note * 38) + .005 * tone(note * 76)
            right = .014 * tone(note * 24) + .008 * tone(note * 48) + .004 * tone(note * 90)
            for hit in HITS:
                u = np.maximum(t - hit, 0.)
                env = np.minimum(1., u / .001) * np.exp(-u / .093)
                phase = (64 + 6 * i) * u + 1.8 * (1 - np.exp(-u / .021))
                bass += .51 * env * np.sin(2 * np.pi * phase)
            center = bass + lead
            stereo = np.column_stack((center + left + .2 * right, center + right + .2 * left))
            parts.append(level * fade[:, None] * stereo)
    side = .04 * tone(2100) * fade
    parts.append(np.column_stack((side, -side)))
    parts.append(np.zeros((FS, 2)))
    return np.vstack(parts).astype("<f4")


def meter(x):
    """Measure the saved signal independently, without modifying it."""
    log = sp.run(["ffmpeg", "-nostdin", "-v", "info", "-f", "f32le", "-ar", str(FS),
                  "-ac", "2", "-i", "-", "-af", "ebur128=peak=true:framelog=verbose", "-f", "null", "-"],
                 input=x.astype("<f4").tobytes(), capture_output=True, check=True).stderr
    return (float(re.search(rb"I:\s+([\d.-]+) LUFS", log)[1]),
            float(re.search(rb"Peak:\s+([\d.-]+) dBFS", log)[1]))


def measure(x):
    # Keep bass and kick at absolute playback gain. Only normalize midrange
    # measurements by integrated loudness when comparing the two presets.
    lufs, peak = meter(x)
    center = x.mean(axis=1)
    side = (x[:, 0] - x[:, 1]) / 2
    intro = slice(FS // 2, FS * 3 // 2)
    anti = slice(-FS * 5 // 2, -FS * 3 // 2)
    result = dict(integrated_lufs=lufs, true_peak_dbtp=peak,
                  mono_leak_db=db(rms(side[intro]) / rms(center[intro])),
                  # Separate leakage at the injected frequency from even
                  # harmonics created by nonlinear processing in both channels.
                  side_leak_db=db(amplitude(center[anti], 2100) / amplitude(side[anti], 2100)),
                  side_residual_db=db(rms(center[anti]) / rms(side[anti])),
                  octave_42hz_dbfs=db(amplitude(center[intro], 42)),
                  tail_dbfs=db(rms(x[-FS // 2:].ravel())))
    # Taper the bass passband to keep the sustained sub and lead out of
    # the 80 ms kick window. The filter is only for measurement.
    freq = np.fft.rfftfreq(len(center), 1 / FS)
    mask = np.interp(freq, [43, 55, 160, 190], [0, 1, 1, 0])
    kick = np.fft.irfft(np.fft.rfft(center) * mask)
    for group, name in enumerate(LEVELS):
        start = (1 + group * len(NOTES)) * BAR
        segment = slice(start, start + len(NOTES) * BAR)
        mid = center[segment].reshape(-1, BAR)
        sub = [db(amplitude(row[FS // 10:FS // 2], hz)) for row, hz in zip(mid, NOTES)]
        attacks = []
        for i in range(len(NOTES)):
            for hit in HITS:
                at = start + i * BAR + round(hit * FS)
                attacks.append(db(rms(kick[at:at + round(.08 * FS)])))
        # Each full bar fades at both ends. L/R sum and difference are
        # analyzed separately so deep mono bass cannot mask stereo changes.
        bands = np.fft.rfft(np.stack((mid, side[segment].reshape(-1, BAR)))) / BAR
        freq = np.fft.rfftfreq(BAR, 1 / FS)
        power = (2 * abs(bands)**2).mean(axis=1)
        c, s = power[:, (freq >= 350) & (freq < 4000)].sum(axis=1)
        level, _ = meter(x[segment])
        result[name] = dict(integrated_lufs=level, sub_dbfs=np.mean(sub),
                            kick_dbfs=np.mean(attacks), midrange_dbfs=db(np.sqrt(c + s)),
                            center_dbfs=db(np.sqrt(c)), side_mid_db=db(np.sqrt(s / c)),
                            mono_fold_db=db(np.sqrt(c / (c + s))))
    return result


def render(harness, work, preset, name, shape):
    path = work / f"{name}.wav"
    with path.with_suffix(".log").open("w") as log:
        sp.run([harness, work / "probe.wav", "--preset", preset, "-o", path], stdout=log, check=True)
    raw = sp.check_output(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-f", "f32le", "-"])
    audio = np.frombuffer(raw, dtype="<f4").reshape(-1, 2).astype(float)
    if audio.shape != shape or not np.isfinite(audio).all():
        raise ValueError(f"Invalid render for {name}")
    return measure(audio)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "bench/deep-test")
    parser.add_argument("--harness", type=Path, default=ROOT / "target/release/nap-harness")
    parser.add_argument("--preset", type=Path, default=ROOT / "presets/apex-clarity-deep.json")
    args = parser.parse_args()
    work = args.out.resolve()
    work.mkdir(parents=True, exist_ok=True)
    dry = stimulus()
    sp.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "f32le", "-ar", str(FS),
            "-ac", "2", "-i", "-", "-c:a", "pcm_f32le", work / "probe.wav"],
           input=dry.tobytes(), check=True)
    original = ROOT / "presets/apex-clarity-deep-original.json"
    old = render(args.harness.resolve(), work, original, "original", dry.shape)
    new = render(args.harness.resolve(), work, args.preset.resolve(), "deep", dry.shape)
    checks = {
        "integrated loudness retained": new["integrated_lufs"] >= old["integrated_lufs"] - .1,
        "true peak protected": new["true_peak_dbtp"] <= -1.,
        "mono remains centered": new["mono_leak_db"] < -60.,
        "anti-phase tone cancels in mono": new["side_leak_db"] < -80.,
        "anti-phase residual below 0.3 percent": new["side_residual_db"] < db(.003),
        "sub-octave retained": new["octave_42hz_dbfs"] >= old["octave_42hz_dbfs"] - .5,
        "silent tail": new["tail_dbfs"] < -80.,
    }
    delta = {}
    for name in LEVELS:
        d = delta[name] = {k: v - old[name][k] for k, v in new[name].items()}
        for key in ("midrange", "center"):
            d[key + "_matched_db"] = d[key + "_dbfs"] - d["integrated_lufs"]
        for key in ("sub", "kick"):
            checks[f"{name} {key} retained"] = d[key + "_dbfs"] >= -.5
        checks[f"{name} loudness retained"] = d["integrated_lufs"] >= -.1
        checks[f"{name} midrange lift"] = d["midrange_matched_db"] >= 2.
        checks[f"{name} center retained in mono"] = d["center_matched_db"] >= 1.
        checks[f"{name} stronger stereo information"] = d["side_mid_db"] >= 1.5
        checks[f"{name} limited fold-down loss"] = new[name]["mono_fold_db"] >= -2.
    report = dict(original=old, deep=new, delta_vs_original=delta,
                  checks={key: bool(value) for key, value in checks.items()})
    text = json.dumps(report, indent=2, allow_nan=False)
    (work / "metrics.json").write_text(text + "\n")
    print(text)
    if not all(checks.values()):
        raise SystemExit("Check failed. Inspect metrics.json.")


if __name__ == "__main__":
    main()
