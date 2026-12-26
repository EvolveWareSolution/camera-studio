#!/usr/bin/env bash
# Build an AppImage from the release binary. usage: build-appimage.sh VERSION OUTDIR
# Needs Qt 6 and GStreamer installed, and network access to fetch linuxdeploy (or set LINUXDEPLOY_DIR).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
desktop="$(cd "$here/../.." && pwd)"
version="$1"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/AppDir"

tools="${LINUXDEPLOY_DIR:-$work/tools}"
mkdir -p "$tools"
for t in linuxdeploy linuxdeploy-plugin-qt; do
  f="$tools/$t-x86_64.AppImage"
  [ -x "$f" ] || { curl -fsSL -o "$f" "https://github.com/linuxdeploy/$t/releases/download/continuous/$t-x86_64.AppImage"; chmod +x "$f"; }
done

"$here/stage.sh" "$app"

# GStreamer plugins the app uses. "name?" is skipped when this system does not have it.
plugdir="$(pkg-config --variable=pluginsdir gstreamer-1.0)"
scanner="$(pkg-config --variable=pluginscannerdir gstreamer-1.0)/gst-plugin-scanner"
mkdir -p "$app/usr/lib/gstreamer-1.0"
for p in coreelements app videoconvertscale videorate audioconvert audioresample volume typefindfunctions playback \
  videoparsersbad audioparsers libav x264 isomp4 matroska flv rtmp2 pulseaudio ximagesrc video4linux2 jpeg \
  x265? pipewire? nvcodec? va?; do
  f="$plugdir/libgst${p%\?}.so"
  if [ -f "$f" ]; then
    cp "$f" "$app/usr/lib/gstreamer-1.0/"
  elif [[ $p != *\? ]]; then
    echo "missing GStreamer plugin: $p" >&2
    exit 1
  fi
done
install -Dm755 "$scanner" "$app/usr/libexec/gst-plugin-scanner"

# Point GStreamer at the bundled plugins, with a registry separate from the system's.
mkdir -p "$app/apprun-hooks"
cat > "$app/apprun-hooks/gstreamer.sh" <<'HOOK'
export GST_PLUGIN_SYSTEM_PATH_1_0="$APPDIR/usr/lib/gstreamer-1.0"
export GST_PLUGIN_SCANNER_1_0="$APPDIR/usr/libexec/gst-plugin-scanner"
export GST_REGISTRY_1_0="${XDG_CACHE_HOME:-$HOME/.cache}/camera-studio/gstreamer.bin"
HOOK

export APPIMAGE_EXTRACT_AND_RUN=1 # works without FUSE (containers, CI)
export QML_SOURCES_PATHS="$desktop/qml"
export QMAKE="${QMAKE:-/usr/lib/qt6/bin/qmake}"
export LDAI_OUTPUT="$out/camera-studio-$version-x86_64.AppImage"
export OUTPUT="$LDAI_OUTPUT"
"$tools/linuxdeploy-x86_64.AppImage" --appdir "$app" \
  --deploy-deps-only "$app/usr/lib/gstreamer-1.0" \
  --deploy-deps-only "$app/usr/libexec/gst-plugin-scanner" \
  --desktop-file "$app/usr/share/applications/camera-studio.desktop" \
  --plugin qt --output appimage
