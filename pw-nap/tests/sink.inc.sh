# Sourced exclusively by the hardware-disabled test session in pipewire.sh.
[[ ${PIPEWIRE_REMOTE:-} == nap-test && $PWD == /tmp/nap-test.* &&
   $PIPEWIRE_RUNTIME_DIR == "$PWD" && $PULSE_SERVER == "unix:$PWD/pulse/native" ]] || exit 2
pipewire-pulse > pulse.log 2>&1 &
for _ in {1..100}; do
    [[ -S $PWD/pulse/native ]] && break
    sleep 0.05
done
[[ -S $PWD/pulse/native ]] || { cat pulse.log; exit 1; }
python - <<'PY'
import array, math, os
tones = array.array('f')
for i in range(48000):
    x = math.sin(2 * math.pi * 1200 * i / 48000)
    tones.extend([0.2 * x, 0.1 * x])
with open('source.pcm', 'wb') as f:
    long = os.getenv('NAP_TEST_ROUTER') == '1' or os.getenv('NAP_TEST_HYBRID', '0') != '0'
    for _ in range(160 if long else 8):
        tones.tofile(f)
PY
if [[ ${NAP_TEST_ROUTER:-0} == 1 ]]; then
    source "$2/router.inc.sh"
    return 0
fi
pactl load-module module-null-sink sink_name=TestHeadphones channels=2 rate=48000 \
    channel_map=front-left,front-right > module.log
launch=("$exe")
tries=150
if [[ ${NAP_TEST_HYBRID:-0} != 0 ]]; then
    export NAP_AC_ONLINE="$PWD/test-ac" NAP_NVIDIA_PCI=0000:01:00.0
    tries=2500 # allow cold ZLUDA kernel compilation
    if [[ $NAP_TEST_HYBRID == battery ]]; then
        echo 0 > "$NAP_AC_ONLINE"
        # Resolve CUDA to the private AMD backend even if a stale binary
        # ignores the test power source. The auto-mode assertion will fail.
        launch=(env LD_LIBRARY_PATH="$NAP_BATTERY_ZLUDA_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$exe")
    else
        echo 1 > "$NAP_AC_ONLINE"
    fi
fi
"${launch[@]}" --sink --preset bypass --fft-size "$FFT" --quantum "$NAP_QUANTUM" > filter.log 2>&1 &
filter=$!
for ((i=0; i<tries; i++)); do
    kill -0 "$filter" || { cat filter.log; exit 1; }
    pw-link -io > ports.log
    if grep -q 'pw-gpudap:output_FR' ports.log &&
            grep -q 'pw-gpudap-sink:monitor_FR' ports.log; then break; fi
    sleep 0.05
done
[[ $(pactl get-default-sink) == TestHeadphones ]]
[[ -z $(pw-link -l) ]]
for c in FL FR; do
    pw-link pw-gpudap:output_"$c" TestHeadphones:playback_"$c"
    pw-link pw-gpudap-sink:monitor_"$c" pw-gpudap:input_"$c"
done
pactl set-default-sink pw-gpudap-sink
sleep 0.2
[[ $(pactl get-default-sink) == pw-gpudap-sink ]]
pacat --rate=48000 --channels=2 --format=float32le --playback --latency-msec=50 \
    source.pcm > pacat.log 2>&1 &
player=$!
sleep 0.5
pw-link -l > links.log
[[ $(grep -c '|->' links.log) == 6 ]]
if [[ ${NAP_TEST_HYBRID:-0} != 0 ]]; then
    source "$2/hybrid.inc.sh"
    return 0
fi
for level in 100% 50% mute apex; do
    if [[ $level == mute ]]; then
        pactl set-sink-mute pw-gpudap-sink 1
    elif [[ $level == apex ]]; then
        "$exe" --switch apex
        pactl set-sink-volume pw-gpudap-sink 100%
        pactl set-sink-mute pw-gpudap-sink 0
    else
        pactl set-sink-volume pw-gpudap-sink "$level"
    fi
    sleep 0.3
    timeout 0.6 parec --rate=48000 --channels=2 --format=float32le --raw --latency-msec=60 \
        -d TestHeadphones.monitor > "$level.pcm" || [[ $? == 124 ]]
done
python - <<'PY'
from array import array
for level, gain in [('100%', 1.0), ('50%', 0.125), ('mute', 0.0)]:
    with open(level + '.pcm', 'rb') as f:
        samples = array('f', f.read())
    assert len(samples) > 24000
    for ch, value in enumerate([0.2, 0.1]):
        peak = max(map(abs, samples[ch::2]))
        assert abs(peak - gain * value) < 0.0001, (level, ch, peak)
with open('apex.pcm', 'rb') as f:
    samples = array('f', f.read())
assert len(samples) > 24000
peak = max(map(abs, samples))
assert 0.05 < peak < 0.9 and abs(peak - 0.2) > 0.0001, peak
PY
"$exe" --status | tee status.log
grep -q "underruns=0 overruns=0 ${backend}preset=apex" status.log
kill -TERM "$filter"
wait "$filter"
sleep 0.2
[[ $(pactl get-default-sink) == TestHeadphones ]]
[[ $(pactl list short sinks) != *pw-gpudap-sink* ]]
echo "PASS stereo routing, sink volume and mute, live apex DSP, and cleanup"
