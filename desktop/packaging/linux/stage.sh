#!/usr/bin/env bash
# Put the built program, models and system files under a package root.
# usage: stage.sh DESTDIR   (run "cargo build --release" first)
set -euo pipefail
desktop="$(cd "$(dirname "$0")/../.." && pwd)"
d="$1"
bin="${CARGO_TARGET_DIR:-$desktop/target}/release/camera-studio"

install -Dm755 "$bin" "$d/usr/bin/camera-studio"
install -Dm644 -t "$d/usr/share/camera-studio/models" "$desktop"/models/*
install -Dm644 "$desktop/packaging/icon.png" "$d/usr/share/icons/hicolor/512x512/apps/camera-studio.png"
install -Dm644 "$desktop/packaging/icon.svg" "$d/usr/share/icons/hicolor/scalable/apps/camera-studio.svg"
install -Dm644 "$desktop/packaging/linux/camera-studio.desktop" "$d/usr/share/applications/camera-studio.desktop"
install -Dm644 "$desktop/../LICENSE" "$d/usr/share/licenses/camera-studio/LICENSE"
install -Dm644 "$desktop/../LICENSE" "$d/usr/share/doc/camera-studio/copyright"
# Virtual camera: load v4l2loopback at boot with our name.
install -d "$d/usr/lib/modules-load.d" "$d/usr/lib/modprobe.d"
echo v4l2loopback > "$d/usr/lib/modules-load.d/camera-studio.conf"
echo 'options v4l2loopback video_nr=10 card_label="Camera Studio" exclusive_caps=1' > "$d/usr/lib/modprobe.d/camera-studio.conf"
