#!/usr/bin/env bash
# Build a .deb from the release binary. usage: build-deb.sh VERSION OUTDIR
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
version="$1"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
work="$(mktemp -d)"
root="$work/root"
"$here/stage.sh" "$root"
arch="$(dpkg --print-architecture)"

# Library dependencies are read from the binary; plugins and QML modules are listed by hand.
mkdir "$work/debian" && touch "$work/debian/control"
libs="$(cd "$work" && dpkg-shlibdeps -O root/usr/bin/camera-studio | sed 's/^shlibs:Depends=//')"
extra="$(tr -s ' \n' '\n' < "$here/../runtime-deps.txt" | grep -E '^(qml6-|libqt6svg6|gstreamer1\.0-(plugins|libav|pulseaudio|x$)|pulseaudio-utils)' | paste -sd, | sed 's/,/, /g')"

mkdir "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: camera-studio
Version: $version
Architecture: $arch
Maintainer: Peter Hamilton <357018517+EvolveWareSolution@users.noreply.github.com>
Section: video
Priority: optional
Homepage: https://github.com/EvolveWareSolution
Depends: $libs, $extra
Recommends: v4l2loopback-dkms, adb, gphoto2, gstreamer1.0-pipewire, fonts-noto-core, mesa-va-drivers, intel-media-va-driver, libvulkan1, mesa-vulkan-drivers
Description: Use a phone, webcam or DSLR as a studio camera
 Scenes, effects, recording, streaming and a virtual camera.
CONTROL
dpkg-deb --build --root-owner-group "$root" "$out/camera-studio_${version}_${arch}.deb"
rm -rf "$work"
