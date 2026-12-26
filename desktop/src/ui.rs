//! Qt bridge. The QML is the supplied Graphite design with bindings added.
use crate::config::load_json;
use crate::engine::{self, App};
use crate::platform::open;
use crate::scene::Layer;
use crate::services;
use cpp::cpp;
use qmetaobject::prelude::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;

cpp! {{
    #include <QtCore/QCoreApplication>
    #include <QtCore/QMutex>
    #include <QtGui/QImage>
    #include <QtQml/QQmlEngine>
    #include <QtQuick/QQuickImageProvider>
    #include <QtQml/QQmlApplicationEngine>

    static QMutex previewLock;
    static QImage preview;
    class PreviewProvider : public QQuickImageProvider {
    public:
        PreviewProvider() : QQuickImageProvider(QQuickImageProvider::Image) {}
        QImage requestImage(const QString &, QSize *size, const QSize &) override {
            QMutexLocker l(&previewLock);
            if (size) *size = preview.size();
            return preview;
        }
    };
}}

fn set_preview(data: &[u8], w: i32, h: i32) {
    let p = data.as_ptr();
    cpp!(unsafe [p as "const uchar *", w as "int", h as "int"] {
        QImage img(p, w, h, w * 4, QImage::Format_RGBA8888);
        QMutexLocker l(&previewLock);
        preview = img.copy();
    });
}

fn add_provider(engine: &QmlEngine) {
    let e = engine.cpp_ptr();
    cpp!(unsafe [e as "QQmlEngine *"] { e->addImageProvider("preview", new PreviewProvider); });
}

#[derive(QObject, Default)]
pub struct Backend {
    base: qt_base_class!(trait QObject),

    state: qt_property!(QString; NOTIFY state_changed),
    state_changed: qt_signal!(),
    scenes: qt_property!(QString; NOTIFY scenes_changed),
    scenes_changed: qt_signal!(),
    status: qt_property!(QString; NOTIFY status_changed),
    status_changed: qt_signal!(),
    notice: qt_property!(QString; NOTIFY notice_changed),
    notice_changed: qt_signal!(),
    level: qt_property!(f64; NOTIFY level_changed),
    level_changed: qt_signal!(),
    frame: qt_property!(u32; NOTIFY frame_changed),
    frame_changed: qt_signal!(),
    has_video: qt_property!(bool; NOTIFY frame_changed),
    live: qt_property!(bool; NOTIFY status_changed),

    tick: qt_method!(fn(&mut self)),
    set: qt_method!(fn(&mut self, key: QString, json_value: QString)),
    call: qt_method!(fn(&mut self, name: QString, arg: QString) -> QString),

    app: RefCell<Option<Arc<App>>>,
    last_preview: usize,
}

macro_rules! update {
    ($s:ident, $field:ident, $signal:ident, $value:expr) => {{
        let v = $value;
        if $s.$field != v {
            $s.$field = v;
            $s.$signal();
        }
    }};
}

impl Backend {
    fn app(&self) -> Arc<App> {
        self.app.borrow().clone().expect("app")
    }

    fn refresh(&mut self) {
        let app = self.app();
        let state: QString = Value::Object(app.cfg.snapshot()).to_string().into();
        update!(self, state, state_changed, state);
        let scenes: QString = serde_json::to_string(&*app.scenes.lock().unwrap()).unwrap().into();
        update!(self, scenes, scenes_changed, scenes);
    }

    fn tick(&mut self) {
        let app = self.app();
        self.refresh();
        let (preview, status, notice, level, live) = {
            let v = app.view.lock().unwrap();
            (v.preview.clone(), v.status.clone(), v.notice.clone(), v.level as f64, v.live)
        };
        update!(self, status, status_changed, QString::from(status));
        update!(self, live, status_changed, live);
        update!(self, notice, notice_changed, QString::from(notice));
        update!(self, level, level_changed, (level * 32.0).round() / 32.0);
        let id = preview.as_ref().map_or(0, |f| Arc::as_ptr(f) as usize);
        if id != self.last_preview {
            self.last_preview = id;
            if let Some(f) = preview {
                set_preview(&f.data, f.w as i32, f.h as i32);
                self.has_video = true;
            } else {
                self.has_video = false;
            }
            self.frame = self.frame.wrapping_add(1);
            self.frame_changed();
        }
        if app.quit.load(Ordering::Relaxed) {
            qml_quit();
        }
    }

