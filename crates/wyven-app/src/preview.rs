//! Live preview: a small web server on 127.0.0.1 that serves the project folder and reloads the
//! page in the browser when a file it showed changes (saved from Wyven or anywhere else).
//!
//! Each HTML page gets a short script that listens on `/__wyven/events` (server-sent events);
//! a watcher thread compares the modification times of all files the browser loaded.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

const EVENTS: &str = "/__wyven/events";
const SCRIPT: &str = "<script>/* Wyven live preview */(function(){var s=new EventSource('/__wyven/events');s.onmessage=function(){location.reload()};})();</script>";

struct Shared {
    root: PathBuf,
    /// Files the browser loaded and their modification time then.
    watched: Mutex<HashMap<PathBuf, Option<SystemTime>>>,
    /// Bumped on every change; event streams wait for it.
    generation: Mutex<u64>,
    changed: Condvar,
    stop: AtomicBool,
}

/// A running preview server; dropping it stops it.
pub struct Preview {
    shared: Arc<Shared>,
    port: u16,
}

impl Preview {
    pub fn start(root: &Path) -> std::io::Result<Self> {
        let root = root.canonicalize()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let shared = Arc::new(Shared {
            root,
            watched: Mutex::new(HashMap::new()),
            generation: Mutex::new(0),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            while !s.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let s = s.clone();
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = serve(&s, stream);
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            while !s.stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                let mut changed = false;
                if let Ok(mut w) = s.watched.lock() {
                    for (path, seen) in w.iter_mut() {
                        let now = modified(path);
                        if now != *seen {
                            *seen = now;
                            changed = true;
                        }
                    }
                }
                if changed {
                    bump(&s);
                }
            }
        });
        Ok(Self { shared, port })
    }

    /// The address of a file under the root (`None`: outside it).
    pub fn url_for(&self, file: &Path) -> Option<String> {
        let file = file.canonicalize().ok()?;
        let rel = file.strip_prefix(&self.shared.root).ok()?;
        let parts: Vec<String> = rel.components().map(|c| encode(&c.as_os_str().to_string_lossy())).collect();
        Some(format!("http://127.0.0.1:{}/{}", self.port, parts.join("/")))
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        bump(&self.shared);
    }
}

fn bump(s: &Shared) {
    if let Ok(mut g) = s.generation.lock() {
        *g += 1;
    }
    s.changed.notify_all();
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The file a request path names, only inside the root.
fn resolve(root: &Path, url_path: &str) -> Option<PathBuf> {
    let decoded = decode(url_path.split(['?', '#']).next().unwrap_or(""));
    let mut path = root.to_path_buf();
    for c in Path::new(decoded.trim_start_matches('/')).components() {
        match c {
            Component::Normal(n) => path.push(n),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if path.is_dir() {
        path.push("index.html");
    }
    let path = path.canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("mp4") => "video/mp4",
        Some("mp3") => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

/// The page with the reload script before `</body>` (or at the end).
fn inject(html: &str) -> String {
    match html.to_ascii_lowercase().rfind("</body>") {
        Some(i) => format!("{}{SCRIPT}{}", &html[..i], &html[i..]),
        None => format!("{html}{SCRIPT}"),
    }
}

fn serve(s: &Shared, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
    }
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        return stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    if target == EVENTS {
        return events(s, stream);
    }
    let Some(path) = resolve(&s.root, target) else {
        let body = "<h1>404</h1><p>Not found in the preview folder.</p>";
        let head = format!("HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        stream.write_all(head.as_bytes())?;
        return stream.write_all(body.as_bytes());
    };
    let mut body = std::fs::read(&path)?;
    if let Ok(mut w) = s.watched.lock() {
        w.insert(path.clone(), modified(&path));
    }
    let kind = content_type(&path);
    if kind.starts_with("text/html") {
        body = inject(&String::from_utf8_lossy(&body)).into_bytes();
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if method == "GET" {
        stream.write_all(&body)?;
    }
    Ok(())
}

/// Server-sent events: `reload` after each change, a comment every 15 s to notice closed tabs.
fn events(s: &Shared, mut stream: TcpStream) -> std::io::Result<()> {
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\nretry: 1000\n\n")?;
    let mut seen = *s.generation.lock().map_err(|_| std::io::Error::other("lock"))?;
    loop {
        let g = s.generation.lock().map_err(|_| std::io::Error::other("lock"))?;
        let (g, _) = s.changed.wait_timeout_while(g, Duration::from_secs(15), |g| *g == seen).map_err(|_| std::io::Error::other("lock"))?;
        let now = *g;
        drop(g);
        if s.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if now != seen {
            seen = now;
            stream.write_all(b"data: reload\n\n")?;
        } else {
            stream.write_all(b": ping\n\n")?;
        }
        stream.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn serves_files_injects_reload_and_reports_changes() {
        let dir = std::env::temp_dir().join(format!("wyven-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("css dir")).unwrap();
        std::fs::write(dir.join("index.html"), "<html><body><h1>Hi</h1></body></html>").unwrap();
        std::fs::write(dir.join("css dir").join("a.css"), "h1{color:red}").unwrap();
        std::fs::write(dir.parent().unwrap().join("wyven-preview-secret.txt"), "no").unwrap();
        let p = Preview::start(&dir).unwrap();
        let url = p.url_for(&dir.join("css dir").join("a.css")).unwrap();
        assert!(url.ends_with("/css%20dir/a.css"), "{url}");

        let page = get(p.port, "/");
        assert!(page.contains("text/html") && page.contains("<h1>Hi</h1><script>"), "{page}");
        assert!(get(p.port, "/css%20dir/a.css").ends_with("h1{color:red}"));
        assert!(get(p.port, "/../wyven-preview-secret.txt").starts_with("HTTP/1.1 404"));
        assert!(get(p.port, "/%2e%2e/wyven-preview-secret.txt").starts_with("HTTP/1.1 404"));

        // A change to a served file reaches the event stream.
        let mut ev = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
        ev.write_all(b"GET /__wyven/events HTTP/1.1\r\n\r\n").unwrap();
        ev.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::thread::sleep(Duration::from_millis(1100)); // mtime resolution
        std::fs::write(dir.join("css dir").join("a.css"), "h1{color:blue}").unwrap();
        let mut got = String::new();
        let mut buf = [0u8; 512];
        while !got.contains("data: reload") {
            let n = ev.read(&mut buf).unwrap();
            assert!(n > 0);
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        drop(p);
        let _ = std::fs::remove_file(dir.parent().unwrap().join("wyven-preview-secret.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Serves `WYVEN_PREVIEW_DIR` for two minutes to try it in a browser:
    /// `cargo test -p wyven-app -- --ignored preview_for_a_browser --nocapture`
    #[test]
    #[ignore = "keeps a server running for a manual check"]
    fn preview_for_a_browser() {
        let dir = PathBuf::from(std::env::var("WYVEN_PREVIEW_DIR").unwrap());
        let p = Preview::start(&dir).unwrap();
        println!("PREVIEW {}", p.url_for(&dir.join("index.html")).unwrap());
        std::thread::sleep(Duration::from_secs(120));
    }
}
