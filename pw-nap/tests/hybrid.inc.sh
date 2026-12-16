# Sourced from sink.inc.sh with a synthetic tone and no hardware devices.
[[ ${PIPEWIRE_REMOTE:-} == nap-test && $PWD == /tmp/nap-test.* &&
   $HOME == "$PWD" && $XDG_CONFIG_HOME == "$PWD/config" &&
   $PIPEWIRE_RUNTIME_DIR == "$PWD" && $PULSE_SERVER == "unix:$PWD/pulse/native" &&
   $NAP_AC_ONLINE == "$PWD/test-ac" && $NAP_TEST_HYBRID =~ ^(battery|1)$ ]] || exit 2

power() {
    # Never expose a half-written power sample to the polling thread.
    echo "$1" > test-ac.next
    mv test-ac.next test-ac
}
identity() {
    stat -c '%d:%i' pw-gpudap.sock
    pactl -f json list sinks | jq -er '.[] | select(.name=="pw-gpudap-sink") | .index'
}
original=$(identity)
parec --rate=48000 --channels=2 --format=float32le --raw --latency-msec=60 \
    -d TestHeadphones.monitor > continuous.pcm 2> parec.log &
recorder=$!

matches() {
    local gpu=$1 preset=$2 fault=$3
    status=$("$exe" --status) || return 1
    [[ $status == *' auto=1 '* && $status == *" preset=$preset" &&
       $status != *' switching=1 '* && $status == *' overruns=0 '* ]] || return 1
    if [[ $gpu == amd ]]; then
        [[ $status == *' backend=zluda '* ]] || return 1
    else
        [[ $status != *' backend=zluda '* ]] || return 1
    fi
    if [[ $fault == lost ]]; then
        [[ $status == *' nvidia_lost=1 '* ]]
    else
        [[ $status != *' nvidia_lost=1 '* ]]
    fi
}
sample() {
    local label=$1 gpu=$2 preset=$3 fault=${4:-ok}
    # First ZLUDA startup may compile kernels. Continue recording throughout.
    local deadline=$((SECONDS + 15))
    if [[ $label == unplugged || $label == recovered ]]; then deadline=$((SECONDS + 120)); fi
    while (( SECONDS < deadline )); do
        kill -0 "$player" "$filter" "$recorder" || break
        if matches "$gpu" "$preset" "$fault"; then
            sleep 0.5
            # A failed renderer can still be reported active for the first
            # poll before the control thread starts its replacement.
            matches "$gpu" "$preset" "$fault" || continue
            [[ $(identity) == "$original" && $(pactl get-default-sink) == pw-gpudap-sink ]]
            echo "$label $status" | tee -a status.log
            echo "$label $(stat -c %s continuous.pcm)" >> marks
            return 0
        fi
        sleep 0.15
    done
    echo "Expected $label: $gpu $preset $fault, observed ${status:-no status}" >&2
    cat filter.log >&2
    return 1
}

