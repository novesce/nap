"""Build a standalone blind player. Requires NumPy, FFmpeg and nap-harness.

From a release build run python tests/listen/build.py [song.wav] [-o test.html].
Audio never leaves the machine. The HTML contains audio from the selected clip.
"""

import argparse
import base64
import json
import re
import subprocess
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
RATE = 48000
RAW = ["-f", "f32le", "-ar", str(RATE), "-ac", "2"]


def groove():
    """Eight bars of original stereo music, 120 BPM in D minor."""
    rng = np.random.default_rng(217)
    mix = np.zeros((RATE * 16, 2))
    t = np.arange(RATE * 2) / RATE
    tau = 2 * np.pi
    def freq(note):
        return 440 * 2 ** ((note - 69) / 12)

    def sin(hz):
        return np.sin(tau * hz * t)

    def place(beat, x, pan=0, wet=0):
        for lag, gain, pos in [(0, 1, pan), (.375, wet, -.8), (.75, wet * .55, .7)]:
            if not gain:
                continue
            start = round((beat / 2 + lag) * RATE)
            end = min(start + x.size, len(mix))
            if end > start:
                mix[start:end] += gain * x[:end-start, None] * np.sqrt([1-pos, 1+pos])

    keys = [(50, 53, 57, 60), (46, 50, 53, 57), (48, 52, 55, 62), (45, 52, 55, 61)]
    melody = [(69, 72, 76, 74), (69, 65, 62, 64), (67, 72, 76, 79), (76, 73, 69, 67)]
    for bar in range(8):
        base, chord = 4 * bar, keys[bar % 4]
        for j, note in enumerate(chord):
            hz = freq(note)
            pad = (sin(hz) + .6 * sin(hz + .45) + .18 * sin(2 * hz))
            place(base, .034 * pad * (1 - np.exp(-30*t)) * np.exp(-1.8*t),
                  [-.6, .48, .6, -.45][j], .16)
        for step, note in zip([0, 1.6, 2.5], [chord[0]-12, chord[0], chord[0]-12]):
            hz = freq(note)
            bass = sin(hz) + .32 * sin(2 * hz) + .09 * sin(3 * hz)
            place(base + step, .28 * bass * (1 - np.exp(-130*t)) * np.exp(-4*t))
        for step in ([0, 2.5] if bar < 2 else [0, 1.5, 2, 3.75]):
            phase = tau * (49*t + 2.2 * (1-np.exp(-58*t)))
            kick = .72 * np.sin(phase) + .12 * rng.normal(size=t.size) * np.exp(-480*t)
            place(base + step, kick * np.exp(-15*t))
        for step in [1, 3]:
            noise = rng.normal(size=t.size)
            snare = .12 * (sin(196) + .65 * noise + .4 * np.roll(noise, 1))
            place(base + step, snare * np.exp(-24*t), .08, .09)
        for j in range(8):
            hat = np.diff(rng.normal(size=t.size + 1))
            place(base + .5*j + .04*(j%2), .015 * hat * np.exp(-t*(39 if j==5 else 95)),
                  .35 if j % 2 else -.35)
            if j % 2:
                hz = 4 * freq(chord[(j//2 + bar) % 4])
                pluck = sin(hz) + .43 * sin(hz*2.005) + .15 * sin(3*hz)
                place(base + .5*j, .027 * pluck * np.exp(-19*t), .85 if j%4==1 else -.85, .36)
        for step, note in zip([.1, .8, 1.55, 2.8], melody[bar%4]):
            hz = freq(note + (12 if bar == 6 else 0))
            phase = tau * hz * t + .09 * sin(5.3)
            lead = np.sin(phase + .55*np.exp(-8*t)*sin(2*hz)) + .27*np.sin(2*phase)
            place(base + step, .115 * lead * (1-np.exp(-150*t)) * np.exp(-5*t), 0, .17)
    return mix * (.89 / np.max(np.abs(mix)))


def ff(*args, raw=None):
    return subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error",
                           *args], input=raw, stdout=subprocess.PIPE, check=True).stdout


def measure(x):
    # Measure a fixed-gain render only. Ignore the filter's normalized output.
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-nostats", *RAW,
                        "-i", "-", "-af", "loudnorm=print_format=json", "-f", "null", "-"],
                       input=x.astype("<f4").tobytes(), stderr=subprocess.PIPE, check=True)
    data = json.loads(re.search(rb'\{[^{}]*"input_i"[^{}]*\}', r.stderr)[0])
    values = float(data["input_i"]), float(data["input_tp"])
    if not np.all(np.isfinite(values)):
        raise ValueError("Choose a clip with audible music.")
    return values


