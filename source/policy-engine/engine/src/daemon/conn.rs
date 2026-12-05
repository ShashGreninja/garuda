//! f03_engine_refactor. One client connection on `engine.sock`: JSON lines in both
//! directions (`engine-proto`), prompts and their answers.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use engine_proto::{Answer, FromEngine, MAX_LINE, Prompt, ToEngine};
use serde_json::Value;
use zeroize::Zeroize;

/// How long a prompt waits for the user before the request stops. An absolute deadline:
/// lines the client sends meanwhile don't extend it (BUG-02 of the second pentest).
const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);
/// How long one write may block. A client that stops reading would otherwise hold the
/// request, and with it `Ctx::busy`, for ever (BUG-08).
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// A request that stopped, with the stable code the client shows its own words for.
#[derive(Debug)]
pub struct Stop {
    pub code: &'static str,
    pub message: String,
    pub data: Value,
}

pub fn stop(code: &'static str, why: impl std::fmt::Display) -> Stop {
    Stop {
        code,
        message: why.to_string(),
        data: Value::Null,
    }
}

/// `?` on an engine error stops the request with `engine_error`.
impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Stop {
        stop("engine_error", format!("{e:#}"))
    }
}

pub type Outcome = std::result::Result<(String, Value), Stop>;

pub enum Read {
    Msg(ToEngine),
    Bad(String),
    Eof,
}

/// The connection's stream as the line reader sees it. With a deadline set, every `read`
/// waits only for the time left, so neither whole lines nor a line trickled in byte by
/// byte can keep a prompt open past it.
struct Timed {
    s: UnixStream,
    deadline: Option<Instant>,
}

impl std::io::Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(d) = self.deadline {
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the prompt's deadline passed",
                ));
            }
            self.s.set_read_timeout(Some(left))?;
        }
        self.s.read(buf)
    }
}

pub struct Conn {
    r: BufReader<Timed>,
    prompts: u64,
    /// A write failed or timed out: the connection is finished.
    dead: bool,
    /// The connecting user's login name (SO_PEERCRED), recorded as the approver.
    pub peer: Option<String>,
    /// When the user last answered a prompt: the request's `decided_at` (D91).
    pub decided_at: Option<u64>,
    /// The `requests.run_id`s the message being answered ran, for its `responses` row (D103).
    pub runs: Vec<String>,
    /// The `traceparent` the last message read carried (reference/ENGINE-SOCKET.md, "Tracing"),
    /// taken by `handle` for that message's span.
    pub trace: Option<String>,
    /// The id and code of the last `done` sent, so the message's span can say how it ended.
    pub last_done: Option<(String, String)>,
    /// Who asked for the request being run, when it is an external agent's (D201): every prompt
    /// carries it, and risky agent requests need the policy password (`daemon::agent_password`).
    pub origin: Option<String>,
    /// The Cedar decisions of the request being run (D204), written with its outcome.
    pub decisions: Vec<crate::storage::NewDecision>,
}

impl Conn {
    pub fn new(stream: UnixStream) -> std::io::Result<Conn> {
        let peer = peer_user(&stream);
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        Ok(Conn {
            // One descriptor per connection: writes go through the reader's own stream.
            r: BufReader::new(Timed {
                s: stream,
                deadline: None,
            }),
            prompts: 0,
            dead: false,
            peer,
            decided_at: None,
            runs: Vec::new(),
            trace: None,
            last_done: None,
            origin: None,
            decisions: Vec::new(),
        })
    }

    /// One message. The line buffer is wiped after parsing, since it may hold a password.
    pub fn read(&mut self) -> std::io::Result<Read> {
        if self.dead {
            return Ok(Read::Eof);
        }
        Ok(match read_line_limited(&mut self.r, MAX_LINE)? {
            Line::Eof => Read::Eof,
            Line::TooLong => Read::Bad(format!("line over {MAX_LINE} bytes")),
            Line::Data(mut bytes) => {
                let parsed = engine_proto::parse_client(&bytes);
                bytes.zeroize();
                match parsed {
                    // The id is echoed and logged: no newlines or escapes from a client (BUG-06).
                    Ok((m, _)) if !valid_id(id_of(&m)) => {
                        Read::Bad("an id is 1 to 64 of A-Z a-z 0-9 _ . : -".into())
                    }
                    Ok((m, trace)) => {
                        self.trace = trace;
                        Read::Msg(m)
                    }
                    Err(e) => Read::Bad(e.to_string()),
                }
            }
        })
    }

