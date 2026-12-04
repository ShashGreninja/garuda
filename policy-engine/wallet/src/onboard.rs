//! Guided onboarding: a fixed list of questions written here, never by a model. The user
//! answers in their own words; each answer is an ordinary message (the mock first, then the
//! pipeline) whose `turn` carries the question as `hint` (PIPELINE-STDIO section 3), so the
//! P-LLM sees it as context, never as the user's words. What it plans goes through the
//! engine's own cards and prompts. Every step can be skipped; it ends with example prompts
//! built from the user's own names.

use engine_proto::{Query, ToEngine};
use serde_json::Value;

use crate::{App, Kind, Who, local_keystores};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Password,
    Wallets,
    Payees,
    Caps,
    Network,
    /// zkAPI's network and first funding, when zkAPI is installed (setup-engine-user.sh).
    Zkapi,
    /// Waiting for `query context`, to write the examples.
    Finish,
}

impl Step {
    fn next(self) -> Step {
        match self {
            Step::Password => Step::Wallets,
            Step::Wallets => Step::Payees,
            Step::Payees => Step::Caps,
            Step::Caps => Step::Network,
            Step::Network => Step::Zkapi,
            Step::Zkapi | Step::Finish => Step::Finish,
        }
    }

    /// The question, sent as the `turn`'s hint. None: the step sends nothing to a model.
    pub fn question(self) -> Option<&'static str> {
        match self {
            Step::Password | Step::Zkapi | Step::Finish => None,
            Step::Wallets => Some(
                "Which Foundry keystore wallets should I add? Give each a name, e.g. `savings`.",
            ),
            Step::Payees => Some(
                "Who do you pay? Names with an address or an ENS name, e.g. `alice 0x…` or `bob is bob.eth`.",
            ),
            Step::Caps => Some(
                "Any limits per payee or wallet? e.g. `alice at most 0.1 per payment and 0.5 a week`.",
            ),
            Step::Network => Some(
                "Which testnet, and do you want your own RPC node? e.g. `use sepolia`, or `rpc add sepolia mynode https://…`.",
            ),
        }
    }
}

#[derive(Default)]
pub struct Onboarding {
    /// The step shown; None when onboarding isn't running.
    pub step: Option<Step>,
    /// An answer went out: once the wallet is idle again, the options are offered.
    waiting: bool,
    /// The automatic start happened (or was ruled out) once.
    offered: bool,
}

const OPTIONS: &str =
    "Answer in your own words, or: `more` (ask again) · `next` · `skip` · `onboard stop` (Esc)";

/// The client, its companion and the proof setup are installed. Never in tests, so they
/// don't depend on the machine running them.
fn zkapi_installed() -> bool {
    #[cfg(test)]
    return tests::ZK_INSTALLED.with(|z| z.get());
    #[allow(unreachable_code)]
    let s = crate::server_manager::component_status();
    s.client.is_some() && s.walletd.is_some() && s.proof_setup
}

/// The engine's `ready` says this is a fresh install: no wallet or no policy password.
pub fn fresh(ready: &Value) -> bool {
    ready["password_set"] == false || ready["payers"].as_array().is_none_or(Vec::is_empty)
}

/// Example prompts filled with the user's own names, from `query context` (or, when reads
/// are off, `ready.payers`). Templates only: no model writes them.
pub fn examples(context: &Value, ready: &Value) -> Vec<String> {
    let names = |v: &Value, key: Option<&str>| -> Vec<String> {
        (v.as_array().into_iter().flatten())
            .filter_map(|x| key.map_or(x, |k| &x[k]).as_str().map(String::from))
            .collect()
    };
    let mut wallets = names(&context["wallets"], None);
    if wallets.is_empty() {
        wallets = names(&ready["payers"], None);
    }
    let payees = names(&context["payees"], Some("name"));
    let w = wallets.first().map_or("savings", String::as_str);
    let p = payees.first().map_or("alice", String::as_str);
    let q = payees.get(1).map_or(p, String::as_str);
    vec![
        format!("pay {p} 0.01 for coffee"),
        format!("recurring every month pay {q} 0.05 6 times"),
        format!("request 0.02 from {p} into {w}"),
        format!("how much did I send {p} this month?"),
        format!("if {w} has more than 0.5 ETH pay {q} 0.1, otherwise pay {q} 0.01"),
        format!("show my last 5 payments to {p}"),
    ]
}

