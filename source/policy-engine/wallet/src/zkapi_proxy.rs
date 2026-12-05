//! Wallet-owned UDS inference proxy. The Go-client backend remains explicitly disconnected.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRole {
    Planner,
    Extractor,
}

/// A provider-compatible request body preserved as received from the pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferenceRequest {
    pub role: ModelRole,
    pub body: Vec<u8>,
}

impl InferenceRequest {
    pub fn new(role: ModelRole, body: Vec<u8>) -> Result<Self, &'static str> {
        let parsed: Value =
            serde_json::from_slice(&body).map_err(|_| "request body is not JSON")?;
        if !parsed.is_object() {
            return Err("request body must be a JSON object");
        }
        Ok(Self { role, body })
    }
}

/// Streaming response shape so the proxy does not buffer completions.
pub struct InferenceResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

/// Completion backend forwarding requests to the Go client over HTTP on UDS.
pub trait CompletionBackend: Send + Sync {
    fn complete(&self, request: InferenceRequest) -> io::Result<InferenceResponse>;
}

pub struct GoClientBackend {
    socket_path: PathBuf,
    bearer_token: Option<String>,
}

#[cfg(not(target_os = "macos"))]
pub fn client_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("ZKAPI_CLIENTD_SOCKET") {
        return PathBuf::from(path);
    }
    if let Some(path) = std::env::var_os("ZKAPI_CLIENTD_CONFIG_DIR") {
        return PathBuf::from(path).join("clientd.sock");
    }
    if let Some(path) = std::env::var_os("OA_CHAT_CONFIG_DIR") {
        return PathBuf::from(path).join("clientd.sock");
    }
    let config_base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/nonexistent"));
    let current = config_base.join("zkapi-clientd");
    let legacy = config_base.join("oa-chat");
    let selected = if current.join("config.json").exists() || !legacy.join("config.json").exists() {
        current
    } else {
        legacy
    };
    selected.join("clientd.sock")
}

impl GoClientBackend {
    pub fn new(socket_path: impl Into<PathBuf>, bearer_token: Option<String>) -> Self {
        Self {
            socket_path: socket_path.into(),
            bearer_token,
        }
    }
}

/// The Go API's optional local bearer credential is stored in its private
/// profile. Load it only when that profile requires authentication; provider
/// credentials remain in the Python pipeline and are never read here.
pub fn configured_client_api_key(socket_path: &Path) -> Option<String> {
    let config_path = socket_path.parent()?.join("config.json");
    let metadata = fs::symlink_metadata(&config_path).ok()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.permissions().mode() & 0o077 != 0
        || metadata.uid() != unsafe { libc::geteuid() }
    {
        return None;
    }
    let config: Value = serde_json::from_slice(&fs::read(config_path).ok()?).ok()?;
    if config.get("require_api_key")?.as_bool()? {
        config
            .get("api_key")?
            .as_str()
            .filter(|key| key.len() >= 32 && !key.contains(['\r', '\n']))
            .map(str::to_owned)
    } else {
        None
    }
}

