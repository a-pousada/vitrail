use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use tracing::debug;

/// Sandboxed loopback HTTP/1.1 static file server for Web wallpapers.
///
/// Serves ONLY files whose canonical path stays strictly inside `canonical_root`,
/// with full `HTTP 206 Partial Content` (`Range`) support for HTML5 `<audio>` / `<video>`.
pub struct LoopbackHttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl LoopbackHttpServer {
    pub fn start(root_dir: &Path) -> Result<Self> {
        let canonical_root = std::fs::canonicalize(root_dir)
            .with_context(|| format!("canonicalizing web wallpaper root {}", root_dir.display()))?;
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .context("binding ephemeral 127.0.0.1 loopback HTTP listener")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let root_arc = Arc::new(canonical_root);

        let worker = std::thread::Builder::new()
            .name("vitrail-web-http".to_string())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let root = Arc::clone(&root_arc);
                            std::thread::spawn(move || {
                                let _ = handle_connection(stream, &root);
                            });
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .context("spawning loopback HTTP server thread")?;

        Ok(Self {
            addr,
            stop,
            worker: Some(worker),
        })
    }

    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    pub fn entry_url(&self, rel_entry: &Path) -> String {
        let mut encoded = String::new();
        for comp in rel_entry.components() {
            if let Component::Normal(seg) = comp {
                encoded.push('/');
                encoded.push_str(&percent_encode_segment(&seg.to_string_lossy()));
            }
        }
        if encoded.is_empty() {
            encoded.push_str("/index.html");
        }
        format!("{}{}", self.origin(), encoded)
    }
}

impl Drop for LoopbackHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, canonical_root: &Path) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");

    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            range_header = Some(v.trim().to_string());
        }
    }

    if method != "GET" && method != "HEAD" {
        write_error(&mut stream, "405 Method Not Allowed", "Method Not Allowed")?;
        return Ok(());
    }

    let resolved = match resolve_safe_path(canonical_root, raw_target) {
        Ok(p) => p,
        Err(ResolveError::Forbidden) => {
            write_error(&mut stream, "403 Forbidden", "Forbidden")?;
            return Ok(());
        }
        Err(ResolveError::NotFound) => {
            write_error(&mut stream, "404 Not Found", "Not Found")?;
            return Ok(());
        }
    };

    let Ok(mut file) = File::open(&resolved) else {
        write_error(&mut stream, "404 Not Found", "Not Found")?;
        return Ok(());
    };
    let meta = file.metadata()?;
    let total_len = meta.len();
    let mime = guess_mime(&resolved);
    let head_only = method == "HEAD";

    if let Some(range_raw) = range_header
        && let Some((start, end)) = parse_byte_range(&range_raw, total_len)
    {
        let chunk_len = end - start + 1;
        let header = format!(
            "HTTP/1.1 206 Partial Content\r\n\
             Content-Type: {mime}\r\n\
             Content-Length: {chunk_len}\r\n\
             Content-Range: bytes {start}-{end}/{total_len}\r\n\
             Accept-Ranges: bytes\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Cache-Control: no-cache\r\n\
             Connection: close\r\n\r\n"
        );
        stream.write_all(header.as_bytes())?;
        if !head_only {
            file.seek(SeekFrom::Start(start))?;
            let mut bounded = file.take(chunk_len);
            let _ = std::io::copy(&mut bounded, &mut stream);
        }
        stream.flush()?;
        debug!(
            target = raw_target,
            start, end, "served 206 partial content"
        );
        return Ok(());
    }

    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {mime}\r\n\
         Content-Length: {total_len}\r\n\
         Accept-Ranges: bytes\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Cache-Control: no-cache\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        let _ = std::io::copy(&mut file, &mut stream);
    }
    stream.flush()?;
    Ok(())
}

fn write_error(stream: &mut TcpStream, status: &str, body: &str) -> Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResolveError {
    Forbidden,
    NotFound,
}

pub fn resolve_safe_path(canonical_root: &Path, raw_target: &str) -> Result<PathBuf, ResolveError> {
    let path_only = raw_target
        .split(['?', '#'])
        .next()
        .unwrap_or("/")
        .trim_start_matches('/');
    let decoded = percent_decode(path_only).ok_or(ResolveError::Forbidden)?;
    if decoded.contains('\0') {
        return Err(ResolveError::Forbidden);
    }

    let mut rel = PathBuf::new();
    for part in decoded.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(ResolveError::Forbidden);
        }
        rel.push(part);
    }

    let mut candidate = if rel.as_os_str().is_empty() {
        canonical_root.join("index.html")
    } else {
        canonical_root.join(&rel)
    };

    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }

    let canonical = std::fs::canonicalize(&candidate).map_err(|_| ResolveError::NotFound)?;
    if !canonical.starts_with(canonical_root) {
        return Err(ResolveError::Forbidden);
    }
    if !canonical.is_file() {
        return Err(ResolveError::NotFound);
    }
    Ok(canonical)
}

pub fn parse_byte_range(header: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_len - 1)
    };
    if start > end {
        return None;
    }
    Some((start, end))
}

pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn guess_mime(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" | "atlas" | "glsl" | "vert" | "frag" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_traversal_and_percent_encoded_escape_are_rejected() {
        let dir = std::env::temp_dir().join(format!("vitrail-http-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("index.html"), "<h1>ok</h1>").unwrap();
        std::fs::write(dir.join("sub").join("my file.txt"), "hello world").unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();

        assert!(resolve_safe_path(&root, "/index.html").is_ok());
        assert!(resolve_safe_path(&root, "/sub/my%20file.txt?v=1").is_ok());
        assert_eq!(
            resolve_safe_path(&root, "/../../etc/passwd"),
            Err(ResolveError::Forbidden)
        );
        assert_eq!(
            resolve_safe_path(&root, "/%2e%2e/%2e%2e/etc/passwd"),
            Err(ResolveError::Forbidden)
        );
        assert_eq!(
            resolve_safe_path(&root, "/missing.js"),
            Err(ResolveError::NotFound)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_server_serves_200_and_206_range() {
        let dir = std::env::temp_dir().join(format!("vitrail-http-srv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("audio.flac"), b"0123456789ABCDEF").unwrap();

        let srv = LoopbackHttpServer::start(&dir).unwrap();
        let mut s = TcpStream::connect(srv.addr).unwrap();
        s.write_all(b"GET /audio.flac HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=4-9\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();

        assert!(resp.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(resp.contains("Content-Type: audio/flac"));
        assert!(resp.contains("Content-Range: bytes 4-9/16"));
        assert!(resp.ends_with("456789"));

        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
