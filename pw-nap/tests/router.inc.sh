# Sourced from sink.inc.sh inside pipewire.sh's software-only D-Bus session.
[[ ${PIPEWIRE_REMOTE:-} == nap-test && $PWD == /tmp/nap-test.* &&
   $HOME == "$PWD" && $XDG_CONFIG_HOME == "$PWD/config" &&
   $PIPEWIRE_RUNTIME_DIR == "$PWD" && $PULSE_SERVER == "unix:$PWD/pulse/native" ]] || exit 2
unset NAP_DEVICE NAP_PRESET NAP_NVIDIA_PCI
router=$1/nap-headphones
virtual=pw-gpudap-sink
speaker=alsa_output.pci-test.analog-stereo
hdmi=alsa_output.pci-test.hdmi-stereo
bt=bluez_output.00_00_00_00_00_99
deep=apex-clarity-deep

# Allow the test to hold just the daemon's port lookup while a second
# preset is selected. The client still sees the real links and ports.
mkdir test-bin
cat > test-bin/pw-link <<'SH'
#!/usr/bin/env bash
if [[ $1 == -io && -e hold-scan ]]; then
    touch scanning
    for _ in {1..250}; do [[ -e hold-scan ]] || break; sleep 0.02; done
fi
exec "$REAL_PW_LINK" "$@"
SH
chmod +x test-bin/pw-link
export REAL_PW_LINK
REAL_PW_LINK=$(command -v pw-link)

add_sink() {
    pactl load-module module-null-sink sink_name="$1" channels=2 rate=48000 \
        channel_map=front-left,front-right
}
start_router() {
    # Simulate a user unit that inherited an old EnvironmentFile at login.
    PATH="$PWD/test-bin:$PATH" NAP_DEVICE="$hdmi" NAP_PRESET=bypass "$router" >> router.log 2>&1 &
    service=$!
}
stop_router() {
    kill -TERM "$service"
    wait "$service"
    [[ $(pw-link -io) != *pw-gpudap* ]]
}
await() {
    for _ in {1..100}; do
        kill -0 "$service" || break
        if "$@"; then return 0; fi
        sleep 0.1
    done
    echo "Timed out waiting for $*" >&2
    cat router.log >&2
    "$router" --list-outputs >&2 || true
    pw-link -l >&2
    return 1
}

# Compare every stereo edge, including the stream pinned to a different
# output. A dry path, feedback loop, swapped channels or stale link fails.
routed() {
    local sink=$1 selection=$2 preset=$3 id=$1 c
    if [[ $sink == "$bt".* ]]; then id=$bt; fi
    [[ $(pactl get-default-sink) == "$virtual" ]] || return 1
    for c in FL FR; do
        echo "TestPlayer:output_$c $virtual:playback_$c"
        echo "$virtual:monitor_$c pw-gpudap:input_$c"
        echo "pw-gpudap:output_$c $sink:playback_$c"
        if [[ -n $hdmi ]]; then echo "TestOther:output_$c $hdmi:playback_$c"; fi
    done | sort > expected.links
    pw-link -l | awk '/^[^ ]/ {src=$1} $1=="|->" {print src,$2}' | sort > actual.links
    cmp -s expected.links actual.links || return 1
    "$exe" --status > status.log 2>&1 && grep -q " preset=$preset$" status.log || return 1
    if grep -q ' switching=1 ' status.log; then return 1; fi
    "$router" --list-outputs > outputs.json &&
        jq -e --arg id "$id" --arg selection "$selection" --arg virtual "$virtual" '
            .active == $id and .selected == $selection and .is_default and
            any(.outputs[]; .id == $id) and all(.outputs[]; .id != $virtual)
        ' outputs.json > /dev/null
}
disconnected() {
    [[ $(pw-link -io) != *pw-gpudap* ]] &&
        "$router" --list-outputs | jq -e --arg id "$bt" '
            .selected == $id and .active == "" and (.is_default | not) and all(.outputs[]; .id != $id)
        ' > /dev/null
}
capture() {
    sleep 0.3 # let the live preset crossfade finish
    timeout 0.6 parec --rate=48000 --channels=2 --format=float32le --raw --latency-msec=60 \
        -d "$1.monitor" > "$2.pcm" || [[ $? == 124 ]]
}

mkdir -p "$XDG_CONFIG_HOME/nap"
config=$XDG_CONFIG_HOME/nap/headphones.conf
printf 'NAP_DEVICE=auto\nNAP_PRESET=bypass\n# keep my settings\n' > "$config"
add_sink "$speaker" > module.log
other=$(add_sink "$hdmi")
pactl set-default-sink "$speaker"

