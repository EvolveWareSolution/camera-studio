#!/usr/bin/env bash
# Build and install Camera Studio for the current user.
# Supports Debian-based (apt), Arch-based (pacman) and Fedora / RHEL-based (dnf) distributions.
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "Error: $*" >&2; exit 1; }
warn() { echo "Warning: $*" >&2; }

# --check only looks the package names up and changes nothing.
check=0
[ "${1:-}" != "--check" ] || check=1

if [ "$check" = 0 ]; then
  [ "$(id -u)" -ne 0 ] || die "run this as your normal user, not with sudo; it asks for the password when needed."
  [ ! -e /run/ostree-booted ] || die "immutable (ostree) systems are not supported; use a distrobox/toolbox or a regular system."

fi

OS_RELEASE="${OS_RELEASE:-/etc/os-release}"
[ -r "$OS_RELEASE" ] || die "cannot read $OS_RELEASE"
ids="$(. "$OS_RELEASE"; echo "${ID:-} ${ID_LIKE:-}")"
case " $ids " in
  *" debian "*|*" ubuntu "*) family=debian ;;
  *" arch "*) family=arch ;;
  *" fedora "*|*" rhel "*|*" centos "*) family=rpm ;;
  *) die "unsupported distribution ($ids): needs an apt, pacman or dnf based system." ;;
esac

# Each entry below is a package name; "a|b" means: use the first name this system knows.
# The names are looked up in the distribution's repositories before installing.
available() {
  case $family in
    debian) apt-get install -s "$1" >/dev/null 2>&1 ;;
    arch) pacman -Si "$1" >/dev/null 2>&1 || pacman -Sg "$1" >/dev/null 2>&1 ;;
    rpm) dnf -q list "$1" >/dev/null 2>&1 ;;
  esac
}

# Sets FOUND to the usable names and MISSING to the entries with none.
resolve() {
  local entry name names hit
  FOUND=() MISSING=()
  for entry in "$@"; do
    hit=""
    IFS='|' read -r -a names <<<"$entry"
    for name in "${names[@]}"; do
      if available "$name"; then hit=$name; break; fi
    done
    if [ -n "$hit" ]; then FOUND+=("$hit"); else MISSING+=("$entry"); fi
  done
}

package_lists() {
  case $family in
    debian)
      read -r -d '' -a REQUIRED < <(cat packaging/build-deps.txt packaging/runtime-deps.txt) || true
      OPTIONAL=("linux-headers-$(uname -r)" libvulkan1 mesa-vulkan-drivers mesa-va-drivers "intel-media-va-driver|i965-va-driver") ;;
    arch)
      # Headers must match the installed kernel (linux, linux-lts, linux-zen, ...).
      local kernel=linux f
      f="/usr/lib/modules/$(uname -r)/pkgbase"
      [ ! -r "$f" ] || kernel="$(cat "$f")"
      REQUIRED=(base-devel pkgconf qt6-base qt6-declarative qt6-svg
        gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-va gst-plugins-ugly gst-libav
        systemd-libs hidapi libpulse)
      OPTIONAL=("$kernel-headers" v4l2loopback-dkms gst-plugin-pipewire android-tools gphoto2 noto-fonts intel-media-driver vulkan-icd-loader) ;;
    rpm)
      REQUIRED=(gcc gcc-c++ make "pkgconf-pkg-config|pkgconf"
        qt6-qtbase-devel qt6-qtdeclarative-devel qt6-qtsvg
        gstreamer1-devel gstreamer1-plugins-base-devel
        gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free
        gstreamer1-plugins-ugly "gstreamer1-plugin-libav|gstreamer1-libav"
        systemd-devel hidapi-devel)
      OPTIONAL=(gstreamer1-plugins-bad-freeworld pipewire-gstreamer
        akmod-v4l2loopback "kernel-devel-$(uname -r)|kernel-devel"
        android-tools gphoto2 pulseaudio-utils
        vulkan-loader mesa-vulkan-drivers
        mesa-va-drivers "libva-intel-media-driver|intel-media-driver"
        "google-noto-sans-arabic-fonts|google-noto-sans-arabic-vf-fonts") ;;
  esac
}

# x264, v4l2loopback and some codecs are only in RPM Fusion (third-party).
enable_rpm_repos() {
  local dnf="sudo dnf install -y" fedora rhel
  fedora="$(rpm -E '%{?fedora}')"
  rhel="$(rpm -E '%{?rhel}')"
  echo "Enabling the RPM Fusion 'free' repository (needed for x264 and the virtual camera)."
  if [ -n "$fedora" ]; then
    rpm -q rpmfusion-free-release >/dev/null 2>&1 ||
      $dnf "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$fedora.noarch.rpm"
  elif [ -n "$rhel" ]; then
    rpm -q epel-release >/dev/null 2>&1 || $dnf epel-release ||
      $dnf "https://dl.fedoraproject.org/pub/epel/epel-release-latest-$rhel.noarch.rpm"
    # CRB holds many -devel packages; its name differs on RHEL itself.
    $dnf dnf-plugins-core
    sudo /usr/bin/crb enable 2>/dev/null ||
      sudo dnf config-manager --set-enabled crb 2>/dev/null ||
      sudo subscription-manager repos --enable "codeready-builder-for-rhel-$rhel-$(uname -m)-rpms" ||
      warn "could not enable the CRB repository"
    rpm -q rpmfusion-free-release >/dev/null 2>&1 ||
      $dnf "https://mirrors.rpmfusion.org/free/el/rpmfusion-free-release-$rhel.noarch.rpm"
  else
    die "cannot tell the Fedora / RHEL release"
  fi
}

