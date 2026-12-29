//! A small web server for OBS and the settings page, reachable from this PC only.
//! One thread per connection, one answer per connection; only `/events` stays open.

use crate::settings::{MergeError, SettingsHost};
use crate::startup::StartupEntry;
use crate::{assets, lock, widget_files};
use music_now_playing::{AlbumArt, NowPlaying};
use serde::Serialize;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::{AsRawSocket, FromRawSocket};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Networking::WinSock::*;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const READ_TIME: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(15);
const MAX_QUEUED: usize = 64; // a browser this far behind is stuck; drop it

/// What the pages show and change.
pub struct Routes {
    pub current: Box<dyn Fn() -> NowPlaying + Send + Sync>,
    pub art: Box<dyn Fn() -> Option<Arc<AlbumArt>> + Send + Sync>,
    pub programs: fn() -> Vec<String>,
    pub settings: Arc<SettingsHost>,
    pub startup: StartupEntry,
    pub widget_url: String,
}

#[derive(Clone)]
pub struct Server(Arc<Inner>);

struct Inner {
    port: u16,
    routes: Routes,
    clients: Mutex<Vec<Client>>,
}

/// A browser listening to `/events`. It has its own queue and thread, so a stalled one never blocks the others.
struct Client {
    queue: SyncSender<Arc<str>>,
    stream: TcpStream,
}

struct Request {
    method: String,
    path: String,
    query: String,
    host: String,
    origin: Option<String>,
    body: Vec<u8>,
}