# The GUI can assign presets before the router starts. Invalid requests
# must not modify any setting or start a CUDA process.
"$router" --set-preset "$deep"
"$router" --set-preset bypass --device "$hdmi"
grep -qx '# keep my settings' "$config"
cp "$config" expected.conf
if "$router" --set-preset does-not-exist 2> invalid.log ||
   "$router" --set-output "$virtual" 2>> invalid.log; then
    echo "Invalid preset or output accepted" >&2
    exit 1
fi
cmp expected.conf "$config"
"$router" --list-outputs | jq -e --arg hdmi "$hdmi" --arg deep "$deep" '
    .active == "" and .preset == $deep and .overrides[$hdmi] == "bypass"
' > /dev/null
[[ $(pw-link -io) != *pw-gpudap* ]]

play=(pacat --rate=48000 --channels=2 --format=float32le --playback --latency-msec=50)
"${play[@]}" --property=node.name=TestPlayer source.pcm > player.log 2>&1 &
player=$!
"${play[@]}" --property=node.name=TestOther -d "$hdmi" /dev/zero > other.log 2>&1 &
pinned=$!
start_router
await routed "$speaker" auto "$deep"
jq -e --arg a "$speaker" --arg b "$hdmi" '
    ([.outputs[].id] | sort) == ([$a, $b] | sort) and
    all(.outputs[]; (.name | length) > 0 and (.kind | length) > 0 and has("profile"))
' outputs.json > /dev/null
"$router" --set-preset apex --device "$hdmi"
await routed "$speaker" auto "$deep"
"$router" --clear-preset "$hdmi"
await routed "$speaker" auto "$deep"

# Auto tracks hotplug and changes to the desktop's physical default.
wireless=$(add_sink "$bt.1")
await routed "$bt.1" auto "$deep"
capture "$bt.1" deep

# Exercise the same per-device changes as the GUI without restarting the
# player. Measure the samples arriving at the simulated Bluetooth output.
"$router" --set-preset apex-voice --device "$bt"
await routed "$bt.1" auto apex-voice
jq -e --arg id "$bt" --arg deep "$deep" '
    .preset == $deep and .overrides[$id] == "apex-voice"
' outputs.json > /dev/null
capture "$bt.1" voice
"$router" --set-preset "$deep" --device "$bt"
await routed "$bt.1" auto "$deep"
capture "$bt.1" restored
"$router" --set-preset bypass --device "$bt"
await routed "$bt.1" auto bypass
capture "$bt.1" bypass
python - <<'PY'
from array import array
from math import log10

levels = {}
for mode in ('deep', 'voice', 'restored', 'bypass'):
    with open(mode + '.pcm', 'rb') as f:
        samples = array('f', f.read())
    assert len(samples) > 24000
    for ch, dry in enumerate([0.2, 0.1]):
        peak = max(map(abs, samples[ch::2]))
        if mode == 'bypass':
            assert abs(peak - dry) < 0.0001, (ch, peak)
        else:
            assert 0.01 < peak < 1 and abs(peak - dry) > 0.0001, (ch, peak)
    # The last 200 ms contain 240 cycles of the same panned 1200 Hz tone.
    # Side/center power distinguishes the two presets even at equal volume.
    window = samples[-2 * 9600:]
    left, right = window[::2], window[1::2]
    center = sum((l + r)**2 for l, r in zip(left, right))
    side = sum((l - r)**2 for l, r in zip(left, right))
    assert min(center, side) > 0, (mode, center, side)
    levels[mode] = 10 * log10(side / center)
print('Live 1200 Hz side/center dB', {k: round(v, 2) for k, v in levels.items()})
assert levels['deep'] > levels['bypass'] + 2, levels
assert levels['voice'] < levels['bypass'] - 2, levels
assert abs(levels['deep'] - levels['restored']) < 0.5, levels
PY
"$router" --set-preset apex
await routed "$bt.1" auto bypass
jq -e --arg id "$bt" '.preset == "apex" and .overrides[$id] == "bypass"' outputs.json >/dev/null
pactl set-default-sink "$speaker"
await routed "$speaker" auto apex

# Pin a specific output, restart the service and reconnect the same
# Bluetooth device with a different PipeWire instance number.
"$router" --set-output "$bt"
await routed "$bt.1" "$bt" bypass
pactl set-default-sink "$speaker"
sleep 0.2
"$router" --set-output "$bt"
await routed "$bt.1" "$bt" bypass
stop_router
start_router
await routed "$bt.1" "$bt" bypass
pactl unload-module "$wireless"
await disconnected
wireless=$(add_sink "$bt.2")
await routed "$bt.2" "$bt" bypass
"$router" --clear-preset "$bt"
await routed "$bt.2" "$bt" apex
"$router" --set-preset bypass --device "$bt"
await routed "$bt.2" "$bt" bypass
"$router" --set-preset "$deep" --all
await routed "$bt.2" "$bt" "$deep"
jq -e --arg deep "$deep" '.overrides == {} and .preset == $deep' outputs.json > /dev/null