    pub fn send(&mut self, msg: &FromEngine) -> std::io::Result<()> {
        if self.dead {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let r = (&self.r.get_ref().s).write_all(&engine_proto::line(msg));
        // Half a line may have gone out: nothing more can be framed on this connection.
        self.dead = r.is_err();
        r
    }

    pub fn done(&mut self, re: &str, result: Outcome) {
        let code = result.as_ref().map_or_else(|s| s.code, |_| "ok");
        self.last_done = Some((re.to_string(), code.to_string()));
        let msg = match result {
            Ok((message, data)) => FromEngine::Done {
                re: re.into(),
                ok: true,
                code: "ok".into(),
                message,
                data,
            },
            Err(s) => FromEngine::Done {
                re: re.into(),
                ok: false,
                code: s.code.into(),
                message: s.message,
                data: s.data,
            },
        };
        if let Err(e) = self.send(&msg) {
            eprintln!("request {re}: could not send the result: {e}");
        }
    }

    /// Sends `prompt` for request `re` and waits for its answer. Anything else that arrives
    /// meanwhile is refused with `busy` (one request at a time per connection).
    pub fn ask(&mut self, re: &str, prompt: Prompt) -> std::result::Result<Answer, Stop> {
        self.ask_within(re, prompt, PROMPT_TIMEOUT)
    }

    fn ask_within(
        &mut self,
        re: &str,
        prompt: Prompt,
        timeout: Duration,
    ) -> std::result::Result<Answer, Stop> {
        // How long the user took, and how it ended; never what was answered.
        let kind = prompt_kind(&prompt);
        let mut span = telemetry::Span::start("engine.prompt");
        span.set("prompt.kind", kind);
        let started = Instant::now();
        let answer = self.ask_inner(re, prompt, timeout);
        let outcome = match &answer {
            Ok(_) => "answered",
            Err(s) => s.code,
        };
        span.set("prompt.outcome", outcome);
        telemetry::count(
            "ef_engine_prompts_total",
            &[("kind", kind), ("outcome", outcome)],
        );
        telemetry::observe(
            "ef_engine_prompt_wait_seconds",
            &[("kind", kind)],
            started.elapsed().as_secs_f64(),
        );
        answer
    }

    fn ask_inner(
        &mut self,
        re: &str,
        prompt: Prompt,
        timeout: Duration,
    ) -> std::result::Result<Answer, Stop> {
        self.prompts += 1;
        let id = format!("p{}", self.prompts);
        self.send(&FromEngine::Prompt {
            id: id.clone(),
            re: re.into(),
            prompt,
            origin: self.origin.clone(),
        })
        .map_err(|e| stop("disconnected", e))?;
        let deadline = Instant::now() + timeout;
        self.r.get_mut().deadline = Some(deadline);
        let answer = loop {
            // Lines already buffered are not read past the deadline either.
            if Instant::now() >= deadline {
                break Err(stop(
                    "expired",
                    format!("no answer within {}s", timeout.as_secs()),
                ));
            }
            match self.read() {
                Ok(Read::Msg(ToEngine::Answer { re: r, answer, .. })) if r == id => {
                    self.decided_at = Some(crate::store::now());
                    break Ok(answer);
                }
                Ok(Read::Msg(other)) => {
                    let other_id = id_of(&other).to_string();
                    self.done(
                        &other_id,
                        Err(stop("busy", "waiting for an answer to a prompt")),
                    );
                }
                Ok(Read::Bad(why)) => self.done("", Err(stop("bad_message", why))),
                Ok(Read::Eof) => break Err(stop("disconnected", "the client went away")),
                Err(e) => break Err(stop("expired", format!("no answer: {e}"))),
            }
            // A client that stopped reading ends its request, and the lock with it.
            if self.dead {
                break Err(stop("disconnected", "the client stopped reading"));
            }
        };
        let t = self.r.get_mut();
        t.deadline = None;
        t.s.set_read_timeout(None).ok();
        answer
    }
}

/// The prompt's kind, for telemetry: its wire tag, never its contents.
fn prompt_kind(p: &Prompt) -> &'static str {
    match p {
        Prompt::Approve { .. } => "approve",
        Prompt::Password { .. } => "password",
        Prompt::KeystorePassword { .. } => "keystore_password",
        Prompt::KeystoreFile { .. } => "keystore_file",
        Prompt::NewPassword => "new_password",
        Prompt::Confirm { .. } => "confirm",
        Prompt::Stuck { .. } => "stuck",
        Prompt::Mode { .. } => "mode",
    }
}

pub fn id_of(m: &ToEngine) -> &str {
    match m {
        ToEngine::Hello { id, .. }
        | ToEngine::Submit { id, .. }
        | ToEngine::Sequence { id, .. }
        | ToEngine::Query { id, .. }
        | ToEngine::Answer { id, .. }
        | ToEngine::Strike { id, .. }
        | ToEngine::Authorize { id, .. } => id,
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

/// The uid of the process on the other end of the socket: SO_PEERCRED on Linux, getpeereid on
/// macOS (D195). Both are the kernel's word, taken when the client connected.
#[cfg(target_os = "linux")]
fn peer_uid(s: &UnixStream) -> Option<libc::uid_t> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: getsockopt writes at most `len` bytes into `cred`, a plain C struct.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(cred.uid)
}

#[cfg(target_os = "macos")]
fn peer_uid(s: &UnixStream) -> Option<libc::uid_t> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: getpeereid writes two integers.
    let rc = unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) };
    (rc == 0).then_some(uid)
}