    fn set(&mut self, key: QString, json_value: QString) {
        let app = self.app();
        let key = key.to_string();
        let value: Value = serde_json::from_str(&json_value.to_string()).unwrap_or(Value::Null);
        if value.is_null() {
            return;
        }
        match key.as_str() {
            "image.preset" => app.cfg.apply_preset(value.as_str().unwrap_or("Default")),
            "video.resolution" if value.as_str().is_some_and(|v| v.contains("Pro")) && !services::is_pro(&app.cfg.text("license.key")) => {
                app.notice("This resolution needs Pro");
            }
            _ => app.cfg.set(&key, value),
        }
        self.refresh();
    }

    /// Everything that is not a plain setting. `arg` and the result are JSON.
    fn call(&mut self, name: QString, arg: QString) -> QString {
        let app = self.app();
        let a: Value = serde_json::from_str(&arg.to_string()).unwrap_or(Value::Null);
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let id = a["id"].as_u64().unwrap_or(0) as u32;
        let scene = app.cfg.text("scene");
        let edit = |f: &dyn Fn(&mut Layer)| {
            let mut sc = app.scenes.lock().unwrap();
            if let Some(l) = sc.get_mut(&scene).and_then(|s| s.layers.iter_mut().find(|l| l.id == id)) {
                f(l);
            }
            sc.save();
        };
        let path = |v: &str| {
            let p = v.strip_prefix("file://").map(percent_decode).unwrap_or_else(|| v.to_string());
            // file:///C:/x leaves a slash in front of the drive letter.
            if p.starts_with('/') && p.as_bytes().get(2) == Some(&b':') { p[1..].to_string() } else { p }
        };
        let mut out = Value::Null;
        match name.to_string().as_str() {
            "rotate" => app.cfg.set("image.rotate", json!((app.cfg.num("image.rotate") as u32 + 90) % 360)),
            "savePreset" => {
                app.cfg.save_preset("Custom");
                app.cfg.set("image.preset", json!("Custom"));
                app.notice("Saved as the Custom preset");
            }
            "presets" => {
                let mut names = vec!["Default".to_string(), "Meeting".into(), "Low light".into(), "Cinematic".into()];
                names.extend(load_json("presets.json").keys().filter(|k| !names.contains(k)).cloned().collect::<Vec<_>>());
                out = json!(names);
            }
            "newScene" => {
                let n = app.scenes.lock().unwrap().new_scene();
                app.cfg.set("scene", json!(n));
            }
            "removeScene" => {
                let mut sc = app.scenes.lock().unwrap();
                if sc.0.len() > 1 {
                    sc.0.retain(|x| x.name != s("name"));
                    sc.save();
                    if scene == s("name") {
                        app.cfg.set("scene", json!(sc.0[0].name));
                    }
                }
            }
            "addLayer" => app.scenes.lock().unwrap().add_layer(&scene, &s("kind"), &path(&s("value"))),
            "removeLayer" => {
                let mut sc = app.scenes.lock().unwrap();
                if let Some(x) = sc.get_mut(&scene) {
                    x.layers.retain(|l| l.id != id);
                }
                sc.save();
            }
            "layerValue" => edit(&|l| l.value = path(&s("value"))),
            "layerVisible" => edit(&|l| l.visible = a["on"] == true),
            "layerGrouped" => edit(&|l| l.grouped = a["on"] == true),
            "moveLayer" => {
                if !app.cfg.flag("layout.group") {
                    edit(&|l| l.grouped = false);
                }
                let mut sc = app.scenes.lock().unwrap();
                sc.move_layer(&scene, id, a["dx"].as_f64().unwrap_or(0.0) as f32, a["dy"].as_f64().unwrap_or(0.0) as f32);
                if a["done"] == true {
                    sc.save();
                }
            }
            "backgroundImage" => app.cfg.set("fx.backgroundImage", json!(path(&s("path")))),
            "folder" => app.cfg.set("rec.folder", json!(path(&s("path")))),
            "recordings" => {
                let dir = app.cfg.text("rec.folder");
                let mut files: Vec<String> = std::fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| [".mp4", ".mov", ".mkv"].iter().any(|x| n.ends_with(x)))
                    .collect();
                files.sort_by(|a, b| b.cmp(a));
                out = json!(files);
            }
            "openRecording" | "deleteRecording" => {
                let file = s("name");
                if !file.contains('/') {
                    let p = std::path::Path::new(&app.cfg.text("rec.folder")).join(&file);
                    if name.to_string() == "openRecording" {
                        open(&p.to_string_lossy());
                    } else {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
            "openFolder" => open(&app.cfg.text("rec.folder")),
            "streamGet" => {
                let m = load_json("stream.json");
                let get = |k: &str| m.get(&format!("{}.{k}", s("name"))).and_then(Value::as_str).unwrap_or("").to_string();
                let default = engine::DESTINATIONS.iter().find(|d| d.0 == s("name")).map_or("", |d| d.1);
                out = json!({"url": get("url"), "key": get("key"), "default": default});
            }
            "streamSet" => engine::save_stream_field(&format!("{}.{}", s("name"), s("field")), &s("value")),
            "pair" => {
                let url = app.server.pair_url(&crate::server::lan_ip());
                app.server.adb(true);
                if let Ok(q) = qrcode::QrCode::new(url.as_bytes()) {
                    let bits: Vec<u8> = q.to_colors().iter().map(|c| (*c == qrcode::Color::Dark) as u8).collect();
                    out = json!({"n": q.width(), "bits": bits, "url": url});
                }
            }
            "forgetPhones" => {
                app.server.forget();
                app.notice("Paired phones forgotten");
            }
            "installCamera" => {
                let app = app.clone();
                std::thread::spawn(move || match crate::vcam::install() {
                    Ok(()) => app.notice("Virtual camera installed"),
                    Err(e) => app.notice(format!("{e:#}")),
                });
            }
            "planInfo" => {
                let key = app.cfg.text("license.key");
                out = json!({"enforced": option_env!("CAMERA_STUDIO_LICENSE_KEY").is_some(), "pro": services::is_pro(&key)});
            }
            "upgrade" => match option_env!("CAMERA_STUDIO_BUY_URL") {
                Some(u) => open(u),
                None => app.notice("No store address was set in this build"),
            },
            "quit" => app.quit.store(true, Ordering::Relaxed),
            other => eprintln!("unknown call {other}"),
        }
        self.refresh();
        out.to_string().into()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn qml_quit() {
    cpp!(unsafe [] { if (auto *app = QCoreApplication::instance()) app->quit(); });
}

qrc!(register_qml,
    "cs" {
        "qml/desktop.qml" as "desktop.qml",
        "qml/ui/qmldir" as "ui/qmldir",
        "qml/ui/Theme.qml" as "ui/Theme.qml",
        "qml/ui/Btn.qml" as "ui/Btn.qml",
        "qml/ui/Level.qml" as "ui/Level.qml",
        "qml/ui/Viewfinder.qml" as "ui/Viewfinder.qml",
        "qml/ui/Sld.qml" as "ui/Sld.qml",
        "qml/ui/Tgl.qml" as "ui/Tgl.qml",
        "qml/ui/Pick.qml" as "ui/Pick.qml",
        "qml/ui/Tabs.qml" as "ui/Tabs.qml",
        "qml/ui/Dock.qml" as "ui/Dock.qml",
        "qml/ui/Fa.js" as "ui/Fa.js",
        "packaging/icon.png" as "icon.png",
    }
);

pub fn run(app: Arc<App>) {
    register_qml();
    let backend = QObjectBox::new(Backend { app: RefCell::new(Some(app.clone())), ..Default::default() });
    backend.pinned().borrow_mut().refresh();
    let mut engine = QmlEngine::new();
    add_provider(&engine);
    engine.set_object_property("backend".into(), backend.pinned());
    engine.load_url(QString::from("qrc:/cs/desktop.qml").into());
    engine.exec();
}
