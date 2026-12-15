# Blind listening test

From the NAP repository root, build the release tools and create an offline
HTML comparison. The generator requires Python 3, NumPy, FFmpeg and a
working CUDA installation. Playback only requires a Web Audio browser.

```bash
cargo build --release --locked
python tests/listen/build.py
```

This command builds a level-matched comparison of Apex Reference,
the original stereo signal and Apex Horizon.

```bash
python tests/listen/build.py --challenger apex-reference --against bypass apex-horizon
```

Open `bench/nap-listening-test.html` in a browser. The default clip is a
16-second original groove with bass, drums, quiet stereo plucks and a
centered melody. To use your own track instead, select an excerpt of up to
16 seconds with at least four seconds of music.

```bash
python tests/listen/build.py song.wav --start 25 -o bench/my-test.html
```

The output embeds all three stereo renders. Keep the file private if it
contains audio you cannot share. No audio is uploaded.

1. Use direct headphone playback or run `~/.local/bin/pw-nap --switch bypass` to avoid
   applying the same effects twice.
2. Start at low volume. Choose the pair, play the loop and switch between A
   and B. Listen for one detail at a time. Record your preference or a tie
   before revealing the presets.
3. Shuffle and repeat on other clips. If you use Apex, restore it
   with `~/.local/bin/pw-nap --switch apex` when you finish.

The player compares two NAP renders at a time. Neither is a recording of
Samsung's processor. The generator applies constant gain to each complete
render, checks the final 16-bit PCM with FFmpeg's integrated loudness and
true-peak meter, and rejects mismatches of 0.1 LU or more. Both channels of
both versions start at the same Web Audio clock time and loop together.
Changing versions crossfades their gains. The order is randomized locally.
