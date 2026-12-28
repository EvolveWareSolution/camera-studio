# Packages the binary built beforehand with cargo.
# rpmbuild -bb --define "repo <path to desktop/>" --define "ver <version>" camera-studio.spec
%global debug_package %{nil}

Name:           camera-studio
Version:        %{ver}
Release:        1%{?dist}
Summary:        Use a phone, webcam or DSLR as a studio camera
License:        GPL-3.0-only
URL:            https://github.com/EvolveWareSolution

Requires:       qt6-qtbase qt6-qtdeclarative qt6-qtsvg
Requires:       gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free
# From RPM Fusion (x264 encoder).
Requires:       gstreamer1-plugins-ugly
Requires:       gstreamer1-plugin-libav pulseaudio-utils
Recommends:     akmod-v4l2loopback pipewire-gstreamer gstreamer1-plugins-bad-freeworld
Recommends:     android-tools gphoto2
# GPU video decoding.
Recommends:     mesa-va-drivers libva-intel-media-driver
Recommends:     vulkan-loader mesa-vulkan-drivers

%description
Scenes, effects, recording, streaming and a virtual camera.

%install
%{repo}/packaging/linux/stage.sh %{buildroot}

%files
/usr/bin/camera-studio
/usr/share/camera-studio
%license /usr/share/licenses/camera-studio/LICENSE
%doc /usr/share/doc/camera-studio/copyright
/usr/share/applications/camera-studio.desktop
/usr/share/icons/hicolor/512x512/apps/camera-studio.png
/usr/share/icons/hicolor/scalable/apps/camera-studio.svg
/usr/lib/modules-load.d/camera-studio.conf
/usr/lib/modprobe.d/camera-studio.conf
