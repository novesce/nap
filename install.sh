#!/usr/bin/env bash
# Install NAP for the current user. Only --headphones changes login routing.
set -euo pipefail
cd "$(dirname -- "${BASH_SOURCE[0]}")"
build=yes
route=no
for flag in "$@"; do
    case "$flag" in
        --no-build) build=no ;;
        --headphones) route=yes ;;
        -h|--help)
            echo 'Usage: ./install.sh [--no-build] [--headphones]'
            echo 'Install NAP in ~/.local/bin. --headphones enables the login service.'
            exit 0 ;;
        *) echo "Unknown option $flag. See ./install.sh --help." >&2; exit 2 ;;
    esac
done

if [[ $build == yes ]]; then
    cargo build --release --locked --workspace
fi
bin=$HOME/.local/bin
release=${CARGO_TARGET_DIR:-target}/release
for cmd in pw-nap nap-harness; do
    if [[ ! -x "$release/$cmd" ]]; then
        echo "Missing $release/$cmd. Run ./install.sh to build it." >&2
        exit 1
    fi
done

# Rename complete files into place so an existing audio process keeps its inode.
install_file() {
    local source=$1 dest=$2 mode=$3 temp
    mkdir -p "$(dirname -- "$dest")"
    temp=$(mktemp "$dest.XXXXXXXX")
    install -m "$mode" "$source" "$temp"
    mv -fT "$temp" "$dest"
}
for cmd in pw-nap nap-harness; do
    install_file "$release/$cmd" "$bin/$cmd" 755
done
echo "Installed pw-nap and nap-harness in $bin"
if [[ $route == no ]]; then exit 0; fi

for cmd in python3 systemctl pw-link pactl; do
    command -v "$cmd" >/dev/null || { echo "Missing $cmd for headphone routing." >&2; exit 1; }
done
config=$HOME/.config/nap/headphones.conf
legacy=$HOME/.config/gpudap/headphones.conf
units=$HOME/.config/systemd/user
unit=pw-nap.service
# Keep the active unit identity for upgrades. Never start a second router.
if [[ -f "$units/pw-gpudap.service" && ! -L "$units/pw-gpudap.service" ]]; then
    unit=pw-gpudap.service
fi
if [[ ! -f "$config" ]]; then
    if [[ -f "$legacy" ]]; then
        install_file "$legacy" "$config" 600
    else
        device=$(pactl get-default-sink)
        if [[ ! $device =~ ^bluez_output\.[A-Za-z_0-9-]+\.[0-9]+$ ]]; then
            echo 'Select your physical Bluetooth stereo output first, then run ./install.sh --no-build --headphones.' >&2
            exit 1
        fi
        mkdir -p "$(dirname -- "$config")"
        (umask 077 && printf 'NAP_DEVICE=%s\nNAP_PRESET=samsung-music-tactile\n' "${device%.*}" > "$config")
    fi
fi
install_file desktop/nap-headphones "$bin/nap-headphones" 755
install_file desktop/pw-nap.service "$units/$unit" 644
systemctl --user daemon-reload
systemctl --user enable --now "$unit"
echo "Enabled $unit with $config. An existing stream keeps its current build until the next service start."
