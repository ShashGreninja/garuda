//! BUG-02: a prompt never expires while the client keeps sending lines.
//!
//! `Conn::ask` (daemon/conn.rs) implements "a prompt waits at most 10 minutes" with
//! `set_read_timeout(600 s)`. That is an idle timeout per `read`, and every line the client
//! sends (even one refused as `bad_message` or answered `busy`) starts a new 600 s wait. A
//! `pe-clients` process that opens a payment card and sends one junk line every few minutes
//! keeps the request, and `Ctx::busy` (the lock every submit/admin needs), forever. The
//! documented bound (ENGINE-SOCKET.md section 3, INADEQUACIES #54: "hold the lock at a prompt
//! for 10 minutes") does not hold.
//!
//! Asserts the secure behaviour (FAILS while the bug is present). Slow: about 12 minutes, so
//! it is `#[ignore]`d; run with `cargo test --test bug_02_prompt_never_expires -- --ignored`.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use engine_proto::{Answer, Prompt, ToEngine};
use policy_engine::daemon::conn::Conn;

#[test]
#[ignore = "takes ~12 minutes: the documented prompt deadline is 600 s"]
fn bug_02_a_prompt_outlives_its_10_minute_deadline() {
    let (engine, client) = UnixStream::pair().unwrap();
    let started = Instant::now();
    let asker = std::thread::spawn(move || {
        let mut conn = Conn::new(engine).unwrap();
        let r = conn.ask("c1", Prompt::NewPassword);
        (r.map_err(|s| s.code), started.elapsed())
    });

    let mut w = client.try_clone().unwrap();
    // Drain whatever the engine writes (the prompt, `bad_message` replies).
    std::thread::spawn(move || std::io::copy(&mut &client, &mut std::io::sink()));

    // A keep-alive line every 5 minutes; the answer only after 11 minutes.
    for _ in 0..2 {
        std::thread::sleep(Duration::from_secs(300));
        w.write_all(b"keep-alive\n").unwrap();
    }
    std::thread::sleep(Duration::from_secs(60));
    // Once fixed, the engine has expired the prompt and closed the connection, so this late
    // answer may hit a closed socket: that is the secure outcome, not a test failure.
    w.write_all(&engine_proto::line(&ToEngine::Answer {
        id: "a1".into(),
        re: "p1".into(),
        answer: Answer::No,
    }))
    .ok();

    let (result, waited) = asker.join().unwrap();
    eprintln!("ask returned {result:?} after {waited:?}");
    assert!(
        waited <= Duration::from_secs(605) && result == Err("expired"),
        "BUG-02: the prompt was still open after {waited:?} and took the late answer ({result:?})"
    );
}