impl App {
    /// The automatic start: once, on a fresh install, while the pipeline runs. The first
    /// `ready` calls this, and so does saving models that can run (Preferences, D136).
    pub(crate) fn maybe_start_onboarding(&mut self) {
        // Not before the models can run: saving them calls this again.
        if self.onboard.offered || self.onboard.step.is_some() || self.models.ready().is_err() {
            return;
        }
        let Some(ready) = &self.last_ready else {
            return;
        };
        self.onboard.offered = true;
        if self.pipe.is_some() && fresh(ready) {
            self.onboard_start();
        }
    }

    pub(crate) fn onboard_start(&mut self) {
        self.onboard.offered = true;
        self.say(
            Who::Wallet,
            "Let's set up the wallet. You can skip any question. Use /onboard stop or Esc to leave.",
        );
        self.onboard_enter(Step::Password);
    }

    pub(crate) fn onboard_stop(&mut self) {
        self.onboard.step = None;
        self.onboard.waiting = false;
        self.say(
            Who::Wallet,
            "Onboarding stopped. Use /onboard to start it again.",
        );
    }

    /// The hint for a `turn` sent now: the current step's question, if onboarding runs.
    pub(crate) fn onboard_hint(&self) -> Option<&'static str> {
        self.onboard.step.and_then(Step::question)
    }

    fn onboard_enter(&mut self, step: Step) {
        self.onboard.step = Some(step);
        self.onboard.waiting = false;
        let ready = self.last_ready.clone().unwrap_or_default();
        let text = match step {
            Step::Password if ready["password_set"] == true => {
                self.say(Who::Wallet, "1. Policy password: already set.");
                return self.onboard_enter(step.next());
            }
            Step::Password => "1. Policy password. It guards caps and settings, and the wallet \
                 never sets the first one (only the engine's own user can). In another terminal:\n\
                 \x20  installed engine:  sudo -u policy-engine env HOME=/var/lib/policy-engine \
                 policy-engine password set\n\
                 \x20  scripts/demo.sh or a dev daemon:  policy-engine --store <its store.json> \
                 password set\n\
                 Never type it here. Then `done` (I check again) or `skip`."
                .to_string(),
            Step::Wallets => {
                let found = local_keystores();
                let files = if found.is_empty() {
                    "No keystores in ~/.foundry/keystores yet. Make one in another terminal \
                     with `cast wallet new ~/.foundry/keystores` or `cast wallet import <name> \
                     --interactive`, then answer, or `skip`."
                        .to_string()
                } else {
                    let names: Vec<String> = (found.iter())
                        .filter_map(|p| p.file_name()?.to_str().map(String::from))
                        .collect();
                    format!(
                        "In ~/.foundry/keystores: {}. The engine asks you to pick the file.",
                        names.join(", ")
                    )
                };
                format!(
                    "2. {}\n{files}\nOr type it: add wallet <name> <keystore file>",
                    step.question().unwrap_or_default()
                )
            }
            Step::Payees | Step::Caps => format!(
                "{}. {}",
                if step == Step::Payees { 3 } else { 4 },
                step.question().unwrap_or_default()
            ),
            Step::Network => {
                let net = self.ready.as_ref().map_or(String::from("(unknown)"), |r| {
                    format!("{} through {}", r.network, r.rpc)
                });
                format!(
                    "5. You are on {net}. {}\nYour own node, or the team's, is added as an \
                     RPC provider. Type a URL only in `rpc add <network> <name> <url>`: it \
                     stays in the wallet (it may hold an API key).",
                    step.question().unwrap_or_default()
                )
            }
            Step::Zkapi if !zkapi_installed() || self.zkapi_mode.enabled() => {
                return self.onboard_enter(step.next());
            }
            Step::Zkapi => "6. zkAPI (optional): pay for the AI with ETH you deposit, instead \
                 of provider API keys, and without your requests being linked to you. `set up` \
                 opens zkAPI's setup in a new terminal: choose mainnet (real ETH) or Sepolia (test \
                 ETH, needs its access password), then fund it with the address or QR it shows. \
                 zkAPI turns on once the deposit is active. Or `skip`: F7 does it any time."
                .to_string(),
            Step::Finish => {
                self.send(Kind::Examples, |id| ToEngine::Query {
                    id,
                    query: Query::Context,
                });
                return;
            }
        };
        self.say(Who::Wallet, text);
        if step != Step::Password {
            self.say(Who::Note, OPTIONS);
        }
    }

    /// The `query context` answer: the examples, and onboarding ends.
    pub(crate) fn onboard_examples(&mut self, ok: bool, data: &Value) {
        let ready = self.last_ready.clone().unwrap_or_default();
        let context = if ok { data.clone() } else { Value::Null };
        let lines: Vec<String> = (examples(&context, &ready).into_iter())
            .map(|e| format!("  {e}"))
            .collect();
        let mut text = format!("All set. Try, with your own names:\n{}", lines.join("\n"));
        if !ok {
            text += "\nThe wallet could not load your names from the engine.";
        }
        self.say(Who::Wallet, text);
        self.onboard.step = None;
        self.onboard.waiting = false;
    }

    /// A message the user sent: true when onboarding took it (its own words, or anything
    /// typed at the password step, which never reaches a model).
    pub(crate) fn onboard_input(&mut self, text: &str) -> bool {
        let lower = text.trim().to_lowercase();
        if lower == "onboard" || lower == "/onboard" {
            self.onboard_start();
            return true;
        }
        if lower == "/onboard stop" {
            self.onboard_stop();
            return true;
        }
        let Some(step) = self.onboard.step else {
            return false;
        };
        if let Some(name) = lower
            .split_whitespace()
            .next()
            .filter(|n| n.starts_with('/'))
            && (step != Step::Password
                || name == "/"
                || crate::pipeline::complete(name)
                    .iter()
                    .any(|(command, _)| *command == name))
        {
            return false;
        }
        match lower.as_str() {
            "onboard stop" | "stop" => self.onboard_stop(),
            _ if step == Step::Finish => self.say(Who::Note, "One moment: reading your names."),
            "skip" | "next" => self.onboard_enter(step.next()),
            "done" if step == Step::Password => {
                self.onboard.waiting = true;
                self.hello();
            }
            "set up" | "setup" | "yes" if step == Step::Zkapi => {
                self.request_privacy(crate::prefs::Privacy::Maximum);
                self.say(Who::Note, "Open F7 to finish Maximum privacy setup.");
                self.onboard_enter(step.next());
            }
            _ if step == Step::Zkapi => self.say(Who::Note, "Type `set up` or `skip`."),
            "done" => self.onboard_enter(step.next()),
            "more" | "add more" | "another" | "add another" => self.onboard_enter(step),
            _ if step == Step::Password && !crate::pipeline::is_command(text) => {
                // It may be the password itself: not left on screen either.
                if let Some((Who::You, shown)) = self.log.last_mut() {
                    *shown = "(hidden)".into();
                }
                self.say(
                    Who::Error,
                    "Type `done` once the policy password is set, or `skip`. Never type it here.",
                )
            }
            // A fixed command runs as usual; it is no answer to wait for.
            _ if step == Step::Password => return false,
            _ if step == Step::Network
                && crate::has_url(text)
                && !crate::pipeline::is_command(text) =>
            {
                self.say(
                    Who::Error,
                    "Use /rpc add <network> <name> <url> to keep the URL in the wallet.",
                )
            }
            _ => {
                // An answer: it runs as usual, with the question as its hint.
                self.onboard.waiting = true;
                return false;
            }
        }
        true
    }

    /// After every event: once an answer has fully run (cards, prompts, the engine's
    /// answers), the options are offered again. The password step re-checks `ready`.
    pub(crate) fn onboard_tick(&mut self) {
        let busy = self.thinking
            || self.modal.is_some()
            || self.ask.is_some()
            || !self.queue.is_empty()
            || self
                .pending
                .values()
                .any(|k| !matches!(k, Kind::Context(_)));
        let Some(step) = self.onboard.step else {
            return;
        };
        if !self.onboard.waiting || busy {
            return;
        }
        self.onboard.waiting = false;
        if step == Step::Password {
            let set = self
                .last_ready
                .as_ref()
                .is_some_and(|r| r["password_set"] == true);
            if set {
                self.onboard_enter(Step::Password);
            } else {
                self.say(
                    Who::Error,
                    "The engine still has no policy password. `done` or `skip`.",
                );
            }
        } else {
            self.say(Who::Note, OPTIONS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Whether zkAPI counts as installed, per test thread.
        pub(super) static ZK_INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    use crate::tests::{done_ok, logged, pump, sent, type_in, with_fake};
    use engine_proto::FromEngine;
    use ratatui::crossterm::event::{KeyCode, KeyEvent};
    use serde_json::json;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    fn ready(re: &str, password_set: bool, payers: &[&str]) -> FromEngine {
        serde_json::from_value(json!({"type": "ready", "re": re, "version": 1,
            "network": "anvil", "chain_id": 31337, "payers": payers,
            "password_set": password_set, "pipeline_reads": false, "tor": false, "rpc": "local"}))
        .unwrap()
    }

    /// A wallet with no pipeline, and the engine's end of its socket.
    fn bare() -> (App, BufReader<UnixStream>) {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = mpsc::channel();
        (App::new(w, tx, None), BufReader::new(engine))
    }

    #[test]
    fn zkapi_is_step_six_when_installed_and_set_up_turns_it_on() {
        let dir = std::env::temp_dir().join(format!("onboard-zk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut app, _engine) = bare();
        app.models.dir = Some(dir.clone());
        app.zkapi_start(); // as at launch: the saved mode (off)
        ZK_INSTALLED.with(|z| z.set(true));
        let mut installed = ready("x", true, &["savings"]);
        if let FromEngine::Ready { tor, .. } = &mut installed {
            *tor = true;
        }
        app.engine(installed);
        type_in(&mut app, "onboard");
        for _ in 0..4 {
            type_in(&mut app, "skip");
        }
        assert_eq!(app.onboard.step, Some(Step::Zkapi));
        assert!(logged(&app, Who::Wallet, "6. zkAPI (optional)"));
        assert!(logged(&app, Who::Wallet, "mainnet (real ETH)"));
        // Words go to no model here.
        type_in(&mut app, "what is this");
        assert_eq!(app.onboard.step, Some(Step::Zkapi));
        assert!(logged(&app, Who::Note, "Type `set up` or `skip`."));
        type_in(&mut app, "set up");
        assert!(app.zkapi_mode.enabled(), "saved as on");
        assert!(
            app.zk_starting,
            "the protected route is checked in the background"
        );
        assert!(logged(
            &app,
            Who::Note,
            "Open F7 to finish Maximum privacy setup."
        ));
        assert_eq!(app.onboard.step, Some(Step::Finish));
        // Already on, or not installed: no step 6.
        type_in(&mut app, "onboard");
        for _ in 0..4 {
            type_in(&mut app, "skip");
        }
        assert_eq!(app.onboard.step, Some(Step::Finish));
        ZK_INSTALLED.with(|z| z.set(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn steps_skip_next_more_and_stop() {
        let (mut app, mut engine) = bare();
        app.engine(ready("x", true, &["savings"]));
        type_in(&mut app, "onboard");
        // The password is set: straight to wallets.
        assert_eq!(app.onboard.step, Some(Step::Wallets));
        assert!(logged(&app, Who::Wallet, "already set"));
        type_in(&mut app, "skip");
        assert_eq!(app.onboard.step, Some(Step::Payees));
        let asked = app.log.len();
        type_in(&mut app, "more");
        assert_eq!(app.onboard.step, Some(Step::Payees));
        assert!(app.log.len() > asked, "asked again");
        type_in(&mut app, "next");
        type_in(&mut app, "done");
        assert_eq!(app.onboard.step, Some(Step::Network));
        assert!(logged(&app, Who::Wallet, "You are on anvil through local"));
        // A URL outside `rpc add` stays here.
        type_in(&mut app, "add my node at https://key@example.org");
        assert!(logged(&app, Who::Error, "/rpc add <network> <name> <url>"));
        assert_eq!(app.onboard.step, Some(Step::Network));
        type_in(&mut app, "/help settings");
        assert!(logged(&app, Who::Table, "Help: settings"));
        assert_eq!(app.onboard.step, Some(Step::Network));
        type_in(&mut app, "skip");
        assert_eq!(app.onboard.step, Some(Step::Finish));
        let ToEngine::Query {
            id,
            query: Query::Context,
        } = sent(&mut engine)
        else {
            panic!("expected the context query")
        };
        app.engine(done_ok(
            id,
            json!({"wallets": ["travel"], "payees": [{"name": "rahul", "tag": null}]}),
        ));
        assert_eq!(app.onboard.step, None);
        assert!(logged(
            &app,
            Who::Wallet,
            "request 0.02 from rahul into travel"
        ));

        // Esc leaves onboarding without quitting; `onboard stop` too.
        type_in(&mut app, "onboard");
        assert!(app.key(KeyEvent::from(KeyCode::Esc)).unwrap());
        assert_eq!(app.onboard.step, None);
        type_in(&mut app, "onboard");
        type_in(&mut app, "/onboard stop");
        assert_eq!(app.onboard.step, None);
        assert!(
            app.key(KeyEvent::from(KeyCode::Esc)).unwrap(),
            "Esc never quits: Ctrl+C or /quit do"
        );
    }

    #[test]
    fn the_password_step_sends_nothing_to_the_pipeline() {
        let (mut app, rx, mut engine) = with_fake();
        app.models.models.planner =
            crate::models::Role::of(crate::models::provider("ollama").unwrap());
        pump(&mut app, &rx, |a| a.caps().is_some());
        app.engine(ready("x", false, &[]));
        // Fresh install with the pipeline running: onboarding starts by itself.
        assert_eq!(app.onboard.step, Some(Step::Password));
        assert!(logged(&app, Who::Wallet, "password set"));
        type_in(&mut app, "hunter22");
        assert!(!app.thinking, "nothing went to the pipeline");
        assert!(logged(&app, Who::Error, "Never type it here"));
        assert!(app.pending.is_empty(), "nor to the engine");
        // `done` re-checks with a fresh hello.
        type_in(&mut app, "done");
        let ToEngine::Hello { id, .. } = sent(&mut engine) else {
            panic!("expected a hello")
        };
        app.handle(crate::Ev::Engine(Box::new(ready(&id, false, &[]))));
        assert!(logged(&app, Who::Error, "still has no policy password"));
        assert_eq!(app.onboard.step, Some(Step::Password));
        type_in(&mut app, "done");
        let ToEngine::Hello { id, .. } = sent(&mut engine) else {
            panic!("expected a hello")
        };
        app.handle(crate::Ev::Engine(Box::new(ready(&id, true, &[]))));
        assert_eq!(app.onboard.step, Some(Step::Wallets));
        assert!(!logged(&app, Who::You, "hunter22"), "not left on screen");
    }

    #[test]
    fn the_automatic_start_needs_a_fresh_install_and_the_pipeline() {
        let (mut app, _engine) = bare();
        app.engine(ready("x", false, &[]));
        assert_eq!(app.onboard.step, None, "no pipeline: no automatic start");
        let (mut app, rx, _engine) = with_fake();
        pump(&mut app, &rx, |a| a.caps().is_some());
        app.engine(ready("x", true, &["savings"]));
        assert_eq!(app.onboard.step, None, "not a fresh install");
        assert!(fresh(&json!({"password_set": true, "payers": []})));
        assert!(fresh(&json!({"password_set": false, "payers": ["a"]})));
        assert!(!fresh(&json!({"password_set": true, "payers": ["a"]})));
    }

    #[test]
    fn examples_use_the_users_names() {
        let ctx = json!({"wallets": ["savings", "travel"],
            "payees": [{"name": "vinay", "tag": "rent"}, {"name": "rahul", "tag": null}]});
        let e = examples(&ctx, &Value::Null).join("\n");
        for want in [
            "pay vinay 0.01 for coffee",
            "recurring every month pay rahul 0.05 6 times",
            "request 0.02 from vinay into savings",
            "how much did I send vinay",
            "if savings has more than 0.5 ETH pay rahul 0.1, otherwise pay rahul 0.01",
        ] {
            assert!(e.contains(want), "{want}");
        }
        // Reads off: the wallets from `ready`, a stand-in payee.
        let e = examples(&Value::Null, &json!({"payers": ["mine"]})).join("\n");
        assert!(e.contains("request 0.02 from alice into mine"));
    }

    /// An answer at the payees step: a `turn` with the question as its hint, the reply runs
    /// through `act()` to the engine, and once it is done the options come back. Outside
    /// onboarding no hint is sent.
    #[test]
    fn an_answer_goes_out_with_its_hint() {
        let (mut app, rx, mut engine) = with_fake();
        pump(&mut app, &rx, |a| a.caps().is_some());
        app.engine(ready("x", true, &["savings"]));
        type_in(&mut app, "onboard");
        type_in(&mut app, "next");
        assert_eq!(app.onboard.step, Some(Step::Payees));
        type_in(
            &mut app,
            "my friend alice lives at 0x70997970C51812dc3A010C7d01b50e0d17dc79C8",
        );
        assert!(app.thinking);
        pump(&mut app, &rx, |a| !a.thinking);
        assert!(logged(&app, Who::Note, "hint Who do you pay?"));
        let ToEngine::Submit { id, request, .. } = sent(&mut engine) else {
            panic!("expected the pipeline's submit")
        };
        assert_eq!(request["changes"][0]["change"], "payee_add");
        let options = app.log.iter().filter(|(_, t)| t == OPTIONS).count();
        app.handle(crate::Ev::Engine(Box::new(done_ok(id, Value::Null))));
        let ToEngine::Hello { id, .. } = sent(&mut engine) else {
            panic!("expected the refresh")
        };
        app.handle(crate::Ev::Engine(Box::new(ready(&id, true, &["savings"]))));
        assert_eq!(
            app.log.iter().filter(|(_, t)| t == OPTIONS).count(),
            options + 1,
            "the options, once the answer has run"
        );
        assert_eq!(app.onboard.step, Some(Step::Payees));

        type_in(&mut app, "onboard stop");
        type_in(&mut app, "tell me a joke");
        pump(&mut app, &rx, |a| !a.thinking);
        assert!(logged(&app, Who::Note, "hint none"));
    }
}
