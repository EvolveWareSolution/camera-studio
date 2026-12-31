//! All UI state is a flat key/value map: the desktop UI, the phone and Stream Deck
//! write it, the engine reads it every tick and reconciles.
use serde_json::{json, Map, Value};
use std::{path::PathBuf, sync::Mutex};

pub struct Config {
    map: Mutex<Map<String, Value>>,
    path: PathBuf,
}

pub use crate::platform::{home, write_private};
pub fn config_dir() -> PathBuf {
    let d = crate::platform::config_base().join("camera-studio");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Keys saved in a preset.
pub const IMAGE_KEYS: &[&str] = &[
    "image.lens", "image.zoom", "image.autoFocus", "image.focus", "image.exposure", "image.whiteBalance",
    "image.saturation", "image.contrast", "image.autoFraming", "image.mirror", "image.rotate",
];
/// Toggles that must never be on at startup.
const VOLATILE: &[&str] = &["record", "live", "muted", "phone.light", "phone.screen", "source.screen"];

fn defaults() -> Map<String, Value> {
    let v = json!({
        "source.usb": true, "source.wifi": false, "source.dslr": false, "source.webcam": false, "source.screen": false,
        "scene": "Camera", "virtualCamera": true, "record": false, "live": false, "muted": false,
        "image.preset": "Default", "image.lens": "Main 1×", "image.zoom": 1.0, "image.autoFocus": true, "image.focus": 0.5,
        "image.exposure": 0.0, "image.whiteBalance": 0.0, "image.saturation": 0.0, "image.contrast": 0.0,
        "image.autoFraming": false, "image.mirror": false, "image.rotate": 0,
        "fx.background": "Original", "fx.backgroundImage": "", "fx.depth": 0.0, "fx.retouch": 0.0, "fx.fill": 0.0,
        "fx.spotlight": false, "fx.lowLight": false, "fx.ar": "None",
        "layout.pip": false, "layout.split": false, "layout.group": false, "layout.transition": "Fade",
        "audio.mic": "Phone", "audio.micVolume": 7.0, "audio.desktopVolume": 5.0, "audio.noise": true,
        "audio.monitor": false, "audio.delay": 0.0,
        "dest.Twitch": false, "dest.YouTube": false, "dest.Kick": false, "dest.Instagram": false,
        "dest.Facebook": false, "dest.Custom RTMP": false, "chat.channel": "",
        "out.both": false, "out.separate": false,
        "general.language": "English", "general.theme": "Neon", "general.autostart": false, "general.tray": true, "general.updates": true,
        "video.resolution": "720p", "video.orientation": "Landscape", "video.fps": "30 fps", "video.codec": "H.264", "video.decoder": "Auto", "video.compositor": "Auto", "video.hardware": true,
        "rec.format": "MP4", "rec.quality": "High", "rec.folder": home().join("Videos/Camera Studio"),
        "stream.bitrate": "6000 kbps",
        "devices.autoconnect": true, "devices.streamdeck": false,
        "phone.light": false, "phone.stabilization": false, "phone.grid": false, "phone.dual": false,
        "phone.screen": false, "phone.awake": true
    });
    v.as_object().unwrap().clone()
}

impl Config {
    pub fn load() -> Self {
        let path = config_dir().join("config.json");
        let mut map = defaults();
        if let Ok(Value::Object(saved)) = std::fs::read_to_string(&path).map(|s| serde_json::from_str(&s).unwrap_or_default()) {
            map.extend(saved.into_iter().filter(|(k, _)| !VOLATILE.contains(&k.as_str())));
        }
        // Settings written by older builds.
        map.remove("license.key");
        if let Some(Value::String(r)) = map.get_mut("video.resolution") {
            *r = r.trim_end_matches(" (Pro)").to_string();
        }
        Config { map: Mutex::new(map), path }
    }
    pub fn get(&self, k: &str) -> Value {
        self.map.lock().unwrap().get(k).cloned().unwrap_or(Value::Null)
    }
    pub fn flag(&self, k: &str) -> bool {
        self.get(k).as_bool().unwrap_or(false)
    }
    pub fn num(&self, k: &str) -> f32 {
        self.get(k).as_f64().unwrap_or(0.0) as f32
    }
    pub fn text(&self, k: &str) -> String {
        self.get(k).as_str().unwrap_or("").to_string()
    }
    pub fn set(&self, k: &str, v: Value) {
        let mut m = self.map.lock().unwrap();
        if m.get(k) == Some(&v) {
            return;
        }
        m.insert(k.to_string(), v);
        // Stream keys live in this file, so keep it private.
        let data = serde_json::to_string_pretty(&*m).unwrap_or_default();
        let _ = write_private(&self.path, data.as_bytes());
    }
    pub fn snapshot(&self) -> Map<String, Value> {
        self.map.lock().unwrap().clone()
    }

    pub fn save_preset(&self, name: &str) {
        let p: Map<String, Value> = IMAGE_KEYS.iter().map(|k| (k.to_string(), self.get(k))).collect();
        let mut all = load_json("presets.json");
        all.insert(name.into(), Value::Object(p));
        save_json("presets.json", &all);
    }
    pub fn apply_preset(&self, name: &str) {
        let builtin = match name {
            "Meeting" => json!({"image.exposure": 0.3, "image.contrast": 0.5, "image.autoFraming": true}),
            "Low light" => json!({"image.exposure": 1.0, "image.saturation": 0.5, "image.contrast": -0.5}),
            "Cinematic" => json!({"image.exposure": -0.2, "image.whiteBalance": 1.0, "image.saturation": -0.8, "image.contrast": 1.2}),
            _ => json!({}),
        };
        let d = defaults();
        for k in IMAGE_KEYS.iter().filter(|k| !["image.lens", "image.mirror", "image.rotate"].contains(k)) {
            self.set(k, d[*k].clone());
        }
        let saved = load_json("presets.json").get(name).cloned().unwrap_or(builtin);
        for (k, v) in saved.as_object().into_iter().flatten() {
            self.set(k, v.clone());
        }
        self.set("image.preset", json!(name));
    }
}

pub fn load_json(name: &str) -> Map<String, Value> {
    std::fs::read_to_string(config_dir().join(name)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
pub fn save_json(name: &str, v: &Map<String, Value>) {
    let _ = write_private(&config_dir().join(name), serde_json::to_string_pretty(v).unwrap_or_default().as_bytes());
}