struct Response {
    status: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Server {
    /// Fails when another program uses the port.
    pub fn start(port: u16, routes: Routes) -> io::Result<Self> {
        // A program listening on every address owns the port too, but Windows would only tell us here.
        // Nothing listens on these two, and they close right away.
        bind_alone((Ipv4Addr::UNSPECIFIED, port).into())?;
        if_ipv6(bind_alone((Ipv6Addr::UNSPECIFIED, port).into()))?;
        let v4 = listen((Ipv4Addr::LOCALHOST, port).into())?;
        let v6 = if_ipv6(listen((Ipv6Addr::LOCALHOST, port).into()))?;
        let server = Self(Arc::new(Inner { port, routes, clients: Mutex::default() }));
        for listener in [Some(v4), v6].into_iter().flatten() {
            let server = server.clone();
            std::thread::spawn(move || server.accept(listener));
        }
        let pinger = server.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(PING_EVERY);
                pinger.send_raw(": ping\n\n".into());
            }
        });
        Ok(server)
    }

    /// Sends a message to every open page.
    pub fn send(&self, event: &str, data: &impl Serialize) {
        self.send_raw(message(event, data));
    }

    fn send_raw(&self, message: Arc<str>) {
        lock(&self.0.clients).retain(|c| {
            let ok = c.queue.try_send(message.clone()).is_ok();
            if !ok {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
            ok
        });
    }

    fn accept(&self, listener: TcpListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let server = self.clone();
                    // No thread to spare: the connection just closes.
                    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || server.serve(stream));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)), // e.g. out of sockets: don't spin
            }
        }
    }

    /// A broken or too slow connection is simply dropped.
    fn serve(&self, mut stream: TcpStream) -> Option<()> {
        let request = Request::read(&mut stream)?;
        stream.set_write_timeout(Some(READ_TIME)).ok()?;
        if !request.host.eq_ignore_ascii_case(&format!("localhost:{}", self.0.port)) {
            // Another name for this PC: a website may be pretending to be local (DNS rebinding).
            return Response::status("400 Bad Request").write(&mut stream);
        }
        if request.method == "GET" && request.path == "/events" {
            return self.stream_events(stream, request.origin);
        }
        self.answer(&request).write(&mut stream)
    }

    fn stream_events(&self, mut stream: TcpStream, origin: Option<String>) -> Option<()> {
        let mut head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n".to_string();
        // Widgets opened as a local file send Origin "null" (file:///) or "http://absolute" (OBS "Local file").
        if let Some(o) = origin.filter(|o| o == "null" || o == "http://absolute") {
            head += &format!("Access-Control-Allow-Origin: {o}\r\n");
        }
        stream.write_all((head + "\r\n").as_bytes()).ok()?;
        stream.set_write_timeout(None).ok()?; // a full queue closes the connection instead

        let (queue, messages) = sync_channel(MAX_QUEUED);
        {
            // Built under the same lock as `send`, so nothing sent in between is missed.
            let mut clients = lock(&self.0.clients);
            let r = &self.0.routes;
            for m in [message("settings", &r.settings.get()), message("nowplaying", &(r.current)()), message("build", &widget_files::build())] {
                queue.try_send(m).ok()?;
            }
            clients.push(Client { queue, stream: stream.try_clone().ok()? });
        }
        for m in messages {
            if stream.write_all(m.as_bytes()).is_err() {
                break; // the browser went away; the next send drops its queue
            }
        }
        Some(())
    }

    fn answer(&self, req: &Request) -> Response {
        let r = &self.0.routes;
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/") => Response { headers: vec![("Location", "/settings".into())], ..Response::status("302 Found") },
            ("GET", "/widget") => Response::asset("widget.html"),
            ("GET", "/settings") => Response::asset("settings.html"),
            ("GET", "/config.js") => Response::ok("text/javascript; charset=utf-8", widget_files::config_js(self.0.port)),
            ("GET", "/api/info") => {
                Response::json(&serde_json::json!({ "widgetUrl": r.widget_url, "version": env!("CARGO_PKG_VERSION") }))
            }
            ("GET", "/art") => match (r.art)() {
                // Only the current cover: an old ?v= must never get (and cache) a newer image.
                Some(a) if req.query.split('&').any(|p| p.strip_prefix("v=") == Some(&a.version)) => {
                    let mut res = Response::ok("", a.bytes.clone());
                    let kind = a.content_type.replace(|c: char| c.is_control(), ""); // the player chose this text
                    res.headers = vec![("Content-Type", kind), ("Cache-Control", "max-age=86400".into())];
                    res
                }
                _ => Response::status("404 Not Found"),
            },
            ("GET", "/api/settings") => Response::json(&r.settings.get()),
            ("GET", "/api/apps") => Response::json(&r.settings.apps()),
            ("GET", "/api/programs") => Response::json(&(r.programs)()),
            ("GET", "/api/startup") => startup_state(r.startup.is_enabled()),
            ("POST", "/api/settings" | "/api/startup") if !is_local_origin(req.origin.as_deref()) => Response::status("403 Forbidden"),
            ("POST", "/api/settings") => match r.settings.merge(&req.body) {
                Ok(s) => Response::json(&s),
                Err(MergeError::Invalid) => Response::status("400 Bad Request"),
                Err(MergeError::NotSaved) => Response::status("500 Internal Server Error"),
            },
            ("POST", "/api/startup") => {
                let on = serde_json::from_slice::<serde_json::Value>(&req.body).ok().and_then(|v| v["enabled"].as_bool());
                on.map_or(Response::status("400 Bad Request"), |on| startup_state(r.startup.set(on)))
            }
            ("GET", path) => Response::asset(&path[1..]),
            _ => Response::status("405 Method Not Allowed"),
        }
    }
}

fn startup_state(enabled: bool) -> Response {
    Response::json(&serde_json::json!({ "enabled": enabled }))
}

/// Blocks other websites open in the streamer's browser from rewriting settings.
fn is_local_origin(origin: Option<&str>) -> bool {
    let Some(origin) = origin else { return true };
    let Some(host) = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")) else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    ["localhost", "127.0.0.1", "[::1]"].contains(&name)
}

/// One line of JSON. "<" is escaped so a song title never travels as markup.
fn json(data: &impl Serialize) -> String {
    serde_json::to_string(data).unwrap_or_default().replace('<', "\\u003c")
}

fn message(event: &str, data: &impl Serialize) -> Arc<str> {
    format!("event: {event}\ndata: {}\n\n", json(data)).into()
}

impl Response {
    fn status(status: &'static str) -> Self {
        Self { status, headers: vec![], body: vec![] }
    }

    fn ok(content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self { status: "200 OK", headers: vec![("Content-Type", content_type.into())], body: body.into() }
    }

    fn json(data: &impl Serialize) -> Self {
        Self::ok("application/json; charset=utf-8", json(data))
    }