/// The login name of the user on the other end of the socket.
fn peer_user(s: &UnixStream) -> Option<String> {
    let cred_uid = peer_uid(s)?;
    let mut buf = vec![0 as libc::c_char; 1024];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: getpwuid_r fills `pw` with pointers into `buf`, which outlives their use.
    let rc = unsafe { libc::getpwuid_r(cred_uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() {
        return Some(format!("uid {cred_uid}"));
    }
    // SAFETY: pw_name points to a NUL-terminated string inside `buf`.
    let name = unsafe { std::ffi::CStr::from_ptr(pw.pw_name) };
    Some(name.to_string_lossy().into_owned())
}

/// One line from a socket: data, a line that was too long (its bytes were discarded up to the
/// newline), or a clean end of input.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Data(Vec<u8>),
    TooLong,
    Eof,
}

/// Reads one `\n`-terminated line without ever buffering more than `max` bytes. A long line
/// is dropped byte by byte, so the connection stays at the next line boundary (the bridge
/// does the same; PROTOCOL.md 1.2).
pub fn read_line_limited<R: BufRead>(r: &mut R, max: usize) -> std::io::Result<Line> {
    let mut out = Vec::new();
    let mut too_long = false;
    loop {
        let (consumed, done) = {
            let buf = match r.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if buf.is_empty() {
                return Ok(if out.is_empty() && !too_long {
                    Line::Eof
                } else if too_long {
                    Line::TooLong
                } else {
                    // A final line without a newline is still a line.
                    Line::Data(out)
                });
            }
            match buf.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    if !too_long {
                        if out.len() + i > max {
                            too_long = true;
                        } else {
                            out.extend_from_slice(&buf[..i]);
                        }
                    }
                    (i + 1, true)
                }
                None => {
                    if !too_long {
                        if out.len() + buf.len() > max {
                            too_long = true;
                        } else {
                            out.extend_from_slice(buf);
                        }
                    }
                    (buf.len(), false)
                }
            }
        };
        r.consume(consumed);
        if done {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Data(out)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn an_over_long_line_is_dropped_without_losing_the_next_one() {
        let mut data = vec![b'{'; 10];
        data.extend(std::iter::repeat_n(b'x', 500));
        data.push(b'\n');
        data.extend_from_slice(b"{\"type\":\"hello\"}\n");
        let mut r = Cursor::new(data);
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Line::TooLong);
        assert_eq!(
            read_line_limited(&mut r, 100).unwrap(),
            Line::Data(br#"{"type":"hello"}"#.to_vec())
        );
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Line::Eof);
    }

    #[test]
    fn a_prompt_refuses_other_requests_until_answered() {
        let (engine, client) = UnixStream::pair().unwrap();
        let mut conn = Conn::new(engine).unwrap();
        assert!(conn.peer.is_some());
        let mut w = client.try_clone().unwrap();
        let mut r = BufReader::new(client);
        w.write_all(b"not json\n").unwrap();
        w.write_all(&engine_proto::line(&ToEngine::Query {
            id: "c2".into(),
            query: engine_proto::Query::Caps,
        }))
        .unwrap();
        w.write_all(&engine_proto::line(&ToEngine::Answer {
            id: "c3".into(),
            re: "p1".into(),
            answer: Answer::No,
        }))
        .unwrap();
        assert_eq!(conn.ask("c1", Prompt::NewPassword).unwrap(), Answer::No);
        let mut lines = Vec::new();
        for _ in 0..3 {
            let mut l = String::new();
            r.read_line(&mut l).unwrap();
            lines.push(serde_json::from_str::<FromEngine>(&l).unwrap());
        }
        assert!(matches!(&lines[0], FromEngine::Prompt { id, re, .. } if id == "p1" && re == "c1"));
        assert!(matches!(&lines[1], FromEngine::Done { code, .. } if code == "bad_message"));
        assert!(
            matches!(&lines[2], FromEngine::Done { re, code, .. } if re == "c2" && code == "busy")
        );
    }

    // regression: D107 BUG-02
    #[test]
    fn lines_sent_during_a_prompt_dont_extend_its_deadline() {
        let (engine, client) = UnixStream::pair().unwrap();
        let mut w = client.try_clone().unwrap();
        std::thread::spawn(move || std::io::copy(&mut &client, &mut std::io::sink()));
        let started = Instant::now();
        let asker = std::thread::spawn(move || {
            let mut conn = Conn::new(engine).unwrap();
            let r = conn.ask_within("c1", Prompt::NewPassword, Duration::from_secs(2));
            (r.map_err(|s| s.code), started.elapsed())
        });
        // A keep-alive line, then half a line trickled a byte at a time, past the deadline.
        std::thread::sleep(Duration::from_millis(1200));
        w.write_all(b"keep-alive\n").unwrap();
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(400));
            if w.write_all(b"x").is_err() {
                break;
            }
        }
        w.write_all(&engine_proto::line(&ToEngine::Answer {
            id: "a1".into(),
            re: "p1".into(),
            answer: Answer::No,
        }))
        .ok();
        let (result, waited) = asker.join().unwrap();
        assert_eq!(result, Err("expired"));
        assert!(waited < Duration::from_millis(2600), "waited {waited:?}");
    }
}