impl CompletionBackend for GoClientBackend {
    fn complete(&self, request: InferenceRequest) -> io::Result<InferenceResponse> {
        verify_peer_socket(&self.socket_path)?;
        let mut stream = UnixStream::connect(&self.socket_path)?;
        let role = match request.role {
            ModelRole::Planner => "pllm",
            ModelRole::Extractor => "qllm",
        };
        write!(
            stream,
            "POST /v1/chat/completions HTTP/1.1\r\nHost: zkapi-clientd\r\nContent-Type: application/json\r\nAccept: text/event-stream, application/json\r\nX-Wallet-Model-Role: {role}\r\nContent-Length: {}\r\nConnection: close\r\n",
            request.body.len()
        )?;
        if let Some(token) = &self.bearer_token {
            if token.contains(['\r', '\n']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid Go client API token",
                ));
            }
            write!(stream, "Authorization: Bearer {token}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(&request.body)?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line)?;
        let mut status_parts = status_line.split_whitespace();
        if status_parts.next() != Some("HTTP/1.1") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid zkapi-clientd HTTP response",
            ));
        }
        let status = status_parts
            .next()
            .and_then(|part| part.parse::<u16>().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing zkapi-clientd response status",
                )
            })?;
        let mut headers = Vec::new();
        let mut chunked = false;
        let mut content_length = None;
        let mut total = status_line.len();
        loop {
            let mut line = String::new();
            let count = reader.read_line(&mut line)?;
            if count == 0 || total + count > 64 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid or oversized zkapi-clientd headers",
                ));
            }
            total += count;
            if line == "\r\n" {
                break;
            }
            let (name, value) = line
                .trim_end_matches(['\r', '\n'])
                .split_once(':')
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "malformed zkapi-clientd header")
                })?;
            let value = value.trim().to_owned();
            match name.to_ascii_lowercase().as_str() {
                "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => {
                    chunked = true
                }
                "content-length" => content_length = value.parse::<u64>().ok(),
                "connection" | "transfer-encoding" => continue,
                _ => headers.push((name.to_owned(), value)),
            }
        }
        let body: Box<dyn Read + Send> = if chunked {
            Box::new(ChunkedReader::new(reader))
        } else if let Some(length) = content_length {
            Box::new(reader.take(length))
        } else {
            Box::new(reader)
        };
        Ok(InferenceResponse {
            status,
            headers,
            body,
        })
    }
}

pub(crate) fn verify_peer_socket(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().len() >= 108 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "zkapi-clientd socket path is invalid",
        ));
    }
    let parent = fs::symlink_metadata(path.parent().unwrap_or_else(|| Path::new("/")))?;
    let metadata = fs::symlink_metadata(path)?;
    if !parent.is_dir()
        || parent.file_type().is_symlink()
        || parent.permissions().mode() & 0o077 != 0
        || parent.uid() != unsafe { libc::geteuid() }
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "zkapi-clientd socket directory is not private",
        ));
    }
    if !metadata.file_type().is_socket() || metadata.permissions().mode() & 0o777 != 0o600 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "zkapi-clientd socket must be a mode 0600 Unix socket",
        ));
    }
    // The wallet and client daemon run as the same user; refuse a socket planted
    // by another account before sending inference input or credentials.
    let effective_uid = unsafe { libc::geteuid() };
    if metadata.uid() != effective_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "zkapi-clientd socket has an unexpected owner",
        ));
    }
    Ok(())
}

pub(crate) struct ChunkedReader<R> {
    reader: R,
    remaining: u64,
    finished: bool,
}

impl<R: BufRead> ChunkedReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            remaining: 0,
            finished: false,
        }
    }
}

impl<R: BufRead> Read for ChunkedReader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() || self.finished {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut line = String::new();
            self.reader.read_line(&mut line)?;
            let size = line
                .trim_end_matches(['\r', '\n'])
                .split(';')
                .next()
                .unwrap_or("");
            self.remaining = u64::from_str_radix(size, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk size"))?;
            if self.remaining == 0 {
                loop {
                    line.clear();
                    self.reader.read_line(&mut line)?;
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                self.finished = true;
                return Ok(0);
            }
        }
        let max = output.len().min(self.remaining as usize);
        let count = self.reader.read(&mut output[..max])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated chunked response",
            ));
        }
        self.remaining -= count as u64;
        if self.remaining == 0 {
            let mut ending = [0; 2];
            self.reader.read_exact(&mut ending)?;
            if &ending != b"\r\n" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid chunk terminator",
                ));
            }
        }
        Ok(count)
    }
}