    fn asset(name: &str) -> Self {
        let Some((bytes, content_type)) = assets::get(name) else { return Self::status("404 Not Found") };
        let mut res = Self::ok(content_type, bytes);
        res.headers.push(("Cache-Control", "no-cache".into()));
        res
    }

    fn write(self, stream: &mut TcpStream) -> Option<()> {
        let mut head = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n", self.status, self.body.len());
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        stream.write_all((head + "\r\n").as_bytes()).ok()?;
        stream.write_all(&self.body).ok()
    }
}

impl Request {
    /// None when it is malformed, too large or too slow.
    fn read(stream: &mut TcpStream) -> Option<Self> {
        let deadline = Instant::now() + READ_TIME;
        let mut data = Vec::new();
        let head_end = loop {
            if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if data.len() > MAX_HEAD {
                return None;
            }
            read_some(stream, &mut data, deadline)?;
        };
        let mut body = data.split_off(head_end + 4);
        let head = String::from_utf8(data).ok()?;
        let mut lines = head.trim_end().split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?, first.next()?);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if !path.starts_with('/') {
            return None;
        }

        let (mut host, mut origin, mut length) = (String::new(), None, 0);
        for line in lines {
            let (name, value) = line.split_once(':')?;
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "host" => host = value.into(),
                "origin" => origin = Some(value.to_string()),
                "content-length" => length = value.parse().ok()?,
                "transfer-encoding" => return None, // no browser sends our small requests in chunks
                _ => {}
            }
        }
        if length > MAX_BODY {
            return None;
        }
        while body.len() < length {
            read_some(stream, &mut body, deadline)?;
        }
        body.truncate(length);
        Some(Self { method: method.into(), path: path.into(), query: query.into(), host, origin, body })
    }
}

fn read_some(stream: &mut TcpStream, data: &mut Vec<u8>, deadline: Instant) -> Option<()> {
    let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
    stream.set_read_timeout(Some(left)).ok()?;
    let mut buf = [0; 4096];
    let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
    data.extend_from_slice(&buf[..n]);
    Some(())
}

/// None when this PC has IPv6 turned off.
fn if_ipv6<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Err(e) if [WSAEAFNOSUPPORT, WSAEADDRNOTAVAIL].iter().any(|c| e.raw_os_error() == Some(c.0)) => Ok(None),
        r => r.map(Some),
    }
}

fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0)
}

fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
    let listener = bind_alone(addr)?;
    match unsafe { windows::Win32::Networking::WinSock::listen(SOCKET(listener.as_raw_socket() as _), 64) } {
        0 => Ok(listener),
        _ => Err(last_error()),
    }
}