def match(x, target):
    level, _ = measure(x)
    gain = 1.0
    for _ in range(5):
        gain *= 10 ** ((target - level) / 20)
        pcm = np.rint(x * gain * 32768)
        if np.abs(pcm).max() >= 32768:
            raise ValueError("Unexpected overload. Try another clip.")
        level, peak = measure(pcm / 32768)
        if abs(target - level) < .045 and peak < -1.5:
            return base64.b64encode(pcm.astype("<i2").tobytes()).decode(), level, peak
    raise ValueError("Could not match integrated loudness. Try another clip.")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("input", nargs="?", type=Path)
    ap.add_argument("--start", type=float, default=0, help="Clip start in seconds")
    ap.add_argument("--challenger", default="apex", help="NAP preset ID")
    ap.add_argument("--against", nargs=2, default=["samsung-music-tactile", "dap-music"],
                    metavar=("FIRST", "SECOND"), help="Two built-in preset IDs for comparison")
    ap.add_argument("--harness", type=Path, default=ROOT / "target/release/nap-harness")
    ap.add_argument("-o", "--output", type=Path, default=ROOT / "bench/nap-listening-test.html")
    args = ap.parse_args()
    if args.output.suffix.lower() != ".html" or (args.input and args.output.resolve() == args.input.resolve()):
        ap.error("Use a separate HTML output path.")
    if args.input:
        raw = ff("-ss", str(args.start), "-i", args.input.resolve(), "-t", "16", *RAW, "-")
        dry = np.frombuffer(raw, "<f4").reshape(-1, 2).copy()
    else:
        dry = groove()
    if len(dry) < 4 * RATE or not np.isfinite(dry).all():
        ap.error("Supply at least four seconds of finite audio.")
    ramp = np.linspace(0, 1, 2400)[:, None]
    dry[:len(ramp)] *= ramp
    dry[-len(ramp):] *= ramp[::-1]
    labels, signals = [], []
    with tempfile.TemporaryDirectory() as d:
        source, wet = Path(d)/"dry.wav", Path(d)/"wet.wav"
        ff(*RAW, "-i", "-", "-c:a", "pcm_f32le", source, raw=dry.astype("<f4").tobytes())
        for slug in [args.challenger, *args.against]:
            if not re.fullmatch(r"[a-z0-9-]+", slug):
                ap.error("Expected a NAP preset ID.")
            preset = ROOT / "presets" / (slug + ".json")
            labels.append(json.loads(preset.read_text())["name"])
            subprocess.run([args.harness.resolve(), source, "--preset", preset, "-o", wet],
                           check=True, stdout=subprocess.DEVNULL)
            signal = np.frombuffer(ff("-i", wet, *RAW, "-"), "<f4").reshape(-1, 2)
            if signal.shape != dry.shape or not np.isfinite(signal).all():
                raise ValueError("Unexpected NAP output.")
            signals.append(signal)
            wet.unlink()
    target = min(-18., min(level - peak - 2 for level, peak in map(measure, signals)))
    audio = []
    for label, x in zip(labels, signals):
        data, level, peak = match(x, target)
        print(f"{label}   {level:.2f} LUFS   {peak:.2f} dBTP")
        audio.append(data)
    waveform = [float(np.max(np.abs(part))) for part in np.array_split(dry, 132)]
    db = dict(labels=labels, target=round(target, 1), frames=len(dry), audio=audio, waveform=waveform)
    page = Path(__file__).with_name("player.html").read_text()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    args.output.write_text(page.replace("/*INSERT*/", json.dumps(db).replace("<", r"\u003c")))
    print(args.output)


if __name__ == "__main__":
    main()