package_lists

if [ "$check" = 1 ]; then
  resolve "${REQUIRED[@]}"
  echo "Required, found: ${FOUND[*]:-none}"
  echo "Required, missing: ${MISSING[*]:-none}"
  failed=${#MISSING[@]}
  resolve "${OPTIONAL[@]}"
  echo "Optional, found: ${FOUND[*]:-none}"
  echo "Optional, missing: ${MISSING[*]:-none}"
  [ "$family" != rpm ] || echo "Note: packages from RPM Fusion / EPEL show as missing until those repositories are enabled."
  [ "$failed" -eq 0 ]
  exit
fi

# Refresh the package lists first, so the lookup is accurate.
case $family in
  debian) sudo apt-get update; install=(sudo apt-get install -y) ;;
  # -Syu, because partial upgrades are not supported on Arch.
  arch) sudo pacman -Syu --noconfirm; install=(sudo pacman -S --needed --noconfirm) ;;
  rpm) enable_rpm_repos; install=(sudo dnf install -y) ;;
esac

resolve "${REQUIRED[@]}"
[ "${#MISSING[@]}" -eq 0 ] || die "required packages not found in your repositories: ${MISSING[*]}"
"${install[@]}" "${FOUND[@]}"

# Optional packages are installed one at a time, so a failure does not stop the install.
resolve "${OPTIONAL[@]}"
[ "${#MISSING[@]}" -eq 0 ] || warn "not available, skipped: ${MISSING[*]}"
for p in "${FOUND[@]}"; do
  "${install[@]}" "$p" || warn "could not install $p"
done
# Fedora / RHEL: build the kernel module now instead of at the next boot.
if [ "$family" = rpm ] && command -v akmods >/dev/null; then sudo akmods --force || true; fi

# Rust 1.96 or newer is needed; many distributions ship an older one.
rust_ok() {
  local v major minor
  v="$(cargo --version 2>/dev/null | awk '{print $2}')" || return 1
  IFS=. read -r major minor _ <<<"$v"
  [ -n "${minor:-}" ] && { [ "$major" -gt 1 ] || [ "$minor" -ge 96 ]; }
}
export PATH="$HOME/.cargo/bin:$PATH"
if ! rust_ok; then
  echo "Installing Rust with rustup."
  if command -v rustup >/dev/null; then
    rustup default stable && rustup update stable
  else
    command -v curl >/dev/null || "${install[@]}" curl
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  fi
  rust_ok || die "Rust 1.96 or newer is still not available; see https://rustup.rs"
fi

if [ -z "${QMAKE:-}" ]; then
  for q in /usr/lib/qt6/bin/qmake /usr/lib64/qt6/bin/qmake /usr/bin/qmake6 /usr/bin/qmake-qt6; do
    [ -x "$q" ] && { QMAKE=$q; break; }
  done
fi
[ -n "${QMAKE:-}" ] || die "Qt 6 qmake not found; set QMAKE=/path/to/qmake"
export QMAKE
cargo build --release

# Create the virtual camera now and after every reboot.
echo v4l2loopback | sudo tee /etc/modules-load.d/camera-studio.conf >/dev/null
echo 'options v4l2loopback video_nr=10 card_label="Camera Studio" exclusive_caps=1' | sudo tee /etc/modprobe.d/camera-studio.conf >/dev/null
sudo modprobe v4l2loopback ||
  warn "could not load v4l2loopback. Reboot and try again; with Secure Boot on, the module must also be signed (MOK)."

share="$HOME/.local/share"
install -Dm755 target/release/camera-studio "$HOME/.local/bin/camera-studio"
install -Dm644 -t "$share/camera-studio/models" models/*
mkdir -p "$share/applications"
install -Dm644 packaging/icon.svg "$share/icons/hicolor/scalable/apps/camera-studio.svg"
cat > "$share/applications/camera-studio.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Camera Studio
Exec="$HOME/.local/bin/camera-studio"
Icon=camera-studio
Categories=AudioVideo;
DESKTOP
# Phones on the local network connect to TCP 47800.
if command -v firewall-cmd >/dev/null && sudo firewall-cmd --state >/dev/null 2>&1; then
  warn "firewalld is on. For Wi-Fi phones: sudo firewall-cmd --permanent --add-port=47800/tcp && sudo firewall-cmd --reload"
elif command -v ufw >/dev/null && [[ $(sudo ufw status) == "Status: active"* ]]; then
  warn "ufw is on. For Wi-Fi phones: sudo ufw allow 47800/tcp"
fi
echo "Installed. Run: camera-studio"
