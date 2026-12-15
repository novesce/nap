#!/usr/bin/env python3
"""Offline regressions for Movie, Voice and their Apex variants at 48 kHz.

The checks measure center and side gains, leveling, low end and peak control.
They cannot measure intelligibility or compare against a phone processor.
Run after a release build with NumPy, FFmpeg and a supported GPU available.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp

import numpy as np

from verify_apex import FS, ROOT, amplitude, db, rms


def stimulus():
    t = np.arange(FS) / FS
    phase = 2 * np.pi * t
    fade = np.clip(np.minimum(t, 1 - t) / .02, 0, 1)

    def stereo(center, side=0):
        return np.column_stack((fade * (center + side), fade * (center - side)))

    # Voiced harmonics and a weaker quadrature side tone in the same band.
    harmonics = (np.sin(1750 * phase) + .83 * np.sin(750 * phase)
                 + .65 * np.sin(250 * phase) + .33 * np.sin(3000 * phase))
    focus = stereo(.028 * harmonics, .007 * np.cos(1750 * phase))
    # Differently panned effects and centered low-frequency content.
    effects = .06 * np.column_stack((fade * np.sin(4700 * phase), fade * np.sin(5800 * phase)))
    bass = stereo(.045 * np.sin(65 * phase))
    rumble = stereo(.045 * np.sin(20 * phase))
    # The same center source across a 26 dB step.
    quiet = stereo(.012 * harmonics)
    loud = stereo(.24 * harmonics)
    # Loud effects against a quieter held center tone. Keep input below full scale.
    boom = np.clip(np.minimum(t - .35, .7 - t) / .01, 0, 1) * np.sin(77 * phase)
    action = stereo(.032 * np.sin(1750 * phase) + .78 * boom, .15 * np.sin(4900 * phase))
    # Let the leveler recover from the loud scene before measuring the boom.
    silence = np.zeros_like(action)
    return np.vstack([focus, effects, bass, quiet, loud, silence, action, rumble, silence]).astype("<f4")


def measurements(dry, wet):
    # Ignore transitions between scenes and measure the steady portions.
    def split(x):
        left, right = x.reshape(-1, FS, 2).transpose(2, 0, 1)
        return (left + right) / 2, (left - right) / 2

    mid, side = split(wet)
    ref_mid, ref_side = split(dry)
    steady = slice(FS // 2, 9 * FS // 10)

    def gain(a, ref, hz):
        return db(amplitude(a[steady], hz) / amplitude(ref[steady], hz))

    center = gain(mid[0], ref_mid[0], 1750)
    ambience = gain(side[0], ref_side[0], 1750)
    # The tactile octave divider should add a controlled 32.5 Hz component.
    bass = mid[2, steady]
    before = amplitude(mid[6, FS // 5:3 * FS // 10], 1750)
    during = amplitude(mid[6, FS // 2:3 * FS // 5], 1750)
    return {
        "center_gain_db": center,
        "center_vs_side_change_db": center - ambience,
        "effects_side_gain_db": db(rms(side[1, steady]) / rms(ref_side[1, steady])),
        "bass_65_hz_gain_db": gain(mid[2], ref_mid[2], 65),
        "sub_octave_dbc": db(amplitude(bass, 32.5) / amplitude(bass, 65)),
        "rumble_20_hz_gain_db": gain(mid[7], ref_mid[7], 20),
        "level_step_db": db(rms(mid[4, steady]) / rms(mid[3, steady])),
        "mono_leak_db": db(rms(side[4, steady]) / rms(mid[4, steady])),
        "center_change_during_bass_db": db(during / before),
        "tail_dbfs": db(np.max(np.abs(wet[-FS // 2:]))),
    }


def render(harness, work, preset, dry):
    dst = work / (preset.stem + ".wav")
    with dst.with_suffix(".log").open("w") as log:
        sp.run([harness, work / "probe.wav", "--preset", preset, "-o", dst], stdout=log, check=True)
    ff = ["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-i", dst]
    raw = sp.check_output(ff + ["-v", "error", "-f", "f32le", "-"])
    wet = np.frombuffer(raw, dtype="<f4").reshape(-1, 2).astype(float)
    if wet.shape != dry.shape or not np.isfinite(wet).all():
        raise ValueError(f"Invalid render for {preset}")
    row = measurements(dry, wet)
    meter = sp.run(ff + ["-af", "ebur128=peak=true:framelog=verbose", "-f", "null", "-"],
                   capture_output=True, text=True, check=True)
    row["integrated_lufs"] = float(re.search(r"I:\s+([\d.-]+) LUFS", meter.stderr)[1])
    row["true_peak_dbtp"] = float(re.search(r"Peak:\s+([\d.-]+) dBFS", meter.stderr)[1])
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--harness", type=Path, default=ROOT / "target/release/nap-harness")
    parser.add_argument("--out", type=Path, default=ROOT / "bench/modes")
    args = parser.parse_args()
    work = args.out.resolve()
    work.mkdir(parents=True, exist_ok=True)
    dry = stimulus()
    sp.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(FS), "-ac", "2",
            "-i", "-", "-c:a", "pcm_f32le", work / "probe.wav"], input=dry.tobytes(), check=True)
    modes = ("movie", "voice", "apex-movie", "apex-voice")
    results = {name: render(args.harness, work, ROOT / "presets" / f"{name}.json", dry)
               for name in modes}
    movie, voice = results["movie"], results["voice"]
    apex_movie, apex_voice = results["apex-movie"], results["apex-voice"]
    pairs = ((movie, apex_movie), (voice, apex_voice))
    checks = {
        "movie lifts dialogue band": movie["center_gain_db"] > 1,
        "movie lifts stereo effects more than voice": (
            movie["effects_side_gain_db"] > voice["effects_side_gain_db"] + 2
        ),
        "movie retains low end": movie["bass_65_hz_gain_db"] > 2,
        "voice favors center over sides": (
            voice["center_gain_db"] > movie["center_gain_db"] + 1
            and voice["center_vs_side_change_db"] > movie["center_vs_side_change_db"] + 3
        ),
        "voice keeps bass while reducing rumble": (
            voice["bass_65_hz_gain_db"] > 0 and voice["rumble_20_hz_gain_db"] < -2
        ),
        "voice reduces level swings": voice["level_step_db"] < movie["level_step_db"] - 1,
        "center stable under bass": all(
            abs(m["center_change_during_bass_db"]) < 1 for m in (movie, voice)
        ),
        "apex adds tactile bass": all(
            apex["bass_65_hz_gain_db"] > base["bass_65_hz_gain_db"] + 4
            and -28 < apex["sub_octave_dbc"] < -15 and base["sub_octave_dbc"] < -50
            for base, apex in pairs
        ),
        "apex keeps dialogue forward": all(
            apex["center_gain_db"] > base["center_gain_db"] + 1
            and apex["center_vs_side_change_db"] > base["center_vs_side_change_db"]
            and abs(apex["center_change_during_bass_db"]) < 2
            for base, apex in pairs
        ),
        "apex movie lifts stereo effects": (
            apex_movie["effects_side_gain_db"] > movie["effects_side_gain_db"] + 1
        ),
        "apex voice enhances center focus": (
            apex_voice["center_vs_side_change_db"] > voice["center_vs_side_change_db"] + 2
            and apex_voice["level_step_db"] < apex_movie["level_step_db"] - 1
        ),
        "apex retains probe loudness": all(
            apex["integrated_lufs"] >= base["integrated_lufs"] for base, apex in pairs
        ),
        "mono stays centered": all(m["mono_leak_db"] < -60 for m in results.values()),
        "limited peaks": all(m["true_peak_dbtp"] <= -1.0 for m in results.values()),
        "silent tails": all(m["tail_dbfs"] < -80 for m in results.values()),
    }
    report = {**results, "checks": {k: bool(v) for k, v in checks.items()}}
    text = json.dumps(report, indent=2, allow_nan=False)
    print(text)
    (work / "metrics.json").write_text(text + "\n")
    if not all(checks.values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
