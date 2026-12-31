<div align="center">

<img src="desktop/packaging/icon.svg" width="96" alt="Camera Studio icon">

# Camera Studio

**Turn an Android phone, webcam or DSLR into a studio camera for Linux and Windows.**

[![build](https://github.com/EvolveWareSolution/camera-studio/actions/workflows/build.yml/badge.svg)](https://github.com/EvolveWareSolution/camera-studio/actions/workflows/build.yml)
![version](https://img.shields.io/badge/version-0.2.3-blue)
![platforms](https://img.shields.io/badge/desktop-Linux%20%7C%20Windows-informational)
![phone](https://img.shields.io/badge/phone-Android%2011%2B-3ddc84)

[Features](#features) · [Screenshots](#screenshots) · [Install](#install) · [Connect a phone](#connect-a-phone) · [Usage](#usage)

<img src="docs/screenshots/main.png" alt="Camera Studio main window in the Neon theme">

</div>

## Features

| | |
|---|---|
| **Sources** | Phone over USB or Wi-Fi, webcam, DSLR / mirrorless, screen capture |
| **Scenes** | Ready-made and custom scenes, picture in picture, split view, text, image, GIF and web overlays |
| **Image** | Lens, zoom, focus, exposure, white balance, presets, auto framing |
| Effects | Background blur or replacement, retouch, spotlight, low-light compensation, AR effects |
| **Audio** | Phone or computer microphone, noise suppression, virtual microphone |
| **Output** | Virtual camera, recording (MP4 / MKV, H.264 / HEVC), RTMP streaming |
| **Interface** | Eight color themes, English and Persian (right-to-left), Stream Deck support |

## Screenshots

| Background blur | Settings |
|---|---|
| ![Effects panel](docs/screenshots/effects.png) | ![Settings dialog](docs/screenshots/settings.png) |
| **Persian, right-to-left** | **Light theme** |
| ![Persian interface](docs/screenshots/persian.png) | ![Light theme](docs/screenshots/light.png) |

<sub>Taken on Linux with a simulated phone. The person in the video is an AI-generated image.</sub>

## Project status

Early release. The desktop app is tested on Ubuntu 24.04 with a simulated phone. The Windows build, the Android app
and real camera hardware have not been tested yet.

## Install

### Packages

Download from the [Releases](https://github.com/EvolveWareSolution/camera-studio/releases) page. The background blur
and face models are included.

| File | For | Install |
|---|---|---|
| `.AppImage` | Distributions from 2024 or newer (glibc 2.39+) | `chmod +x camera-studio-*.AppImage`, then run it |
| `.deb` | Ubuntu 24.04+, Debian 13+ | `sudo apt install ./camera-studio_*.deb` |
| `.rpm` | Current Fedora, with RPM Fusion enabled | `sudo dnf install ./camera-studio-*.rpm` |
| `.pkg.tar.zst` | Arch-based | `sudo pacman -U camera-studio-*.pkg.tar.zst` |

The AppImage does not set up the system: the virtual camera (v4l2loopback), `adb` and `gphoto2` come from your
distribution. With the other packages, reboot once so the virtual camera is loaded. To build from source instead:

### Linux

Needs Rust 1.96 or newer; the install script installs it with [rustup](https://rustup.rs) if it is missing.

```sh
git clone https://github.com/EvolveWareSolution/camera-studio.git
cd camera-studio
desktop/packaging/install.sh
camera-studio
```

| Distribution family | Notes |
|---|---|
| Debian, Ubuntu (apt) | Needs Qt 6 |
| Arch (pacman) | Does a full system upgrade |
| Fedora, RHEL (dnf) | Enables RPM Fusion and, on RHEL, EPEL |

- `desktop/packaging/install.sh --check` lists the packages your repositories have, without installing.
- `desktop/packaging/uninstall.sh` removes the app (`--keep-config` keeps settings). Recordings and distribution packages are kept.
- Virtual camera: **Settings > Devices > Reinstall virtual camera** loads v4l2loopback. Other apps then see the camera
  "Camera Studio" and the microphone "CameraStudioMic".
- Without a window: `camera-studio --headless source.webcam=true`, then pipe `key=value` lines to stdin.

### Windows

Download `camera-studio-windows` from a run of the `build` workflow: it is a normal installer
(Windows 10/11, 64-bit). It is not code-signed, so SmartScreen warns before running it.

- Virtual camera: the installer registers the Unity Capture DirectShow filter (MIT) as "Camera Studio".
  Apps that only use Media Foundation (for example the Windows Camera app) do not list it.
- Virtual microphone: install VB-Audio Cable, then pick "CABLE Output" in the other app.
- USB phone: needs Google's platform-tools (adb) on PATH or in the Android SDK folder.
- DSLR: use an HDMI capture card or the maker's webcam tool, then turn on "Webcam".
- The bundled GStreamer includes x264 (GPL); distributing the installer means following the GPL.

## Connect a phone

Get the APK from a run of the `build` workflow.
Or open `android/` in Android Studio. Android 11 or newer.

- Wi-Fi: "Pair a phone" on the computer, "Scan code" on the phone. Allow TCP 47800 in the firewall.
- USB: enable USB debugging, plug in, then "Pair a phone"; confirm on the phone.

## Sources

- Webcam: any V4L2 device.
- DSLR / mirrorless: USB (PTP) through gphoto2 live view; the camera must support it.
  HDMI capture cards appear as a webcam.
- Screen: X11, or Wayland through the desktop portal.

## Streaming

Put server URL and stream key in Settings > Stream, enable the destination in the Live tab, press "Go live".
Kick, Instagram and Custom RTMP need the server URL from the platform. Keys are stored in
`~/.config/camera-studio/stream.json` (readable only by you).

## Usage

- Settings > General > Color theme: Graphite, Midnight, Forest, Violet, Rose, Amber, Light, Neon. The phone follows it.
- Drag overlays on the preview to move them. Right-click a scene to delete it.
- Layers of kind `camera` take `0` (first source) or `1` (second source).
- Ctrl+R record, Ctrl+M mute.
- Settings > Video > Video decoding: "Auto" decodes the phone's video on the GPU (VA-API, NVDEC or Direct3D 11)
  and falls back to the CPU. The status line shows which is in use. On Fedora, H.264 through VA-API on AMD needs
  `mesa-va-drivers-freeworld` from RPM Fusion.
- Settings > Video > Picture processing: "Auto" puts the picture together on the GPU (Vulkan, Direct3D 12 or
  OpenGL) and falls back to the CPU. This covers the effects, the background and face models and turning the
  picture. It also converts the colours of the phone's video, so the CPU does not have to. If the colours look
  wrong, start the program with `CAMERA_STUDIO_CPU_COLOR=1`.
- Linux virtual camera: its colour conversion runs on the GPU too. If an application stops seeing the camera,
  start the program with `CAMERA_STUDIO_VCAM_GPU=0`.
  Developers can compare the two paths with `CAMERA_STUDIO_GPU_TESTS=1 cargo test --release`.
- With "Keep running in the tray" on, closing hides the window. GNOME needs the AppIndicator
  extension to show the tray icon; without it, turn this setting off.

## Troubleshooting

### "could not load v4l2loopback"

The virtual camera needs the v4l2loopback kernel module. **Reinstall virtual camera** in Settings only loads it; it
does not install anything.

**1. Install the module**

| Distribution | Commands |
|---|---|
| Fedora (RPM Fusion) | `sudo dnf install akmod-v4l2loopback v4l2loopback kernel-devel-$(uname -r)`, then `sudo akmods --force` |
| Debian, Ubuntu | `sudo apt install v4l2loopback-dkms linux-headers-$(uname -r)` |
| Arch | `sudo pacman -S v4l2loopback-dkms` and the headers of your kernel (`linux-headers`, `linux-lts-headers`, ...) |

On Fedora, enable RPM Fusion first:

```sh
sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm
```

**2. Load it**

```sh
sudo modprobe v4l2loopback video_nr=10 card_label="Camera Studio" exclusive_caps=1
```

If this reports `Key was rejected by service`, Secure Boot is on and the module is not signed with an enrolled key.
The steps below are for Fedora.

**3a. Sign with a new key**

```sh
sudo dnf install kmodtool akmods mokutil openssl
sudo kmodgenca -a
sudo mokutil --import /etc/pki/akmods/certs/public_key.der   # choose a one-time password
sudo reboot
```

On the blue MOK screen (press a key when it appears) choose **Enroll MOK > Continue > Yes**, type the password
(nothing is shown while typing), then **Reboot**. Then run:

```sh
sudo akmods --force --rebuild --akmod v4l2loopback
```

and load the module (step 2).

**3b. Or use a key you already enrolled**

For example the DKMS key that signs your NVIDIA modules. Do not run `kmodgenca` in this case. Its default location is
`/var/lib/dkms/`; a custom one is set in `/etc/dkms/framework.conf` (`mok_signing_key`, `mok_certificate`).

```sh
mokutil --test-key /var/lib/dkms/mok.pub      # should say it is already enrolled
ls -l /etc/pki/akmods/certs /etc/pki/akmods/private   # note the current links, to undo this later

sudo install -o root -g akmods -m 640 /var/lib/dkms/mok.pub /etc/pki/akmods/certs/dkms.der
sudo install -o root -g akmods -m 640 /var/lib/dkms/mok.key /etc/pki/akmods/private/dkms.priv
sudo ln -sfn /etc/pki/akmods/certs/dkms.der /etc/pki/akmods/certs/public_key.der
sudo ln -sfn /etc/pki/akmods/private/dkms.priv /etc/pki/akmods/private/private_key.priv
sudo akmods --force --rebuild --akmod v4l2loopback
```

Then load the module (step 2). The private key must not have a passphrase, or automatic signing fails.

- Other enrolled keys and DKMS modules are not affected.
- From now on akmods signs all of its modules with this key, including later rebuilds after kernel updates.
- `mokutil --list-enrolled | grep Subject:` lists the enrolled keys.

**Still not loading?** Include the output of `sudo modprobe v4l2loopback` and `sudo dmesg | tail -20` in an issue.

### Finding where video is slow

```sh
camera-studio --diagnose   # close the app first; checks and benchmarks, saved to camera-studio-report.txt
camera-studio --stats      # one line of counters per second while you use the app
```

## Limits

- Chat overlay reads Twitch only.
- Web overlay is a Chromium screenshot every 3 seconds, so animations are not smooth.
- Without a usable GPU everything runs on the CPU, where 720p30 is the safe setting.
- "Remove" background produces chroma green.
- Stream Deck: keys 1-3 record / live / mute, then scenes. Needs a udev rule for USB access.
- Update check is off unless built with `CAMERA_STUDIO_REPO=owner/name`.

## Models

- `u2netp.onnx`: U-2-Net (Apache-2.0), from the rembg release files.
- `face_detection_short_range.tflite`: MediaPipe (Apache-2.0).

## Tests

    cd desktop && export QMAKE=/usr/lib/qt6/bin/qmake && cargo test --release && cargo build --release && tests/e2e.sh

## Project layout

| Path | Contents |
|---|---|
| `desktop/` | Rust engine and Qt Quick interface |
| `android/` | Kotlin and Jetpack Compose phone app |
| `.github/workflows/` | Builds for Android, Linux and Windows |

## License

Copyright (C) 2026 Peter Hamilton. Released under the [GNU General Public License v3.0](LICENSE), without any warranty.
The bundled models are under Apache-2.0 and the Windows virtual camera filter is under MIT.

## Author

**Peter Hamilton**  
357018517+EvolveWareSolution@users.noreply.github.com · [github.com/EvolveWareSolution](https://github.com/EvolveWareSolution)