inject() {
    # Require Linux pidfds so even an exit/reuse race cannot signal another
    # process. The filter must be a direct child of this test shell.
    python - "$filter" "$exe" "$1" <<'PY'
import os, signal, sys, time
from pathlib import Path

parent, exe, action = int(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
root = Path.cwd()
graph = {b'PIPEWIRE_REMOTE=nap-test', b'PIPEWIRE_RUNTIME_DIR=' + os.getcwdb(),
         b'NAP_AC_ONLINE=' + os.getcwdb() + b'/test-ac'}
zluda = os.environb[b'NAP_BATTERY_ZLUDA_DIR']

def private(pid, ppid, argv, key):
    proc = Path('/proc') / str(pid)
    try:
        if not (proc/'exe').samefile(exe) or not (proc/'cwd').samefile(root):
            return False
        if f'PPid:\t{ppid}' not in (proc/'status').read_text().splitlines():
            return False
        if (proc/'cmdline').read_bytes().split(b'\0')[1:1 + len(argv)] != argv:
            return False
        env = set((proc/'environ').read_bytes().split(b'\0'))
        return graph <= env and key + b'=' + zluda in env
    except (FileNotFoundError, ProcessLookupError):
        return False

def workers():
    children = set()
    for path in Path(f'/proc/{parent}/task').glob('*/children'):
        try:
            children.update(map(int, path.read_text().split()))
        except (FileNotFoundError, ProcessLookupError):
            continue
    return {pid for pid in children if private(pid, parent,
        [b'--render-worker', b'--preset', b'apex-horizon'], b'NAP_ZLUDA_DIR')}

filter_fd = os.pidfd_open(parent)
if not private(parent, os.getppid(), [b'--sink'], b'NAP_BATTERY_ZLUDA_DIR'):
    raise SystemExit('Refusing to signal a filter outside this test graph')
if action == 'lost':
    signal.pidfd_send_signal(filter_fd, signal.SIGUSR1)
    sys.exit(0)
if action != 'crash' or os.environ['NAP_TEST_HYBRID'] != 'battery' or Path('test-ac').read_text().strip() != '0':
    raise SystemExit('Worker crash requires the isolated battery test')
targets = workers()
if len(targets) != 1:
    raise SystemExit('Expected exactly one private AMD renderer')
old = targets.pop()
worker_fd = os.pidfd_open(old)
if workers() != {old}:
    raise SystemExit('Worker changed before fault injection')
signal.pidfd_send_signal(worker_fd, signal.SIGKILL)
deadline = time.monotonic() + 15
while time.monotonic() < deadline:
    replacement = workers()
    if len(replacement) == 1 and old not in replacement:
        print(f'Private ZLUDA worker replaced: {old} → {replacement.pop()}')
        break
    time.sleep(.05)
else:
    raise SystemExit('Private filter did not replace the failed renderer')
PY
}

initial=amd
if [[ $NAP_TEST_HYBRID == 1 ]]; then initial=nvidia; fi
sample dry "$initial" bypass
"$exe" --switch apex-horizon
sample horizon "$initial" apex-horizon
if [[ $NAP_TEST_HYBRID == 1 ]]; then
    power 0
    sample unplugged amd apex-horizon
    for _ in {1..3}; do
        power 1
        sleep 0.5
        matches amd apex-horizon ok
        power 0
        sleep 0.4
        matches amd apex-horizon ok
    done
    power 1
    sample reconnected nvidia apex-horizon
else
    inject crash
    sample recovered amd apex-horizon
fi

# Only signal this private filter. In battery mode the protective latch must
# already be visible before we ever simulate a connected adapter.
inject lost
sample fault amd apex-horizon lost
power 1
sleep 3.5
sample latched amd apex-horizon lost
"$exe" --switch bypass
sample restored amd bypass lost
kill -TERM "$player" "$recorder"
wait "$player" || true
wait "$recorder" || true
kill -TERM "$filter"
wait "$filter"
[[ ! -S pw-gpudap.sock && $(pactl get-default-sink) == TestHeadphones ]]

python - <<'PY'
from array import array
from pathlib import Path

pcm = array('f', Path('continuous.pcm').read_bytes())
levels = {}
for line in Path('marks').read_text().splitlines():
    label, size = line.split()
    end = int(size) // 8 * 2
    assert 19200 <= end <= len(pcm), (label, end, len(pcm))
    # Each stable checkpoint ends with 200 ms of the same panned 1200 Hz tone.
    levels[label] = [max(map(abs, pcm[end - 19200 + ch:end:2])) for ch in (0, 1)]
print('Stereo peaks', levels)
for label, peaks in levels.items():
    for ch, dry in enumerate([.2, .1]):
        if label in ('dry', 'restored'):
            assert abs(peaks[ch] - dry) < .0001, (label, ch, peaks)
        else:
            assert abs(peaks[ch] - dry) > .001, (label, ch, peaks)
            assert abs(peaks[ch] - levels['horizon'][ch]) < .001, (label, ch, peaks)
# Check the entire handover, including temporary aligned dry audio during
# simulated device loss. Ignore recorder startup and shutdown transients.
for i in range(19200, len(pcm) - 1920, 960):
    for ch in (0, 1):
        peak = max(map(abs, pcm[i + ch:i + 960:2]))
        assert .005 < peak < 1, (i // 2, ch, peak)
PY
echo "PASS hybrid ($NAP_TEST_HYBRID) stable sink and socket, preset transitions, stereo continuity and NVIDIA loss"
