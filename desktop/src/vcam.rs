//! The virtual camera other applications see.
use crate::frame::Shared;
use anyhow::{Context, Result};

pub const SETUP_HINT: &str = "Virtual camera is not set up: Settings, Devices, Reinstall virtual camera";

#[cfg(not(windows))]
mod imp {
    use super::*;
    use crate::output::Output;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn device() -> Option<String> {
        std::fs::read_dir("/sys/class/video4linux").ok()?.flatten().find_map(|e| {
            let name = std::fs::read_to_string(e.path().join("name")).ok()?;
            name.contains("Camera Studio").then(|| format!("/dev/{}", e.file_name().to_string_lossy()))
        })
    }
    pub fn ready() -> bool {
        device().is_some()
    }
    pub struct VirtualCam {
        out: Output,
        /// The pipeline is fed YUY2 made on the GPU, not RGBA.
        yuy2: bool,
    }
    /// Set once the camera failed while fed YUY2; it is then fed RGBA as before.
    static YUY2_FAILED: AtomicBool = AtomicBool::new(false);

    /// On unless `CAMERA_STUDIO_VCAM_GPU=0`.
    fn gpu_conversion() -> bool {
        !YUY2_FAILED.load(Ordering::Relaxed) && std::env::var_os("CAMERA_STUDIO_VCAM_GPU").is_none_or(|v| v != "0")
    }
    impl VirtualCam {
        pub fn open(w: usize, h: usize, fps: u32) -> Result<VirtualCam> {
            let yuy2 = gpu_conversion() && w % 2 == 0;
            let out = Output::virtual_camera(&device().context("no loopback device")?, w, h, fps, yuy2)?;
            Ok(VirtualCam { out, yuy2 })
        }
        /// True when `send` should be given the picture as YUY2 too.
        pub fn wants_yuy2(&self) -> bool {
            self.yuy2
        }
        /// `f` is the canvas at full size, when it was read back.
        pub fn send(&mut self, f: Option<&Shared>, yuy2: Option<Vec<u8>>) {
            let (w, h) = self.out.size;
            if !self.yuy2 {
                if let Some(f) = f {
                    self.out.video(f);
                }
            } else if let Some(y) = yuy2.or_else(|| f.filter(|f| (f.w, f.h) == (w, h)).map(|f| f.yuy2())) {
                if y.len() == w * h * 2 {
                    self.out.yuy2(y);
                }
            }
        }
        pub fn broken(&self, size: (usize, usize)) -> bool {
            let error = self.out.error();
            if let (true, Some(e)) = (self.yuy2, &error) {
                eprintln!("virtual camera failed ({e}); converting the colour as before");
                YUY2_FAILED.store(true, Ordering::Relaxed);
            }
            self.out.size != size || error.is_some()
        }
    }
    /// Loads v4l2loopback through polkit; the user is asked for a password.
    pub fn install() -> Result<()> {
        let script = "modprobe -r v4l2loopback 2>/dev/null; modprobe v4l2loopback video_nr=10 card_label='Camera Studio' exclusive_caps=1";
        let ok = crate::platform::command("pkexec").args(["sh", "-c", script]).status().context("pkexec not found")?.success();
        anyhow::ensure!(ok, "could not load v4l2loopback (is v4l2loopback-dkms installed?)");
        // modprobe also succeeds when another program already loaded the module with its own settings.
        anyhow::ensure!(ready(), "v4l2loopback is in use by another program: close it and try again");
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::platform::{command, exe_dir};
    use crate::vcam_win::Sender;

    /// Is a DirectShow video capture filter with our name registered?
    pub fn ready() -> bool {
        let key = r"HKLM\SOFTWARE\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance";
        command("reg").args(["query", key, "/s", "/f", "Camera Studio"]).output().is_ok_and(|o| o.status.success())
    }
    pub struct VirtualCam {
        sender: Option<Sender>,
        wait: u32,
    }
    impl VirtualCam {
        pub fn open(_w: usize, _h: usize, _fps: u32) -> Result<VirtualCam> {
            Ok(VirtualCam { sender: None, wait: 0 })
        }
        pub fn wants_yuy2(&self) -> bool {
            false
        }
        pub fn send(&mut self, f: Option<&Shared>, _yuy2: Option<Vec<u8>>) {
            let Some(f) = f else { return };
            if self.sender.is_none() {
                // Retry about once a second until an app opens the camera.
                if self.wait == 0 {
                    self.sender = Sender::open();
                    self.wait = 30;
                }
                self.wait -= 1;
            }
            if let Some(s) = &mut self.sender {
                s.send(f.w, f.h, &f.data);
            }
        }
        pub fn broken(&self, _size: (usize, usize)) -> bool {
            false
        }
    }
    /// Registers the filter; Windows asks for permission.
    pub fn install() -> Result<()> {
        for dll in ["UnityCaptureFilter32.dll", "UnityCaptureFilter64.dll"] {
            let path = exe_dir().join("vcam").join(dll);
            anyhow::ensure!(path.exists(), "{dll} is missing: reinstall Camera Studio");
            let script = format!(
                "Start-Process regsvr32 -Verb RunAs -Wait -ArgumentList '/s','\"{}\"','\"/i:UnityCaptureName=Camera Studio\"'",
                path.display().to_string().replace('\'', "''")
            );
            let ok = command("powershell").args(["-NoProfile", "-Command", &script]).status().context("powershell")?.success();
            anyhow::ensure!(ok, "virtual camera registration was cancelled");
        }
        anyhow::ensure!(ready(), "virtual camera registration failed");
        Ok(())
    }
}

pub use imp::{install, ready, VirtualCam};