/// The wallet-owned listener. Its path lives inside the wallet's private per-run session dir.
pub struct Server {
    path: PathBuf,
    inode: (u64, u64),
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn bind(path: &Path, backend: Arc<dyn CompletionBackend>) -> io::Result<Self> {
        if path.exists() || fs::symlink_metadata(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "wallet proxy socket path already exists",
            ));
        }
        let listener = UnixListener::bind(path)?;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(path);
            return Err(error);
        }
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() {
            let _ = fs::remove_file(path);
            return Err(io::Error::other("wallet proxy path is not a socket"));
        }
        listener.set_nonblocking(true)?;
        let inode = (meta.dev(), meta.ino());
        let stop = Arc::new(AtomicBool::new(false));
        let loop_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("zkapi-wallet-proxy".into())
            .spawn(move || {
                while !loop_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let backend = Arc::clone(&backend);
                            let _ = thread::Builder::new()
                                .name("zkapi-proxy-request".into())
                                .spawn(move || serve(stream, backend));
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            path: path.to_path_buf(),
            inode,
            stop,
            thread: Some(thread),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Remove only the socket this instance bound; a replacement is left untouched.
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|m| (m.dev(), m.ino()) == self.inode && m.file_type().is_socket())
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn serve(mut stream: UnixStream, backend: Arc<dyn CompletionBackend>) {
    let result = read_request(&mut stream).and_then(|request| backend.complete(request));
    match result {
        Ok(response) => write_response(&mut stream, response),
        Err(error) => {
            let _ = error;
            let body = serde_json::json!({
                "error": {"message": "zkAPI inference backend unavailable"}
            })
            .to_string();
            let response = InferenceResponse {
                status: 503,
                headers: vec![("content-type".into(), "application/json".into())],
                body: Box::new(io::Cursor::new(body.into_bytes())),
            };
            write_response(&mut stream, response);
        }
    }
}

fn read_request(stream: &mut UnixStream) -> io::Result<InferenceRequest> {
    const MAX_HEADERS: usize = 64 * 1024;
    const MAX_BODY: usize = 8 * 1024 * 1024;
    let mut headers = Vec::new();
    let mut byte = [0u8; 1];
    while headers.len() < MAX_HEADERS && !headers.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        headers.push(byte[0]);
    }
    if !headers.ends_with(b"\r\n\r\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP headers too large",
        ));
    }
    let text = std::str::from_utf8(&headers)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP headers"))?;
    let mut lines = text.split("\r\n");
    if lines.next() != Some("POST /v1/chat/completions HTTP/1.1") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported proxy route",
        ));
    }
    let (mut role, mut length, mut transfer_encoding) = (None, None, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "x-wallet-model-role" => role = Some(value.trim()),
            "content-length" => length = value.trim().parse::<usize>().ok(),
            "transfer-encoding" => transfer_encoding = Some(value.trim()),
            _ => {}
        }
    }
    if transfer_encoding.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chunked requests are unsupported",
        ));
    }
    let role = match role {
        Some("pllm") => ModelRole::Planner,
        Some("qllm") => ModelRole::Extractor,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing model role",
            ));
        }
    };
    let length = length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing content length"))?;
    if length > MAX_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    InferenceRequest::new(role, body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn write_response(stream: &mut UnixStream, mut response: InferenceResponse) {
    let status = response.status.clamp(200, 599);
    let _ = write!(stream, "HTTP/1.1 {status} {}\r\n", reason(status));
    let mut has_type = false;
    for (name, value) in response.headers {
        if name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("connection")
            || name.contains(['\r', '\n'])
            || value.contains(['\r', '\n'])
        {
            continue;
        }
        has_type |= name.eq_ignore_ascii_case("content-type");
        let _ = write!(stream, "{name}: {value}\r\n");
    }
    if !has_type {
        let _ = write!(stream, "content-type: application/json\r\n");
    }
    let _ = write!(
        stream,
        "transfer-encoding: chunked\r\nconnection: close\r\n\r\n"
    );
    let mut buf = [0; 16 * 1024];
    loop {
        match response.body.read(&mut buf) {
            Ok(0) => break,
            Ok(size) => {
                if write!(stream, "{size:X}\r\n").is_err()
                    || stream.write_all(&buf[..size]).is_err()
                    || stream.write_all(b"\r\n").is_err()
                {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n");
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Service Unavailable",
    }
}

#[cfg(test)]
mod interface_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct EchoBackend {
        expected_role: Option<ModelRole>,
        seen_roles: Arc<Mutex<Vec<ModelRole>>>,
    }

    impl CompletionBackend for EchoBackend {
        fn complete(&self, request: InferenceRequest) -> io::Result<InferenceResponse> {
            if self.expected_role.is_some_and(|role| request.role != role) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "wrong model role",
                ));
            }
            self.seen_roles.lock().unwrap().push(request.role);
            let role = match request.role {
                ModelRole::Planner => "pllm",
                ModelRole::Extractor => "qllm",
            };
            let body = serde_json::json!({
                "id": "test",
                "object": "chat.completion",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "{\"n\":7}"}, "finish_reason": "stop"}],
                "wallet_role": role,
                "request": String::from_utf8(request.body).unwrap(),
            })
            .to_string();
            Ok(InferenceResponse {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: Box::new(io::Cursor::new(body.into_bytes())),
            })
        }
    }

    fn socket_path() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        // /tmp on macOS: its temp folder is long, and a socket path must fit 104 bytes (D195).
        let base = if cfg!(target_os = "macos") {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        // A counter too: macOS clocks tick in microseconds, so parallel tests shared a socket.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        base.join(format!(
            "zkapi-proxy-{}-{stamp}-{n}.sock",
            std::process::id()
        ))
    }

    fn request(path: &Path, role: &str) -> String {
        let body = r#"{"model":"test","messages":[]}"#;
        let mut stream = UnixStream::connect(path).unwrap();
        write!(stream,
            "POST /v1/chat/completions HTTP/1.1\r\nHost: wallet-proxy\r\nX-Wallet-Model-Role: {role}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn uds_proxy_tags_role_returns_backend_stream_and_cleans_its_socket() {
        let path = socket_path();
        let server = Server::bind(
            &path,
            Arc::new(EchoBackend {
                expected_role: Some(ModelRole::Extractor),
                seen_roles: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let response = request(&path, "qllm");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("transfer-encoding: chunked\r\n"));
        assert!(response.contains("wallet_role") && response.contains("qllm"));
        assert!(response.contains("test"));
        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn missing_go_backend_returns_explicit_error_without_tcp_fallback() {
        let path = socket_path();
        let server = Server::bind(
            &path,
            Arc::new(GoClientBackend::new(
                "/tmp/nonexistent-zkapi-clientd.sock",
                None,
            )),
        )
        .unwrap();
        let response = request(&path, "pllm");
        assert!(response.starts_with("HTTP/1.1 503 Service Unavailable\r\n"));
        assert!(response.contains("backend unavailable"));
        drop(server);
    }

    #[test]
    fn go_client_backend_uses_uds_preserves_role_and_decodes_streaming_response() {
        use std::os::unix::net::UnixListener;
        let directory = socket_path();
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.join("clientd.sock");
        let listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let thread = thread::spawn(move || {
            for expected in ["pllm", "qllm"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let headers = String::from_utf8(request).unwrap();
                assert!(headers.contains("POST /v1/chat/completions HTTP/1.1"));
                assert!(headers.contains(&format!("X-Wallet-Model-Role: {expected}")));
                assert!(
                    headers.contains(
                        "Authorization: Bearer wallet-local-api-key-which-is-long-enough"
                    )
                );
                let mut length = 0usize;
                for line in headers.lines() {
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                assert!(String::from_utf8(body).unwrap().contains("\"model\""));
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").unwrap();
            }
        });
        let backend = GoClientBackend::new(
            &path,
            Some("wallet-local-api-key-which-is-long-enough".to_owned()),
        );
        for role in [ModelRole::Planner, ModelRole::Extractor] {
            let request =
                InferenceRequest::new(role, br#"{"model":"role-specific","messages":[]}"#.to_vec())
                    .unwrap();
            let mut response = backend.complete(request).unwrap();
            assert_eq!(response.status, 200);
            assert_eq!(
                response
                    .headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
                    .unwrap()
                    .1,
                "text/event-stream"
            );
            let mut output = Vec::new();
            response.body.read_to_end(&mut output).unwrap();
            assert_eq!(output, b"abcde");
        }
        thread.join().unwrap();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reads_only_the_private_profile_api_key_when_authentication_is_required() {
        let directory = socket_path();
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let socket = directory.join("clientd.sock");
        let config = directory.join("config.json");
        fs::write(
            &config,
            r#"{"require_api_key":true,"api_key":"wallet-local-api-key-which-is-long-enough"}"#,
        )
        .unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            configured_client_api_key(&socket).as_deref(),
            Some("wallet-local-api-key-which-is-long-enough")
        );
        fs::write(
            &config,
            r#"{"require_api_key":false,"api_key":"wallet-local-api-key-which-is-long-enough"}"#,
        )
        .unwrap();
        assert_eq!(configured_client_api_key(&socket), None);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn pipeline_model_gateway_calls_the_rust_wallet_proxy_over_uds() {
        let path = socket_path();
        let seen_roles = Arc::new(Mutex::new(Vec::new()));
        let server = Server::bind(
            &path,
            Arc::new(EchoBackend {
                expected_role: None,
                seen_roles: Arc::clone(&seen_roles),
            }),
        )
        .unwrap();
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .to_path_buf();
        let script = r#"
import os
from langchain_core.messages import HumanMessage
from pydantic import SecretStr
from pipeline.core.config import Endpoint, ModelRef, RoleModels, Settings
from pipeline.core.models import ModelGateway
planner = RoleModels(ModelRef("remote", "selected-planner", "provider"))
extractor = RoleModels(ModelRef("remote", "selected-extractor", "provider"))
settings = Settings(
    pllm=planner, qllm=extractor,
    remote={"provider": Endpoint("http://127.0.0.1:9/v1", SecretStr("must-not-be-sent"))},
    local_probe=False, inference_mode="zkapi", wallet_proxy_socket=os.environ["ZKAPI_TEST_SOCKET"],
)
gateway = ModelGateway(settings)
schema = {"type":"object", "required":["n"], "properties":{"n":{"type":"integer"}}}
for role in ("pllm", "qllm"):
    result = gateway.invoke_json(role, "test", [HumanMessage("return n")], schema)
    assert result.data == {"n": 7} and result.backend == "zkapi", result
"#;
        // CI and local setup prepare the project environment with uv sync.
        let output = Command::new("uv")
            .args(["run", "--offline", "--no-sync", "--project"])
            .arg(&repo)
            .args(["python", "-c", script])
            .current_dir(&repo)
            .env("ZKAPI_TEST_SOCKET", &path)
            .output()
            .expect("run the Python pipeline gateway against the Rust UDS listener");
        assert!(
            output.status.success(),
            "uv-run integration failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            *seen_roles.lock().unwrap(),
            [ModelRole::Planner, ModelRole::Extractor]
        );
        drop(server);
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod server_tests {
    use super::*;

    #[test]
    fn request_keeps_role_and_original_openai_json_bytes() {
        let body =
            br#"{ "model":"example", "messages":[{"role":"user","content":"hi"}], "stream":true }"#
                .to_vec();
        let request = InferenceRequest::new(ModelRole::Extractor, body.clone()).unwrap();
        assert_eq!(request.role, ModelRole::Extractor);
        assert_eq!(request.body, body);
    }

    #[test]
    fn request_rejects_invalid_or_non_object_json() {
        assert!(InferenceRequest::new(ModelRole::Planner, b"{".to_vec()).is_err());
        assert!(InferenceRequest::new(ModelRole::Planner, b"[]".to_vec()).is_err());
    }
}
