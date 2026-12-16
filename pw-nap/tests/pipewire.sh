#!/usr/bin/env bash
# End-to-end CUDA check on a private software-only graph. Requires Bash, jq,
# PipeWire command-line tools, WirePlumber 0.5+, and dbus-run-session.
# NAP_TEST_SINK=1 exercises desktop routing with pipewire-pulse,
# pactl, pacat, parec, Python 3 and timeout on the same private graph.
# NAP_TEST_ROUTER=1 exercises the desktop service with simulated devices.
# NAP_TEST_MODES=1 exercises Deep, Apex Movie, bypass and Apex Voice at 48 kHz.
# NAP_TEST_DYNAMICS=1 exercises Apex, Apex Horizon, bypass and Apex.
# NAP_TEST_HYBRID=1 exercises CUDA → ZLUDA → CUDA and simulated NVIDIA loss.
# NAP_TEST_HYBRID=battery runs only ZLUDA, including AC after simulated loss.
# Both hybrid modes need an absolute NAP_BATTERY_ZLUDA_DIR and the sink tools.
set -euo pipefail
case ${NAP_TEST_HYBRID:-0} in
    0) unset NAP_BATTERY_ZLUDA_DIR NAP_AC_ONLINE NAP_NVIDIA_LOST ;;
    1|battery)
        [[ ${NAP_TEST_ROUTER:-0} != 1 ]] || { echo "Run the router and hybrid tests separately." >&2; exit 2; }
        [[ ${NAP_BATTERY_ZLUDA_DIR:-} == /* && -f $NAP_BATTERY_ZLUDA_DIR/libcuda.so &&
            -f $NAP_BATTERY_ZLUDA_DIR/libcufft.so ]] || {
            echo "Set NAP_BATTERY_ZLUDA_DIR to an absolute private ZLUDA directory." >&2
            exit 2
        }
        unset NAP_ZLUDA_DIR NAP_NVIDIA_LOST
        export NAP_TEST_SINK=1 NAP_QUANTUM=512
        ;;
    *) echo "Use NAP_TEST_HYBRID=battery or NAP_TEST_HYBRID=1." >&2; exit 2 ;;
esac
if [[ ${NAP_TEST_ROUTER:-0} == 1 || ${NAP_TEST_MODES:-0} == 1 || ${NAP_TEST_DYNAMICS:-0} == 1 ]]; then
    export NAP_QUANTUM=512
fi
export NAP_QUANTUM=${NAP_QUANTUM:-128}
case $NAP_QUANTUM in
    64)  export FFT=256 CYCLES=2 DELAY=472 ;;
    128) export FFT=256 CYCLES=1 DELAY=472 ;;
    512) export FFT=2048 CYCLES=2 DELAY=3184 ;;
    *) echo "NAP_QUANTUM must be 64, 128 or 512" >&2; exit 2 ;;
esac
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
if [[ ${1:-} != --no-build ]]; then
    if [[ ${NAP_TEST_ROUTER:-0} == 1 ]]; then
        cargo build --release -p pw-nap -p nap-router --bins
    else
        cargo build --release -p pw-nap --bin pw-nap --example probe
    fi
fi
target=$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)
run=$(mktemp -d /tmp/nap-test.XXXXXXXX)
echo "Private PipeWire logs in $run"
export HOME=$run XDG_RUNTIME_DIR=$run XDG_CONFIG_HOME=$run/config XDG_DATA_HOME=$run/data
export XDG_STATE_HOME=$run/state XDG_CACHE_HOME=$run/cache
export PIPEWIRE_RUNTIME_DIR=$run PIPEWIRE_REMOTE=nap-test PULSE_SERVER=unix:$run/pulse/native
unset PIPEWIRE_CONFIG_DIR PIPEWIRE_CONFIG_PREFIX PIPEWIRE_CONFIG_NAME PIPEWIRE_QUANTUM
unset PIPEWIRE_LATENCY PIPEWIRE_RATE WIREPLUMBER_CONFIG_DIR WIREPLUMBER_DATA_DIR
mkdir -p "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d" "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d"
mkdir -p "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
cat > "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/90-test.conf" <<CONF
context.properties = {
    core.name = nap-test
    default.clock.rate = 48000
    default.clock.min-quantum = 32
    default.clock.quantum = $NAP_QUANTUM
}
CONF
cat > "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/90-test.conf" <<'CONF'
wireplumber.profiles = {
    main = {
        hardware.audio = disabled
        hardware.bluetooth = disabled
        hardware.video-capture = disabled
    }
}
CONF
tests=$PWD/pw-nap/tests
cd "$run"
exec dbus-run-session -- bash -seu -o pipefail -- "$target/release" "$tests" <<'TEST'
exe=$1/pw-nap
backend=
if [[ -n ${NAP_ZLUDA_DIR:-} ]]; then backend="backend=zluda "; fi
cleanup() {
    local pid
    for pid in $(jobs -pr); do kill "$pid" 2>/dev/null || true; done
    wait || true
}
trap cleanup EXIT
pipewire > pipewire.log 2>&1 &
for _ in {1..100}; do
    [[ -S $PIPEWIRE_RUNTIME_DIR/$PIPEWIRE_REMOTE ]] && break
    sleep 0.05
done
[[ -S $PIPEWIRE_RUNTIME_DIR/$PIPEWIRE_REMOTE ]] || { cat pipewire.log; exit 1; }
wireplumber > wireplumber.log 2>&1 &
if [[ ${NAP_TEST_SINK:-0} == 1 || ${NAP_TEST_ROUTER:-0} == 1 ]]; then
    source "$2/sink.inc.sh"
    exit 0
fi
initial=tactile-spatial-balanced
middle=apex
final=$initial
if [[ ${NAP_TEST_MODES:-0} == 1 ]]; then
    initial=apex-clarity-deep
    middle=apex-movie
    final=apex-voice
elif [[ ${NAP_TEST_DYNAMICS:-0} == 1 ]]; then
    initial=apex
    middle=apex-horizon
    final=apex
fi
"$exe" --preset "$initial" --fft-size "$FFT" --quantum "$NAP_QUANTUM" > filter.log 2>&1 &
filter=$!
"$1/examples/probe" > probe.log 2>&1 &
probe=$!
for _ in {1..150}; do
    kill -0 "$filter" "$probe" || { cat filter.log probe.log; exit 1; }
    pw-link -io > ports.log
    if grep -q 'pw-gpudap:output_FR' ports.log && grep -q 'TestSink:input_RR' ports.log &&
            grep -q 'TestSource:output_FR' ports.log; then break; fi
    sleep 0.1
done
# Both paths terminate on one four-channel capture node with the same clock.
for channel in FL FR; do
    pw-link pw-gpudap:output_$channel TestSink:input_$channel
    pw-link TestSource:output_$channel pw-gpudap:input_$channel
done
pw-link TestSource:output_FL TestSink:input_RL
pw-link TestSource:output_FR TestSink:input_RR
sleep 0.25
pw-dump | jq '{
    processing: [.[] | select(.info.props["node.name"] == "pw-gpudap") |
        .info.params.ProcessLatency[]?],
    ports: [.[] | select(.info.props["port.alias"] // "" | startswith("NAP:")) |
        {name: .info.props["port.name"], format: .info.props["format.dsp"], latency: .info.params.Latency}]
}' > graph.json
jq -e --argjson cycles "$CYCLES" --argjson fixed "$((DELAY - CYCLES * NAP_QUANTUM))" \
    '.processing == [{quantum:$cycles,rate:$fixed,ns:0}] and (.ports|length) == 4 and
    all(.ports[]; .format == "32 bit float mono audio" and
        any(.latency[]; .minQuantum == $cycles and .maxQuantum == $cycles and .minRate == $fixed and .maxRate == $fixed))' \
    graph.json > /dev/null
pw-top -b -n 32 > top.log &
monitor=$!
"$exe" --status | tee status.log
for preset in "$middle" bypass "$final"; do
    sleep 7
    "$exe" --switch "$preset" | tee -a status.log
    "$exe" --status | tee -a status.log
done
sleep 9
wait "$monitor"
"$exe" --status | tee -a status.log
kill -TERM "$probe"
wait "$probe" || { cat probe.log; exit 1; }
cat probe.log
kill -TERM "$filter"
wait "$filter"
awk -v q="$NAP_QUANTUM" '$9 ~ /^[0-9]+$/ && $9 != 0 { print; bad=1 }
     $NF == "pw-gpudap" && $1 == "R" && $3 == q && $4 == 48000 { count++ }
     END { print count, "active pw-top observations"; exit bad || count < 30 }' top.log
tail -n 1 status.log | grep -Eq "^ok rate=48000 quantum=$NAP_QUANTUM latency_frames=$DELAY frames=[0-9]+ underruns=0 overruns=0 ${backend}preset=${final}$"
echo "PASS 30 seconds at 48 kHz, stereo $DELAY-frame latency and zero xruns"
TEST
