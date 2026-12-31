//! Phone link: TLS over TCP, certificate pinned through the pairing code.
//! USB uses the same protocol through `adb reverse`.
//!
//! Frame: [type u8][length u32 BE][payload]
//!   1 JSON control   (both directions)
//!   2 video          [stream u8][flags u8: bit 0 = HEVC, bits 1-2 = rotation / 90, bit 3 = already mirrored][Annex-B access unit]
//!   3 audio          S16LE 48 kHz mono
//!   4 timed audio    capture time (8 bytes, µs on the phone clock), then as 3
//! The first frame from the phone must be {"hello":{"token":..,"name":..}}.
use crate::audio::Mixer;
use crate::config::{config_dir, write_private, Config};
use crate::media::{self, Latest};
use anyhow::{bail, ensure, Context, Result};
use base64::Engine as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use crate::latency::{self, Latency};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Video packet flag: capture time (8 bytes) and time spent on the phone (4 bytes)
/// follow the flags, both in microseconds.
const TIMED: u8 = 16;

/// Splits a video packet into the capture timing, if present, and the picture data.
fn video_payload(body: &[u8]) -> Result<(Option<(i64, u32)>, &[u8])> {
    ensure!(body.len() > 2, "empty video packet");
    if body[1] & TIMED == 0 {
        return Ok((None, &body[2..]));
    }
    ensure!(body.len() > 14, "short video packet");
    let captured = i64::from_be_bytes(body[2..10].try_into()?);
    let waited = u32::from_be_bytes(body[10..14].try_into()?);
    Ok((Some((captured, waited)), &body[14..]))
}

pub const PORT: u16 = 47800;
const MAX_FRAME: usize = 8 << 20;

#[derive(Default)]
pub struct Phone {
    pub connected: Option<String>,
    pub usb: bool,
    /// Latest decoded picture of the main and the second (front / screen) stream.
    pub video: [Latest; 2],
    /// Clockwise degrees needed to show each stream upright.
    pub rotation: [u16; 2],
    /// The phone has already mirrored this stream.
    pub mirrored: [bool; 2],
    /// Video decoder in use for each stream.
    pub decoder: [Option<&'static str>; 2],
    pub outbox: VecDeque<Value>,
    pub latency: Latency,
    /// Bumped to drop the current connection.
    pub generation: u64,
}

pub struct Server {
    pub phone: Arc<Mutex<Phone>>,
    token: Arc<Mutex<String>>,
    fingerprint: String,
}

fn random_token() -> String {
    let b: [u8; 16] = rand::random();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn identity() -> Result<(Vec<u8>, Vec<u8>)> {
    let (c, k) = (config_dir().join("cert.der"), config_dir().join("key.der"));
    if let (Ok(c), Ok(k)) = (std::fs::read(&c), std::fs::read(&k)) {
        return Ok((c, k));
    }
    let id = rcgen::generate_simple_self_signed(vec!["camera-studio".into()])?;
    let (cert, key) = (id.cert.der().to_vec(), id.key_pair.serialize_der());
    write_private(&c, &cert)?;
    write_private(&k, &key)?;
    Ok((cert, key))
}

fn load_token() -> String {
    let p = config_dir().join("token");
    std::fs::read_to_string(&p).ok().filter(|t| t.len() == 32).unwrap_or_else(|| {
        let t = random_token();
        let _ = write_private(&p, t.as_bytes());
        t
    })
}

pub fn lan_ip() -> String {
    // No packet is sent; this only asks the kernel which interface it would use.
    let probe = || -> std::io::Result<String> {
        let s = UdpSocket::bind("0.0.0.0:0")?;
        s.connect("192.168.255.255:9").or_else(|_| s.connect("10.255.255.255:9"))?;
        Ok(s.local_addr()?.ip().to_string())
    };
    probe().unwrap_or_else(|_| "127.0.0.1".into())
}

impl Server {
    pub fn start(cfg: Arc<Config>, audio: Arc<Mutex<VecDeque<f32>>>, port: u16) -> Result<Server> {
        let (cert, key) = identity()?;
        let fingerprint = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&cert));
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert)], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))?;
        let tls = Arc::new(tls);
        let phone = Arc::new(Mutex::new(Phone::default()));
        let token = Arc::new(Mutex::new(load_token()));
        let listener = TcpListener::bind(("0.0.0.0", port)).with_context(|| format!("port {port} is in use"))?;
        let (p, t) = (phone.clone(), token.clone());
        std::thread::spawn(move || {
            for sock in listener.incoming().flatten() {
                let (p, t, tls, cfg, audio) = (p.clone(), t.clone(), tls.clone(), cfg.clone(), audio.clone());
                std::thread::spawn(move || {
                    if let Err(e) = session(sock, tls, p, t, cfg, audio) {
                        eprintln!("phone link: {e:#}");
                    }
                });
            }
        });
        Ok(Server { phone, token, fingerprint })
    }

    /// The text encoded in the QR code.
    pub fn pair_url(&self, host: &str) -> String {
        format!("camerastudio://pair?h={host}&p={PORT}&t={}&f={}", self.token.lock().unwrap(), self.fingerprint)
    }

    pub fn forget(&self) {
        let t = random_token();
        let _ = write_private(&config_dir().join("token"), t.as_bytes());
        *self.token.lock().unwrap() = t;
        self.disconnect();
    }
    pub fn disconnect(&self) {
        self.phone.lock().unwrap().generation += 1;
    }
    pub fn send(&self, v: Value) {
        let mut p = self.phone.lock().unwrap();
        if p.connected.is_some() {
            p.outbox.push_back(v);
        }
    }

    /// Set up the USB tunnel for every plugged-in phone; with `pair`, also hand it the code.
    pub fn adb(&self, pair: bool) {
        let url = self.pair_url("127.0.0.1");
        std::thread::spawn(move || {
            let adb = |args: &[&str]| crate::platform::command(crate::platform::adb_program()).args(args).output().ok();
            let Some(out) = adb(&["devices"]) else { return };
            for serial in String::from_utf8_lossy(&out.stdout).lines().skip(1).filter_map(|l| l.trim_end().strip_suffix("\tdevice")) {
                let port = format!("tcp:{PORT}");
                adb(&["-s", serial, "reverse", &port, &port]);
                if pair {
                    // Quoted so the device shell does not split the query at '&'.
                    let quoted = format!("'{url}'");
                    adb(&["-s", serial, "shell", "am", "start", "-a", "android.intent.action.VIEW", "-d", &quoted, "app.camerastudio"]);
                }
            }
        });
    }
}

