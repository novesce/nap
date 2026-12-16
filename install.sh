#!/usr/bin/env bash
# Install for the current user. Routing changes only with an explicit flag.
set -euo pipefail
cd "$(dirname -- "${BASH_SOURCE[0]}")"
build=yes
gui=no
route=no
for flag in "$@"; do
    case "$flag" in
        --no-build) build=no ;;
        --gui) gui=yes ;;
        --headphones|--outputs)
            [[ $route == no ]] || { echo 'Select a single routing mode.' >&2; exit 2; }
            route=$flag ;;
        -h|--help)
            echo 'Usage: ./install.sh [--no-build] [--gui] [--outputs | --headphones]'
            echo 'Install NAP in ~/.local/bin. --gui adds the Qt 6 desktop app.'
            echo 'nap-atmos also uses ffmpeg and ffprobe to import local MP4 and Matroska files.'
            echo '--outputs enables automatic stereo routing at login.'
            echo '--headphones keeps an existing selection or pins the current Bluetooth output.'
            exit 0 ;;
        *) echo "Unknown option $flag. See ./install.sh --help." >&2; exit 2 ;;
    esac
done

commands=(pw-nap nap-harness nap-dynamics nap-tune nap-headphones nap-atmos)
options=()
if [[ $gui == yes ]]; then
    commands+=(nap-gui)
    options+=(--workspace)
fi
if [[ $build == yes ]]; then
    cargo build --release --locked "${options[@]}"
fi
bin=$HOME/.local/bin
release=${CARGO_TARGET_DIR:-target}/release
for cmd in "${commands[@]}"; do
    [[ -x "$release/$cmd" ]] || { echo "Missing $release/$cmd. Build without --no-build." >&2; exit 1; }
done
if [[ $route != no || $gui == yes ]]; then
    for cmd in systemctl pw-link pactl; do
        command -v "$cmd" >/dev/null || { echo "Missing $cmd for desktop routing." >&2; exit 1; }
    done
fi

# Publish complete files so running processes can keep their original inode.
install_file() {
    local source=$1 dest=$2 mode=$3 temp
    mkdir -p "$(dirname -- "$dest")"
    temp=$(mktemp "$dest.XXXXXXXX")
    install -m "$mode" "$source" "$temp"
    mv -fT "$temp" "$dest"
}
for cmd in "${commands[@]}"; do
    install_file "$release/$cmd" "$bin/$cmd" 755
done
echo "Installed ${commands[*]} in $bin"
if [[ $route == no && $gui == no ]]; then exit 0; fi

config_home=${XDG_CONFIG_HOME:-$HOME/.config}
config=$config_home/nap/headphones.conf
legacy=$config_home/gpudap/headphones.conf
units=$config_home/systemd/user
unit=pw-nap.service
# Keep the active unit identity for upgrades. Never start a second router.
if [[ -f "$units/pw-gpudap.service" && ! -L "$units/pw-gpudap.service" ]]; then
    unit=pw-gpudap.service
fi
if [[ ! -f "$config" && -f "$legacy" ]]; then
    install_file "$legacy" "$config" 600
fi
if [[ $route == --headphones && ! -f "$config" ]]; then
    device=$(pactl get-default-sink)
    if [[ ! $device =~ ^bluez_output\.[A-Za-z_0-9-]+\.[0-9]+$ ]]; then
        echo 'Select your physical stereo Bluetooth output first or use --outputs.' >&2
        exit 1
    fi
    mkdir -p "$(dirname -- "$config")"
    (umask 077 && printf 'NAP_DEVICE=%s\nNAP_PRESET=apex-clarity-deep\n' "${device%.*}" > "$config")
fi
install_file desktop/pw-nap.service "$units/$unit" 644
if [[ $gui == yes ]]; then
    data=${XDG_DATA_HOME:-$HOME/.local/share}
    install_file desktop/nap-gui.svg "$data/icons/hicolor/scalable/apps/nap-gui.svg" 644
    # The menu's PATH may omit ~/.local/bin. Quote the desktop Exec argument.
    entry=$(mktemp)
    trap 'rm -f "$entry"' EXIT
    path=$(printf %s "$bin/nap-gui" | sed -e 's/\\/\\\\\\\\/g' -e 's/["$`]/\\\\&/g' -e 's/%/%%/g')
    while IFS= read -r line; do
        if [[ $line == Exec=* ]]; then printf 'Exec="%s"\n' "$path"
        else printf '%s\n' "$line"; fi
    done < desktop/nap-gui.desktop > "$entry"
    install_file "$entry" "$data/applications/nap-gui.desktop" 644
    echo 'Installed NAP in your application menu.'
fi
if [[ $route == no ]]; then
    if [[ -S ${XDG_RUNTIME_DIR:-/nonexistent}/bus ]]; then systemctl --user daemon-reload; fi
    exit 0
fi
if [[ $route == --outputs ]]; then
    "$bin/nap-headphones" --set-output auto
fi
systemctl --user daemon-reload
systemctl --user enable --now "$unit"
echo "Enabled $unit. To load an upgrade immediately, restart it with systemctl --user restart $unit."
