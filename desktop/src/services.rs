//! Chat, web overlays, Stream Deck, updates and licensing.
use crate::config::{config_dir, Config};
use crate::frame::{Frame, Shared};
use anyhow::Result;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type Chat = Arc<Mutex<VecDeque<String>>>;

/// Read-only, anonymous Twitch chat over TLS.
pub struct TwitchChat {
    pub channel: String,
    stop: Arc<AtomicBool>,
    pub lines: Chat,
}
impl Drop for TwitchChat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl TwitchChat {
    pub fn start(channel: &str) -> TwitchChat {
        let channel: String = channel.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>().to_lowercase();
        let (stop, lines) = (Arc::new(AtomicBool::new(false)), Chat::default());
        let (s, l, ch) = (stop.clone(), lines.clone(), channel.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) && !ch.is_empty() {
                if let Err(e) = read_chat(&ch, &s, &l) {
                    eprintln!("chat: {e:#}");
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        TwitchChat { channel, stop, lines }
    }
}
fn read_chat(channel: &str, stop: &AtomicBool, lines: &Chat) -> Result<()> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let conn = rustls::ClientConnection::new(Arc::new(cfg), "irc.chat.twitch.tv".try_into()?)?;
    let sock = std::net::TcpStream::connect("irc.chat.twitch.tv:6697")?;
    sock.set_read_timeout(Some(Duration::from_secs(360)))?;
    let mut tls = rustls::StreamOwned::new(conn, sock);
    write!(tls, "NICK justinfan{}\r\nJOIN #{channel}\r\n", rand::random::<u16>())?;
    let mut r = BufReader::new(tls);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        if line.starts_with("PING") {
            r.get_mut().write_all(b"PONG :tmi.twitch.tv\r\n")?;
        } else if let Some((head, msg)) = line.split_once(" PRIVMSG ") {
            let user = head.trim_start_matches(':').split('!').next().unwrap_or("");
            let text = msg.split_once(':').map_or("", |m| m.1).trim();
            let mut q = lines.lock().unwrap();
            q.push_back(format!("{user}: {}", text.chars().take(120).collect::<String>()));
            while q.len() > 10 {
                q.pop_front();
            }
        }
    }
    Ok(())
}

/// Renders a web page with headless Chromium every few seconds.
pub struct WebOverlay {
    stop: Arc<AtomicBool>,
    pub frame: Arc<Mutex<Option<Shared>>>,
}
impl Drop for WebOverlay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl WebOverlay {
    pub fn start(url: &str, w: usize, h: usize) -> WebOverlay {
        let (stop, frame) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let (s, f) = (stop.clone(), frame.clone());
        let url = url.to_string();
        std::thread::spawn(move || {
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return;
            }
            let shot = config_dir().join(format!("web-{:x}.png", rand::random::<u32>()));
            let Some(browser) = crate::platform::browser() else { return eprintln!("web overlay needs Edge or Chromium") };
            while !s.load(Ordering::Relaxed) {
                let _ = crate::platform::command(&browser)
                    .args(["--headless=new", "--hide-scrollbars", "--default-background-color=00000000"])
                    .arg(format!("--window-size={w},{h}"))
                    .arg(format!("--screenshot={}", shot.display()))
                    .arg(&url)
                    .output();
                if let Ok(img) = image::open(&shot) {
                    let img = img.to_rgba8();
                    let fr = Frame { w: img.width() as usize, h: img.height() as usize, data: img.into_raw() };
                    *f.lock().unwrap() = Some(Arc::new(fr));
                }
                std::thread::sleep(Duration::from_secs(3));
            }
            let _ = std::fs::remove_file(shot);
        });
        WebOverlay { stop, frame }
    }
}

/// Keys, left to right: record, go live, mute, then one per scene.
pub fn streamdeck(cfg: Arc<Config>, scenes: Vec<String>, stop: Arc<AtomicBool>) {
    use elgato_streamdeck::{list_devices, new_hidapi, StreamDeck, StreamDeckInput};
    std::thread::spawn(move || {
        let Ok(hid) = new_hidapi() else { return };
        let Some((kind, serial)) = list_devices(&hid).into_iter().next() else { return eprintln!("no Stream Deck found") };
        let Ok(deck) = StreamDeck::connect(&hid, kind, &serial) else { return eprintln!("cannot open Stream Deck") };
        let _ = deck.set_brightness(60);
        let mut down = vec![false; kind.key_count() as usize];
        while !stop.load(Ordering::Relaxed) {
            let Ok(input) = deck.read_input(Some(Duration::from_millis(100))) else { break };
            let StreamDeckInput::ButtonStateChange(state) = input else { continue };
            for (i, &pressed) in state.iter().enumerate() {
                if pressed && !down[i] {
                    match i {
                        0..=2 => {
                            let k = ["record", "live", "muted"][i];
                            cfg.set(k, (!cfg.flag(k)).into());
                        }
                        n => {
                            if let Some(s) = scenes.get(n - 3) {
                                cfg.set("scene", s.clone().into());
                            }
                        }
                    }
                }
                down[i] = pressed;
            }
        }
    });
}

/// Set CAMERA_STUDIO_REPO=owner/name at build time to enable.
pub fn check_update() -> Option<String> {
    let repo = option_env!("CAMERA_STUDIO_REPO")?;
    let body = ureq::get(&format!("https://api.github.com/repos/{repo}/releases/latest"))
        .set("User-Agent", "camera-studio")
        .timeout(Duration::from_secs(10))
        .call()
        .ok()?
        .into_string()
        .ok()?;
    let tag = serde_json::from_str::<serde_json::Value>(&body).ok()?["tag_name"].as_str()?.trim_start_matches('v').to_string();
    let num = |s: &str| s.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    (num(&tag) > num(env!("CARGO_PKG_VERSION"))).then_some(tag)
}

/// A licence is "<name>.<base64 ed25519 signature of name>".
/// Build with CAMERA_STUDIO_LICENSE_KEY=<base64 public key> to enforce it;
/// without that every feature is unlocked.
pub fn is_pro(key: &str) -> bool {
    match option_env!("CAMERA_STUDIO_LICENSE_KEY") {
        Some(public) => verify(public, key),
        None => true,
    }
}
fn verify(public: &str, key: &str) -> bool {
    use base64::Engine as _;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let b64 = base64::engine::general_purpose::STANDARD;
    let check = || -> Option<bool> {
        let (name, sig) = key.trim().rsplit_once('.')?;
        let pk = VerifyingKey::from_bytes(&b64.decode(public).ok()?.try_into().ok()?).ok()?;
        let sig = Signature::from_slice(&b64.decode(sig).ok()?).ok()?;
        Some(pk.verify(name.as_bytes(), &sig).is_ok())
    };
    check().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn licence_signature() {
        use base64::Engine as _;
        use ed25519_dalek::{Signer, SigningKey};
        let b64 = base64::engine::general_purpose::STANDARD;
        let k = SigningKey::from_bytes(&[7; 32]);
        let pk = b64.encode(k.verifying_key().as_bytes());
        let lic = format!("me@example.com.{}", b64.encode(k.sign(b"me@example.com").to_bytes()));
        assert!(verify(&pk, &lic));
        assert!(!verify(&pk, &lic.replace("me@", "you@")));
    }
}
