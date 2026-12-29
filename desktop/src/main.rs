#![recursion_limit = "256"]
// No console window behind the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod audio;
mod compose;
mod config;
mod effects;
mod engine;
mod frame;
mod gpu;
mod gpufx;
mod latency;
mod nn;
mod media;
mod output;
mod platform;
mod scene;
mod server;
mod services;
mod text;
mod ui;
mod vcam;
#[cfg(windows)]
mod vcam_win;

use std::sync::atomic::Ordering;
use std::sync::Arc;

fn main() -> anyhow::Result<()> {
    // The Windows installer ships GStreamer's plugins next to the executable.
    let plugins = platform::exe_dir().join("lib/gstreamer-1.0");
    if cfg!(windows) && plugins.exists() {
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", &plugins);
        std::env::set_var("GST_PLUGIN_SCANNER_1_0", platform::exe_dir().join("libexec/gstreamer-1.0/gst-plugin-scanner.exe"));
    }
    gstreamer::init()?;
    let cfg = Arc::new(config::Config::load());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = server::PORT;
    let (app, engine) = engine::start(cfg.clone(), port)?;

    if cfg.flag("general.updates") {
        let a = app.clone();
        std::thread::spawn(move || {
            if let Some(v) = services::check_update() {
                a.notice(format!("Version {v} is available"));
            }
        });
    }

    if args.iter().any(|a| a == "--headless") {
        // No window: useful on a server, for scripts and for tests.
        let apply = |cfg: &config::Config, line: &str| {
            if let Some((k, v)) = line.trim().split_once('=') {
                cfg.set(k.trim_start_matches("--"), serde_json::from_str(v).unwrap_or_else(|_| v.into()));
            }
        };
        args.iter().for_each(|a| apply(&cfg, a));
        // More "key=value" lines can be piped in while running.
        let c = cfg.clone();
        std::thread::spawn(move || std::io::stdin().lines().map_while(Result::ok).for_each(|l| apply(&c, &l)));
        println!("pair: {}", app.server.pair_url("127.0.0.1"));
        let secs: u64 = std::env::var("CAMERA_STUDIO_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(u64::MAX / 4);
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < secs && !app.quit.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    } else {
        ui::run(app.clone());
    }
    app.quit.store(true, Ordering::Relaxed);
    let _ = engine.join();
    Ok(())
}
