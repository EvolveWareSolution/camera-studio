#!/usr/bin/env bash
# Remove Camera Studio. Recordings and distribution packages are kept.
#   --keep-config  keep settings, presets, stream keys and phone pairing
#   --yes          do not ask for confirmation
set -euo pipefail

die() { echo "Error: $*" >&2; exit 1; }
[ "$(id -u)" -ne 0 ] || die "run this as your normal user, not with sudo."

keep=0 yes=0
for a in "$@"; do
  case $a in
    --keep-config) keep=1 ;;
    --yes) yes=1 ;;
    *) die "unknown option: $a" ;;
  esac
done

config="${XDG_CONFIG_HOME:-$HOME/.config}"
share="$HOME/.local/share"
if [ "$yes" = 0 ]; then
  [ "$keep" = 1 ] || echo "This also deletes your settings, presets, stream keys and phone pairing."
  read -r -p "Remove Camera Studio? [y/N] " answer || answer=""
  [[ $answer == [yY]* ]] || { echo "Cancelled."; exit 0; }
fi

# Process names are cut to 15 characters.
pkill -u "$(id -u)" -x camera-studio 2>/dev/null && sleep 1 || true

# The virtual microphone stays loaded if the app did not exit cleanly.
if command -v pactl >/dev/null; then
  { pactl list short modules 2>/dev/null || true; } |
    awk '/(sink_name|source_name)=camera_studio/ {print $1}' | sort -rn |
    while read -r id; do pactl unload-module "$id" || true; done
fi

rm -f "$share/icons/hicolor/scalable/apps/camera-studio.svg" "$HOME/.local/bin/camera-studio" "$share/applications/camera-studio.desktop" "$config/autostart/camera-studio.desktop"
rm -rf "$share/camera-studio"
[ "$keep" = 1 ] || rm -rf "$config/camera-studio"

# Virtual camera settings created by install.sh.
if [ -e /etc/modules-load.d/camera-studio.conf ] || [ -e /etc/modprobe.d/camera-studio.conf ]; then
  sudo rm -f /etc/modules-load.d/camera-studio.conf /etc/modprobe.d/camera-studio.conf
fi
# Unload the module only if the loaded camera is ours.
if grep -qsx "Camera Studio" /sys/class/video4linux/*/name; then
  sudo modprobe -r v4l2loopback || echo "The virtual camera is in use; it will be gone after a reboot."
fi

echo "Camera Studio was removed."
echo "Kept: your recordings (default: ~/Videos/Camera Studio) and the installed distribution packages."