# Simulate Next followed immediately by Previous. A stale scan must never
# reapply Movie after the worker has already confirmed Deep.
touch hold-scan
"$router" --set-preset apex-movie
await test -e scanning
"$router" --set-preset "$deep"
await routed "$bt.2" "$bt" "$deep"
rm hold-scan
for _ in {1..20}; do
    "$exe" --status | grep -q " preset=$deep$"
    sleep 0.02
done

kill "$pinned"
wait "$pinned" || true
pactl unload-module "$other"
hdmi=
"$router" --set-output auto
await routed "$bt.2" auto "$deep"
pactl unload-module "$wireless"
await routed "$speaker" auto "$deep"

# No audio callbacks are running. Rapid preset changes, including an
# explicit reload, must finish without waiting for a player to resume.
kill "$player"
wait "$player" || true
sleep 0.3
for id in bypass apex apex "$deep"; do
    "$router" --set-preset "$id"
    "$exe" --status | grep -q " preset=$id$"
done
stop_router
[[ $(pactl get-default-sink) == "$speaker" ]]
echo "PASS auto and pinned stereo routing, live and idle DSP, saved per-device presets and hotplug"

# Keep hardware faults confined to this private graph. Replay a synthetic
# kernel journal on startup and follow new lines for the running router.
if [[ -n ${NAP_ZLUDA_DIR:-} ]]; then return 0; fi
export NAP_NVIDIA_PCI=0000:01:00.0
cat > test-bin/journalctl <<'SH'
#!/usr/bin/env bash
for arg in "$@"; do
    if [[ $arg == -f || $arg == --follow ]]; then
        touch following
        exec tail -n +1 -f -s 0.05 kernel.log
    fi
done
exec cat kernel.log
SH
chmod +x test-bin/journalctl
printf '%s\n' 'NVRM: Xid (PCI:0000:02:00): 79, GPU has fallen off the bus.' \
              'NVRM: Xid (PCI:0000:01:00): 13, Graphics Exception' > kernel.log
guard_stopped() {
    for _ in {1..100}; do
        if ! kill -0 "$service" 2>/dev/null; then
            wait "$service"
            [[ $(pactl get-default-sink) == "$speaker" ]]
            [[ $(pw-link -io) != *pw-gpudap* ]]
            return 0
        fi
        sleep 0.1
    done
    cat router.log >&2
    return 1
}

# A player feeding zeros keeps callbacks running. Switch presets while
# silent, then mix in the reference tone and check both channels resume.
"$router" --set-preset apex-horizon
"${play[@]}" --property=node.name=TestPlayer /dev/zero > silent.log 2>&1 &
player=$!
start_router
await test -e following
await routed "$speaker" auto apex-horizon
idle() { "$exe" --status | grep -q ' idle=1 '; }
await idle
"$router" --set-preset bypass
await routed "$speaker" auto bypass
"${play[@]}" --property=node.name=Resuming source.pcm > resume.log 2>&1 &
resuming=$!
capture "$speaker" resumed
"$exe" --status > resumed.log
[[ $(<resumed.log) != *' idle=1 '* ]]
python - <<'PY'
from array import array
with open('resumed.pcm', 'rb') as f:
    samples = array('f', f.read())
assert len(samples) > 24000
for ch, expected in enumerate([0.2, 0.1]):
    assert abs(max(map(abs, samples[ch::2])) - expected) < 0.0001
PY
echo "PASS NVIDIA silent playback, preset change and stereo resume"

# A matching live loss must restore the hardware route and exit cleanly
# so Restart=on-failure cannot launch another worker against the lost GPU.
echo 'NVRM: Xid (PCI:0000:01:00): 79, GPU has fallen off the bus.' >> kernel.log
guard_stopped
kill "$player" "$resuming"
wait "$player" "$resuming" || true

# A fresh login in that same boot must stop before invoking the engine.
cp "$router" test-bin/nap-headphones
router=$PWD/test-bin/nap-headphones
printf '%s\n' '#!/usr/bin/env bash' 'touch unexpected-worker' 'exit 1' > test-bin/pw-nap
chmod +x test-bin/pw-nap
start_router
guard_stopped
[[ ! -e unexpected-worker ]]
echo "PASS NVIDIA Xid filtering, live route release and same-boot restart protection"