fn write_frame(w: &mut impl Write, kind: u8, body: &[u8]) -> std::io::Result<()> {
    let mut head = vec![kind];
    head.extend((body.len() as u32).to_be_bytes());
    w.write_all(&head)?;
    w.write_all(body)?;
    w.flush()
}

/// Split complete frames off the front of `buf`.
pub fn parse(buf: &mut Vec<u8>) -> Result<Vec<(u8, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 5 {
        let len = u32::from_be_bytes(buf[at + 1..at + 5].try_into()?) as usize;
        ensure!(len <= MAX_FRAME, "oversized frame");
        if buf.len() - at - 5 < len {
            break;
        }
        out.push((buf[at], buf[at + 5..at + 5 + len].to_vec()));
        at += 5 + len;
    }
    buf.drain(..at);
    Ok(out)
}

/// Settings a paired phone is allowed to change.
fn phone_may_set(k: &str) -> bool {
    ["image.lens", "image.zoom", "image.exposure", "image.focus", "image.autoFocus", "image.whiteBalance", "muted",
     "video.resolution", "video.fps", "audio.mic"].contains(&k) || k.starts_with("phone.")
}

fn session(
    sock: TcpStream,
    tls: Arc<rustls::ServerConfig>,
    phone: Arc<Mutex<Phone>>,
    token: Arc<Mutex<String>>,
    cfg: Arc<Config>,
    audio: Arc<Mutex<VecDeque<f32>>>,
) -> Result<()> {
    let usb = sock.peer_addr()?.ip().is_loopback();
    sock.set_read_timeout(Some(Duration::from_millis(10)))?;
    sock.set_write_timeout(Some(Duration::from_secs(3)))?;
    sock.set_nodelay(true)?;
    let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(tls)?, sock);
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut decoders: HashMap<u8, media::Decoder> = HashMap::new();
    let mut mine = None; // generation once authenticated
    let started = std::time::Instant::now();
    let mut last_rx = std::time::Instant::now();
    let mut pinged = None::<std::time::Instant>;

    let result = (|| -> Result<()> {
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    last_rx = std::time::Instant::now();
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e.into()),
            }
            if mine.is_none() {
                ensure!(started.elapsed() < Duration::from_secs(5), "no hello");
                ensure!(buf.len() < 4096, "hello too large");
            }
            ensure!(last_rx.elapsed() < Duration::from_secs(10), "timed out");
            for (kind, body) in parse(&mut buf)? {
                let Some(_) = mine else {
                    ensure!(kind == 1, "expected hello");
                    let v: Value = serde_json::from_slice(&body)?;
                    let given = v["hello"]["token"].as_str().unwrap_or("");
                    // Compare digests so timing does not leak the token.
                    ensure!(Sha256::digest(given) == Sha256::digest(token.lock().unwrap().as_bytes()), "wrong pairing code");
                    let wanted = if usb { "source.usb" } else { "source.wifi" };
                    if cfg.flag("devices.autoconnect") {
                        cfg.set(wanted, json!(true));
                    }
                    let mut p = phone.lock().unwrap();
                    p.generation += 1;
                    mine = Some(p.generation);
                    p.connected = Some(v["hello"]["name"].as_str().unwrap_or("Phone").chars().take(40).collect());
                    p.usb = usb;
                    // A new connection is never sharing its screen yet.
                    cfg.set("phone.screen", json!(false));
                    p.outbox = VecDeque::from([json!({"welcome": true, "timing": true, "timedAudio": true})]);
                    p.latency = Latency::default();
                    continue;
                };
                match kind {
                    1 => {
                        let v: Value = serde_json::from_slice(&body)?;
                        if let (Some(sent), Some(there)) = (v["pong"].as_i64(), v["t"].as_i64()) {
                            phone.lock().unwrap().latency.pong(sent, there, latency::now_us());
                        }
                        let s = &v["stages"];
                        if let (Some(c), Some(e), Some(q)) = (s["camera"].as_i64(), s["encoded"].as_i64(), s["queue"].as_i64()) {
                            phone.lock().unwrap().latency.stages(c, e, q);
                        }
                        for (k, val) in v["set"].as_object().into_iter().flatten() {
                            if phone_may_set(k) {
                                cfg.set(k, val.clone());
                            }
                        }
                        if v["bye"] == true {
                            return Ok(());
                        }
                    }
                    2 if body.len() > 2 => {
                        let (id, hevc) = (body[0].min(1), body[1] & 1 != 0);
                        let (timing, data) = video_payload(&body)?;
                        {
                            let mut p = phone.lock().unwrap();
                            if let (0, Some((captured, waited))) = (id, timing) {
                                p.latency.arrived(captured, waited, latency::now_us());
                            }
                            p.rotation[id as usize] = (body[1] >> 1 & 3) as u16 * 90;
                            p.mirrored[id as usize] = body[1] & 8 != 0;
                        }
                        if id == 0 {
                            crate::stats::RECEIVED.add(body.len() - 2);
                        }
                        let cpu_only = cfg.text("video.decoder") == "CPU";
                        let yuv = media::GPU_COLOUR.load(std::sync::atomic::Ordering::Relaxed);
                        if decoders.get(&id).is_none_or(|d| d.hevc != hevc || d.cpu_only != cpu_only || d.yuv != yuv) {
                            // Free the old hardware decoder first; some GPUs allow only a few.
                            decoders.remove(&id);
                            let latest = phone.lock().unwrap().video[id as usize].clone();
                            decoders.insert(id, media::Decoder::new(hevc, cpu_only, yuv, latest)?);
                        }
                        let d = decoders.get_mut(&id).unwrap();
                        d.push(data)?;
                        phone.lock().unwrap().decoder[id as usize] = Some(d.label());
                    }
                    3 => Mixer::push_phone(&audio, &body),
                    4 => {
                        ensure!(body.len() >= 8, "short audio packet");
                        let captured = i64::from_be_bytes(body[..8].try_into()?);
                        let pcm = &body[8..];
                        Mixer::push_phone(&audio, pcm);
                        phone.lock().unwrap().latency.heard(captured, pcm.len() as i64 / 2 * 1_000_000 / crate::audio::RATE as i64);
                    }
                    _ => bail!("unknown frame type {kind}"),
                }
            }
            if let Some(g) = mine {
                let pending: Vec<Value> = {
                    let mut p = phone.lock().unwrap();
                    ensure!(p.generation == g, "replaced or disconnected");
                    p.outbox.drain(..).collect()
                };
                if pinged.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    pinged = Some(std::time::Instant::now());
                    write_frame(&mut stream, 1, json!({"ping": latency::now_us()}).to_string().as_bytes())?;
                }
                for v in pending {
                    write_frame(&mut stream, 1, v.to_string().as_bytes())?;
                }
            }
        }
    })();

    if let Some(g) = mine {
        let mut p = phone.lock().unwrap();
        if p.generation == g {
            p.connected = None;
            p.decoder = [None; 2];
            for v in &p.video {
                *v.lock().unwrap() = None;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_timing_is_optional() {
        assert_eq!(video_payload(&[0, 1, 7, 8]).unwrap(), (None, &[7, 8][..]));
        let mut body = vec![0, TIMED];
        body.extend(123_456i64.to_be_bytes());
        body.extend(789u32.to_be_bytes());
        body.push(9);
        assert_eq!(video_payload(&body).unwrap(), (Some((123_456, 789)), &[9][..]));
        assert!(video_payload(&body[..6]).is_err());
    }

    #[test]
    fn frames_split_across_reads() {
        let mut wire = Vec::new();
        write_frame(&mut wire, 1, b"{}").unwrap();
        write_frame(&mut wire, 3, &[1, 2, 3, 4]).unwrap();
        let mut buf = wire[..9].to_vec();
        assert_eq!(parse(&mut buf).unwrap(), vec![(1, b"{}".to_vec())]);
        buf.extend_from_slice(&wire[9..]);
        assert_eq!(parse(&mut buf).unwrap(), vec![(3, vec![1, 2, 3, 4])]);
        assert!(parse(&mut vec![1, 255, 255, 255, 255]).is_err());
    }
}