/// Takes an address without sharing it: `TcpListener::bind` may let two programs open the same port.
fn bind_alone(addr: SocketAddr) -> io::Result<TcpListener> {
    unsafe {
        let mut wsa = WSADATA::default();
        let failed = WSAStartup(0x202, &mut wsa);
        if failed != 0 {
            return Err(io::Error::from_raw_os_error(failed));
        }
        let family = if addr.is_ipv4() { AF_INET } else { AF_INET6 };
        let raw = socket(family.0 as i32, SOCK_STREAM, IPPROTO_TCP.0).map_err(|_| last_error())?;
        let socket = TcpListener::from_raw_socket(raw.0 as _); // closes it on every way out
        if setsockopt(raw, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&1i32.to_ne_bytes())) != 0 {
            return Err(last_error());
        }
        let bound = match addr {
            SocketAddr::V4(a) => {
                let a = SOCKADDR_IN::from(a);
                bind(raw, (&raw const a).cast(), size_of_val(&a) as i32)
            }
            SocketAddr::V6(a) => {
                let a = SOCKADDR_IN6::from(a);
                bind(raw, (&raw const a).cast(), size_of_val(&a) as i32)
            }
        };
        if bound == 0 { Ok(socket) } else { Err(last_error()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::tests::TestKey;
    use crate::{TestDir, test_dir};
    use music_now_playing::Palette;

    struct Fixture {
        port: u16,
        server: Server,
        now: Arc<Mutex<NowPlaying>>,
        art: Arc<Mutex<Option<Arc<AlbumArt>>>>,
        settings: Arc<SettingsHost>,
        dir: TestDir,
        _key: TestKey,
    }

    fn routes(settings: Arc<SettingsHost>, key: &TestKey) -> Routes {
        Routes {
            current: Box::new(NowPlaying::default),
            art: Box::new(|| None),
            programs: || vec!["foobar2000".into(), "Melon".into()],
            settings,
            startup: key.entry(r"C:\w\MusicNowPlayingWidget.exe"),
            widget_url: "file:///C:/w/widget.html".into(),
        }
    }

    fn start() -> Fixture {
        let (dir, key) = (test_dir("http"), TestKey::new());
        let settings = Arc::new(SettingsHost::open(dir.path().join("settings.json")));
        let now = Arc::new(Mutex::new(NowPlaying::default()));
        let art = Arc::new(Mutex::new(None));
        for _ in 0..10 {
            let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let (n, a) = (now.clone(), art.clone());
            let r = Routes { current: Box::new(move || lock(&n).clone()), art: Box::new(move || lock(&a).clone()), ..routes(settings.clone(), &key) };
            if let Ok(server) = Server::start(port, r) {
                return Fixture { port, server, now, art, settings, dir, _key: key };
            }
        }
        panic!("no free port");
    }

    impl Fixture {
        fn connect(&self) -> TcpStream {
            let s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s
        }

        fn raw(&self, request: &str) -> String {
            let mut s = self.connect();
            let _ = s.write_all(request.as_bytes());
            let mut out = vec![];
            let _ = s.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        }

        fn get(&self, path: &str) -> String {
            self.raw(&format!("GET {path} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", self.port))
        }

        fn post(&self, path: &str, body: &str, origin: &str) -> String {
            let origin = if origin.is_empty() { String::new() } else { format!("Origin: {origin}\r\n") };
            self.raw(&format!("POST {path} HTTP/1.1\r\nHost: localhost:{}\r\n{origin}Content-Length: {}\r\n\r\n{body}", self.port, body.len()))
        }

        fn events(&self, origin: &str) -> TcpStream {
            let mut s = self.connect();
            write!(s, "GET /events HTTP/1.1\r\nHost: localhost:{}\r\nOrigin: {origin}\r\n\r\n", self.port).unwrap();
            s
        }
    }

    fn read_until(s: &mut TcpStream, text: &str) -> String {
        let mut got = vec![];
        let mut buf = [0; 4096];
        while !String::from_utf8_lossy(&got).contains(text) {
            let n = s.read(&mut buf).unwrap_or(0);
            assert!(n > 0, "no {text:?} in {}", String::from_utf8_lossy(&got));
            got.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    fn body(response: &str) -> &str {
        response.split_once("\r\n\r\n").unwrap().1
    }

    #[test]
    fn serves_pages_and_files() {
        let f = start();
        assert!(f.get("/").contains("302 Found\r\n") && f.get("/").contains("Location: /settings\r\n"));
        for path in ["/widget?style=B", "/settings"] {
            let r = f.get(path);
            assert!(r.starts_with("HTTP/1.1 200 OK\r\n") && r.contains("Content-Type: text/html; charset=utf-8\r\n"), "{path}");
        }
        assert!(f.get("/i18n/ja.json").contains("設定"));
        assert!(f.get("/nope.html").starts_with("HTTP/1.1 404 "));
        assert!(f.get("/../Cargo.toml").starts_with("HTTP/1.1 404 "));
        assert!(f.get("/config.js").contains(&format!("window.ONP_PORT = {};", f.port)));
        assert_eq!(r#"["foobar2000","Melon"]"#, body(&f.get("/api/programs")));
        let info = f.get("/api/info");
        assert!(info.contains("file:///C:/w/widget.html") && info.contains(concat!("\"version\":\"", env!("CARGO_PKG_VERSION"))));
        assert!(f.raw(&format!("DELETE / HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", f.port)).starts_with("HTTP/1.1 405 "));
    }

    #[test]
    fn answers_on_ipv6_too() {
        let f = start();
        let Ok(mut s) = TcpStream::connect(("::1", f.port)) else { return }; // no IPv6 on this PC
        write!(s, "GET /config.js HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", f.port).unwrap();
        read_until(&mut s, "ONP_PORT");
    }

    #[test]
    fn serves_only_the_current_cover() {
        let f = start();
        assert!(f.get("/art?v=1").starts_with("HTTP/1.1 404 "));
        *lock(&f.art) = Some(Arc::new(AlbumArt { bytes: b"abc".into(), content_type: "image/png\r\nX: y".into(), version: "NEW".into(), palette: None }));
        let r = f.get("/art?v=NEW");
        assert!(r.contains("Content-Type: image/pngX: y\r\n") && r.contains("max-age=86400"), "{r}");
        assert_eq!("abc", body(&r));
        assert!(f.get("/art?v=OLD").starts_with("HTTP/1.1 404 "));
    }

    #[test]
    fn settings_post_merges_and_saves() {
        let f = start();
        f.settings.remember("chrome.exe");
        let r = f.post("/api/settings", r##"{"defaultStyle":"Z","accentColor":"#112233"}"##, &format!("http://localhost:{}", f.port));
        assert!(r.starts_with("HTTP/1.1 200 "), "{r}");
        let s = f.settings.get();
        assert_eq!(("A", "#112233"), (s.default_style.as_str(), s.accent_color.as_str()));
        assert!(s.apps.get("chrome.exe").is_some());
        assert!(f.dir.path().join("settings.json").exists());
        assert!(f.get("/api/settings").contains("\"accentColor\":\"#112233\""));
        assert!(f.post("/api/settings", "not json", "").starts_with("HTTP/1.1 400 "));
    }

    #[test]
    fn a_failed_save_is_reported() {
        let f = start();
        std::fs::create_dir_all(f.dir.path().join("settings.json")).unwrap(); // a folder is in the way
        assert!(f.post("/api/settings", r#"{"showArt":false}"#, "").starts_with("HTTP/1.1 500 "));
    }

    #[test]
    fn other_websites_cannot_change_anything() {
        let f = start();
        for origin in ["https://evil.example", "null", "http://localhost.evil.example", "http://127.0.0.1@evil.example:80", "http://evil.example/localhost:1"] {
            assert!(f.post("/api/settings", r#"{"defaultStyle":"C"}"#, origin).starts_with("HTTP/1.1 403 "), "{origin}");
            assert!(f.post("/api/startup", r#"{"enabled":true}"#, origin).starts_with("HTTP/1.1 403 "), "{origin}");
        }
        assert_eq!("A", f.settings.get().default_style);
        assert_eq!(r#"{"enabled":false}"#, body(&f.get("/api/startup")));
    }

    #[test]
    fn other_host_names_are_refused() {
        let f = start();
        for host in ["Host: evil.example\r\n".to_string(), format!("Host: 127.0.0.1:{}\r\n", f.port), String::new()] {
            assert!(f.raw(&format!("GET /api/settings HTTP/1.1\r\n{host}\r\n")).starts_with("HTTP/1.1 400 "), "{host}");
        }
    }

    #[test]
    fn startup_turns_on_and_rejects_nonsense() {
        let f = start();
        assert_eq!(r#"{"enabled":false}"#, body(&f.get("/api/startup")));
        assert_eq!(r#"{"enabled":true}"#, body(&f.post("/api/startup", r#"{"enabled":true}"#, "")));
        assert_eq!(r#"{"enabled":true}"#, body(&f.get("/api/startup")));
        for bad in ["not json", r#"{"enabled":"yes"}"#, "{}", "[]"] {
            assert!(f.post("/api/startup", bad, "").starts_with("HTTP/1.1 400 "), "{bad}");
        }
        assert!(!f.get("/api/settings").to_lowercase().contains("startup"));
    }

    #[test]
    fn lists_seen_apps_by_name() {
        let f = start();
        f.settings.remember("Spotify.exe");
        f.settings.remember("chrome.exe");
        assert_eq!(r#"[{"appId":"chrome.exe","enabled":false},{"appId":"Spotify.exe","enabled":true}]"#, body(&f.get("/api/apps")));
    }

    #[test]
    fn events_start_with_the_whole_state_then_follow_changes() {
        let f = start();
        let palette = Palette { background: "#112233".into(), accent: "#FF8800".into(), text: "#FFFFFF".into() };
        *lock(&f.now) = NowPlaying { title: "<b>x</b>".into(), palette: Some(palette), ..Default::default() };
        let mut s = f.events("null");
        let text = read_until(&mut s, &format!("event: build\ndata: \"{}\"\n\n", widget_files::build()));
        assert!(text.contains("Content-Type: text/event-stream\r\n") && text.contains("event: settings\ndata: {\"port\""), "{text}");
        assert!(text.contains(r##""palette":{"background":"#112233","accent":"#FF8800","text":"#FFFFFF"}"##), "{text}");
        assert!(text.contains("u003cb") && !text.contains("<b>"), "{text}"); // titles are never raw markup
        f.server.send("nowplaying", &NowPlaying { title: "next".into(), ..Default::default() });
        read_until(&mut s, "\"title\":\"next\"");
    }

    #[test]
    fn events_allow_local_widget_files_only() {
        let f = start();
        for (origin, allowed) in [("null", true), ("http://absolute", true), ("https://evil.example", false)] {
            let head = read_until(&mut f.events(origin), "\r\n\r\n");
            assert_eq!(allowed, head.contains(&format!("Access-Control-Allow-Origin: {origin}\r\n")), "{head}");
        }
    }

    #[test]
    fn a_stalled_page_is_dropped_without_blocking_others() {
        let f = start();
        let _stalled = f.events("null"); // never reads
        let mut reader = f.events("null");
        read_until(&mut reader, "event: build");
        while lock(&f.server.0.clients).len() < 2 {
            std::thread::yield_now();
        }
        let big = "x".repeat(200_000);
        let started = Instant::now();
        let mut n = 0;
        while lock(&f.server.0.clients).len() == 2 {
            assert!(started.elapsed() < Duration::from_secs(20), "still connected after {n}");
            f.server.send("n", &(n, &big));
            read_until(&mut reader, &format!("data: [{n},"));
            read_until(&mut reader, "\n\n");
            n += 1;
        }
        f.server.send("nowplaying", &NowPlaying { title: "still here".into(), ..Default::default() });
        read_until(&mut reader, "still here");
    }

    #[test]
    fn requests_may_arrive_in_pieces() {
        let f = start();
        let mut s = f.connect();
        for part in ["POST /api/set", "tings HTTP/1.1\r\nHost: localhost:", &f.port.to_string(), "\r\ncontent-length: 17\r\n\r", "\n{\"showA", "rt\":false}"] {
            s.write_all(part.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        read_until(&mut s, "\"showArt\":false");
    }

    #[test]
    fn broken_or_huge_requests_only_lose_their_connection() {
        let f = start();
        let host = format!("Host: localhost:{}\r\n", f.port);
        for bad in [
            "\r\n\r\n".to_string(),
            "GET\r\n\r\n".into(),
            format!("GET http://evil.example/ HTTP/1.1\r\n{host}\r\n"),
            format!("GET / HTTP/1.1\r\n{host}X: {}\r\n\r\n", "a".repeat(MAX_HEAD + 5000)),
            format!("POST /api/settings HTTP/1.1\r\n{host}Content-Length: {}\r\n\r\n", MAX_BODY + 1),
            format!("POST /api/settings HTTP/1.1\r\n{host}Content-Length: -1\r\n\r\n"),
            format!("POST /api/settings HTTP/1.1\r\n{host}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
        ] {
            assert_eq!("", f.raw(&bad), "{}", &bad[..bad.len().min(80)]);
        }
        assert!(f.get("/settings").starts_with("HTTP/1.1 200 "));
    }

    #[test]
    fn a_port_in_use_is_an_error() {
        let f = start();
        let key = TestKey::new();
        assert!(Server::start(f.port, routes(f.settings.clone(), &key)).is_err());
        // Another program listening on every address, without asking for the port to itself.
        for every in ["0.0.0.0:0", "[::]:0"] {
            let other = TcpListener::bind(every).unwrap();
            assert!(Server::start(other.local_addr().unwrap().port(), routes(f.settings.clone(), &key)).is_err(), "{every}");
        }
    }
}
