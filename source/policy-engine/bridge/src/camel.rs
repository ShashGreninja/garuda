//! Adapts Chrome native messages to the wallet's CaMeL stdio protocol.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::mpsc;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};

use crate::camel_helper::{self, FromPipe, Helper, Launch, Session};
use crate::camel_models::{self, Models};
use crate::pipeline_protocol::allowed_query;
use crate::{
    Ev, Sh, Shared, Value, clip, cond_request, cond_value, json, log, send_engine, stamp, to_chrome,
};

struct Peer {
    proxy: Option<crate::zkapi_proxy::Server>,
    helper: Helper,
    session: Session,
    models: Models,
    /// The `config` the child has, to know whether a turn needs Garuda's Ollama.
    config: Value,
    wallet: Option<String>,
    attaching: HashMap<String, Value>,
    files: HashMap<String, Value>,
}

struct PendingTurn {
    hello_id: String,
    segments: Value,
    wallet: Option<String>,
    attachments: Vec<Value>,
}

enum Item {
    Submit(Value, Vec<String>),
    Check(Value, Vec<Item>, Vec<Item>),
}

pub(super) struct State {
    zk: bool,
    safety: String,
    fallback_model: String,
    fallback_pending: bool,
    launch: Launch,
    ready: Option<Value>,
    pending_turn: Option<PendingTurn>,
    peer: Option<Peer>,
    /// Garuda's Ollama, started while the host runs (policy-engine D194).
    ollama: camel_helper::Ollama,
    pub(super) reset: bool,
    uid: String,
    cancellable: bool,
    turn_id: String,
    query: Option<(String, String)>,
    confirm: Option<(String, String)>,
    choice_count: Option<usize>,
    condition: Option<(String, Value, Vec<Item>, Vec<Item>)>,
    plan: VecDeque<Item>,
    results: Vec<Value>,
    intents: Vec<String>,
    /// Telemetry for the open turn (reference/OBSERVABILITY.md): from the `turn` sent to the
    /// pipeline to `finish`. Its `traceparent` goes on the turn and on its engine requests.
    otel: Option<HostTurn>,
}

struct HostTurn {
    span: telemetry::Span,
    started: std::time::Instant,
    /// The first code that wasn't `ok`.
    code: Option<String>,
}

impl State {
    /// The open turn's `traceparent`, for the engine requests it leads to.
    pub(super) fn traceparent(&self) -> Option<String> {
        self.otel.as_ref().and_then(|t| t.span.traceparent())
    }

    fn otel_code(&mut self, code: &str) {
        if let Some(t) = &mut self.otel
            && code != "ok"
            && t.code.is_none()
        {
            t.code = Some(code.to_string());
        }
    }

    fn otel_end(&mut self) {
        if let Some(mut t) = self.otel.take() {
            let code = t.code.take().unwrap_or_else(|| "ok".into());
            t.span.code(&code);
            telemetry::count(
                "ef_wallet_turns_total",
                &[("source", "extension"), ("outcome", &code)],
            );
            telemetry::observe(
                "ef_wallet_turn_seconds",
                &[("source", "extension")],
                t.started.elapsed().as_secs_f64(),
            );
        }
    }

    pub(super) fn new(launch: Launch) -> Self {
        Self {
            zk: false,
            safety: "medium".into(),
            fallback_model: String::new(),
            fallback_pending: false,
            launch,
            ready: None,
            pending_turn: None,
            peer: None,
            ollama: camel_helper::Ollama::new(
                camel_models::GARUDA_OLLAMA_BIN,
                camel_models::GARUDA_OLLAMA_MODELS,
                camel_models::local_host(),
            ),
            reset: false,
            uid: String::new(),
            cancellable: false,
            turn_id: String::new(),
            query: None,
            confirm: None,
            choice_count: None,
            condition: None,
            plan: VecDeque::new(),
            otel: None,
            results: Vec::new(),
            intents: Vec::new(),
        }
    }
}

fn next_id(s: &mut Shared, prefix: &str) -> String {
    s.n += 1;
    format!("{prefix}{}", s.n)
}

fn send(s: &mut Shared, message: Value) -> Result<()> {
    s.camel
        .peer
        .as_mut()
        .context("pipeline disconnected")?
        .helper
        .send(message)?;
    Ok(())
}

fn assistant(s: &Shared, text: &str, error: bool) {
    if !text.is_empty() {
        to_chrome(
            &json!({"type":"assistant","re":s.camel.uid,"text":clip(text, 8000),"error":error}),
        );
    }
}

fn finish(s: &mut Shared) {
    finish_turn(s, false);
}

fn finish_turn(s: &mut Shared, cancelled: bool) {
    s.turn = false;
    s.camel.cancellable = false;
    s.camel.pending_turn = None;
    s.camel.turn_id.clear();
    s.camel.plan.clear();
    s.camel.condition = None;
    s.camel.intents.clear();
    s.camel.query = None;
    let results = std::mem::take(&mut s.camel.results);
    for r in &results {
        s.camel.otel_code(r["code"].as_str().unwrap_or("ok"));
    }
    s.camel.otel_end();
    if !results.is_empty()
        && s.camel.peer.is_some()
        && let Err(e) = send(s, json!({"type":"note","results":results}))
    {
        log(&format!("CaMeL result feedback: {e:#}"));
        s.camel.peer = None;
    }
    let mut idle = json!({"type":"idle","re":s.camel.uid});
    if cancelled {
        idle["cancelled"] = json!(true);
    }
    to_chrome(&idle);
}

pub(super) fn cancel_turn(s: &mut Shared, re: &str) -> bool {
    if !s.turn
        || !s.camel.cancellable
        || s.camel.uid != re
        || s.busy.is_some()
        || s.camel.confirm.is_some()
    {
        return false;
    }
    s.camel.peer = None;
    s.camel.otel_code("E_CANCELLED");
    finish_turn(s, true);
    true
}

fn fail(s: &mut Shared, message: &str) {
    s.camel.fallback_pending = false;
    s.camel.choice_count = None;
    if let Some((id, _)) = s.camel.confirm.take() {
        to_chrome(
            &json!({"type":"done","re":id,"ok":false,"code":"cancelled","message":"Pipeline confirmation closed."}),
        );
    }
    s.camel.peer = None;
    if s.turn {
        assistant(s, message, true);
        finish(s);
    }
}

pub(super) fn shutdown(s: &mut Shared) {
    s.camel.peer = None;
}

fn model_dir() -> Option<std::path::PathBuf> {
    camel_models::config_dir().and_then(|wallet| Some(wallet.parent()?.join("wallet-extension")))
}

fn stored_models(dir: &std::path::Path) -> Result<Models> {
    if let Some(models) = Models::load(dir)? {
        return Ok(models);
    }
    let mut models = Models::default();
    match std::fs::read_to_string(dir.join("ollama_model")) {
        Ok(tag) => {
            if let Some(extractor) = models.extractor.as_mut() {
                extractor.model = tag.trim().to_owned();
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(models)
}

/// Fixed settings operations; model credentials are never included in the reply.
pub(super) fn model_settings(s: &mut Shared, m: &Value) -> Result<Value> {
    let dir = model_dir().context("model settings directory unavailable")?;
    let writes = matches!(m["type"].as_str(), Some("model_set"));
    if writes {
        ensure!(!s.turn && s.busy.is_none(), "finish the open request first");
    }
    let response = model_settings_in(&dir, m)?;
    if writes {
        s.camel.peer = None;
    }
    Ok(response)
}

fn model_settings_in(dir: &std::path::Path, m: &Value) -> Result<Value> {
    let mut models = stored_models(dir)?;
    if m["type"] == "model_set" {
        let role = m["role"].as_str().context("choose a role")?;
        ensure!(role == "planner" || role == "extractor", "unknown role");
        let provider = m["provider"].as_str().context("choose a provider")?;
        if role == "extractor" && provider == "same" {
            models.extractor = None;
        } else {
            let p = camel_models::provider(provider).context("unknown provider")?;
            let name = m["model"].as_str().unwrap_or("").trim();
            ensure!(
                !name.is_empty() && name.len() <= 200 && !name.chars().any(char::is_control),
                "invalid model name"
            );
            let url = if provider == "custom" {
                camel_models::url(m["url"].as_str().unwrap_or(""), "the URL", false)
                    .map_err(anyhow::Error::msg)?
            } else {
                String::new()
            };
            let key = m["key"].as_str().unwrap_or("").trim();
            if !key.is_empty() {
                ensure!(p.env.is_some(), "this provider does not use an API key");
                camel_models::save_key(dir, provider, key)?;
            }
            let next = camel_models::Role {
                provider: provider.into(),
                model: name.into(),
                url,
            };
            if role == "planner" {
                models.planner = next;
            } else {
                models.extractor = Some(next);
            }
            models
                .runnable(if role == "planner" { 0 } else { 1 }, Some(dir))
                .map_err(anyhow::Error::msg)?;
        }
        models.save(dir)?;
    }
    let show = |role: &camel_models::Role| {
        json!({
            "provider": role.provider, "model": role.model,
            "url": if role.provider == "custom" { camel_models::url(&role.url, "URL", false).unwrap_or_default() } else { String::new() },
            "has_key": camel_models::key(dir, &role.provider).is_some()
        })
    };
    Ok(json!({"planner": show(&models.planner), "extractor": models.extractor.as_ref().map(show)}))
}

fn configure_fallback(config: &mut Value, model: &str) {
    if !model.is_empty() {
        for role in ["pllm", "qllm"] {
            config[role]["fallback"] = json!({"backend":"local","model":model});
            config[role]["on_fail"] = json!("ask");
        }
    }
}

// A managed Ollama used only as fallback can warm up without holding the remote primary.
// The pipeline reports an unavailable local backend if it actually tries the fallback.
fn primary_is_local(config: &Value) -> bool {
    ["pllm", "qllm"]
        .iter()
        .any(|role| config[role]["primary"]["backend"] == "local")
}

fn prepare_ollama(config: &Value, start: impl FnOnce() -> Result<()>) -> Result<()> {
    let result = start();
    if primary_is_local(config) {
        result
    } else {
        Ok(())
    }
}

fn start_peer(sh: &Sh, s: &mut Shared, wallet: Option<String>) -> Result<()> {
    let ready = s.camel.ready.clone().context("waiting for engine hello")?;
    let dir = model_dir();
    let models = match dir.as_deref() {
        Some(dir) => stored_models(dir)?,
        None => Models::default(),
    };
    for role in 0..if s.camel.zk { 0 } else { 2 } {
        models
            .runnable(role, dir.as_deref())
            .map_err(anyhow::Error::msg)?;
    }
    let mut config = models.to_config(dir.as_deref(), &s.camel.safety, &json!(wallet));
    camel_models::configure_tor(&mut config, ready["tor"].as_bool().unwrap_or(true));
    configure_fallback(&mut config, &s.camel.fallback_model);
    config["local"]["timeout"] = json!(240);
    let epoch = s.n + 1;
    let hello_id = next_id(s, "w:");
    let session = Session::new()?;
    let proxy = if s.camel.zk {
        let server = crate::zk::proxy(&session.0)?;
        crate::zk::configure(&mut config, server.path());
        Some(server)
    } else {
        None
    };
    // Starting now, without waiting: it is usually up by the first turn.
    prepare_ollama(&config, || s.camel.ollama.ensure(&config, false))?;
    let launch = &s.camel.launch;
    let cmd = launch.command(&session.0, &camel_helper::ports(&config))?;
    let (tx, rx) = mpsc::channel();
    let mut helper = Helper::spawn(cmd, &session.0.join("pipeline.log"), epoch, tx)?;
    helper.send(json!({
        "type":"hello","id":hello_id,"version":1,"mode":launch.mode.name(),
        "config":config.clone(),"ready":ready
    }))?;
    s.camel.peer = Some(Peer {
        proxy,
        helper,
        session,
        models,
        config,
        wallet,
        attaching: HashMap::new(),
        files: HashMap::new(),
    });
    let sh = sh.clone();
    std::thread::spawn(move || {
        while let Ok(event) = rx.recv() {
            let (generation, message) = match event {
                Ev::Pipe(epoch, message) => (epoch, message),
                Ev::PipeExit(epoch) => (epoch, Err("pipeline exited".into())),
            };
            let mut s = sh.lock().unwrap();
            if s.camel.peer.as_ref().map(|peer| peer.helper.epoch) != Some(generation) {
                break;
            }
            let result = message
                .map_err(anyhow::Error::msg)
                .and_then(|message| receive(&mut s, message));
            if let Err(e) = result {
                log(&format!("CaMeL session: {e:#}"));
                fail(&mut s, "The CaMeL session ended. Try again.");
                break;
            }
        }
    });
    Ok(())
}

pub(super) fn start_turn(
    sh: &Sh,
    s: &mut Shared,
    uid: &str,
    segments: Value,
    settings: (&str, &str, bool),
    wallet: Option<String>,
    attachments: Vec<Value>,
) {
    s.camel.uid = uid.to_owned();
    s.turn = true;
    s.camel.cancellable = true;
    to_chrome(&json!({"type":"turn_state","re":uid,"cancellable":true}));
    let (safety, fallback, zk) = settings;
    if std::mem::take(&mut s.camel.reset)
        || s.camel.safety != safety
        || s.camel.zk != zk
        || s.camel.fallback_model != fallback
    {
        s.camel.peer = None;
        s.camel.safety = safety.to_owned();
        s.camel.zk = zk;
        s.camel.fallback_model = fallback.to_owned();
    }
    if zk {
        run_turn(sh, s, segments, wallet, attachments);
        return;
    }

    // The TUI can change Tor while the browser is open. Ask the engine before inference.
    let hello_id = next_id(s, "ct:");
    if let Err(e) = send_engine(s, &json!({"type":"hello","id":hello_id,"version":2})) {
        log(&format!("refreshing CaMeL routing: {e:#}"));
        fail(s, "Could not read the wallet's Tor preference.");
        return;
    }
    s.camel.pending_turn = Some(PendingTurn {
        hello_id,
        segments,
        wallet,
        attachments,
    });
}

fn run_turn(
    sh: &Sh,
    s: &mut Shared,
    segments: Value,
    wallet: Option<String>,
    attachments: Vec<Value>,
) {
    if let Err(e) = queue_turn(sh, s, segments, wallet, attachments) {
        log(&format!("starting CaMeL turn: {e:#}"));
        fail(
            s,
            if s.camel.zk {
                "zkAPI unavailable. In the zkAPI tab, check components and start the configured client or open setup, then retry your message."
            } else {
                "Could not start the CaMeL turn. Check the native host setup and extension model settings."
            },
        );
    }
}

fn queue_turn(
    sh: &Sh,
    s: &mut Shared,
    segments: Value,
    wallet: Option<String>,
    attachments: Vec<Value>,
) -> Result<()> {
    if s.camel.peer.is_none() {
        start_peer(sh, s, wallet.clone())?;
    } else if s
        .camel
        .peer
        .as_ref()
        .is_some_and(|peer| peer.wallet != wallet)
    {
        let id = next_id(s, "w:");
        let peer = s.camel.peer.as_mut().unwrap();
        let mut config =
            peer.models
                .to_config(model_dir().as_deref(), &s.camel.safety, &json!(wallet));
        camel_models::configure_tor(
            &mut config,
            s.camel
                .ready
                .as_ref()
                .and_then(|r| r["tor"].as_bool())
                .unwrap_or(true),
        );
        configure_fallback(&mut config, &s.camel.fallback_model);
        if let Some(proxy) = &peer.proxy {
            crate::zk::configure(&mut config, proxy.path());
        }
        config["local"]["timeout"] = json!(240);
        peer.helper
            .send(json!({"type":"config","id":id,"config":config.clone()}))?;
        peer.config = config;
        peer.wallet = wallet;
    }

    for attachment in attachments {
        let id = next_id(s, "f");
        let peer = s.camel.peer.as_mut().unwrap();
        let name = attachment["filename"]
            .as_str()
            .context("missing filename")?
            .to_owned();
        // Only the original name goes in the protocol. The disk path is host-generated.
        let path = peer.session.0.join(format!("{id}-{name}"));
        let content = STANDARD.decode(
            attachment["content"]
                .as_str()
                .context("missing file bytes")?,
        )?;
        crate::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?
            .write_all(&content)?;
        let (private, attachment) = split_private(attachment);
        peer.helper
            .send(json!({"type":"attach","id":id,"path":path,"name":name,"private":private}))?;
        peer.attaching.insert(id, attachment);
    }
    let peer = s.camel.peer.as_ref().context("missing pipeline peer")?;
    let config = &peer.config;
    prepare_ollama(config, || s.camel.ollama.ensure(config, false))?;
    if let Some(host) = s
        .camel
        .ollama
        .wait_host(config)
        .filter(|_| primary_is_local(config))
    {
        let generation = peer.helper.epoch;
        let sh = sh.clone();
        std::thread::spawn(move || {
            let ready = camel_helper::Ollama::wait_until_ready(&host);
            let mut s = sh.lock().unwrap();
            if !s.camel.cancellable
                || s.camel.peer.as_ref().map(|peer| peer.helper.epoch) != Some(generation)
            {
                return;
            }
            if let Err(e) = ready.and_then(|()| send_turn(&mut s, segments)) {
                log(&format!("starting CaMeL turn: {e:#}"));
                fail(
                    &mut s,
                    "Could not start the CaMeL turn. Check the local model settings.",
                );
            }
        });
        return Ok(());
    }
    send_turn(s, segments)
}

fn send_turn(s: &mut Shared, segments: Value) -> Result<()> {
    let id = next_id(s, "w:");
    s.camel.turn_id = id.clone();
    let mut turn = json!({"type":"turn","id":id,"segments":segments});
    s.camel.otel_end();
    if telemetry::enabled() {
        let mut span = telemetry::Span::root("host.turn");
        span.set("turn.source", "extension");
        if let Some(tp) = span.traceparent() {
            turn["trace"] = json!(tp);
        }
        s.camel.otel = Some(HostTurn {
            span,
            started: std::time::Instant::now(),
            code: None,
        });
    }
    send(s, turn)
}

pub(super) fn stale_ready(s: &Shared, re: &str) -> bool {
    re.starts_with("ct:")
        && !s
            .camel
            .pending_turn
            .as_ref()
            .is_some_and(|turn| turn.hello_id == re)
}

pub(super) fn ready(sh: &Sh, s: &mut Shared, ready: Value) -> bool {
    let for_turn = s
        .camel
        .pending_turn
        .as_ref()
        .is_some_and(|turn| ready["re"] == turn.hello_id);
    if let Some(peer) = &s.camel.peer {
        let mut config = peer.config.clone();
        camel_models::configure_tor(&mut config, ready["tor"].as_bool().unwrap_or(true));
        if config["proxy"] != peer.config["proxy"] {
            // The port is part of the child's sandbox. Restart before sending the next turn.
            if for_turn || !s.turn {
                s.camel.peer = None;
            } else {
                s.camel.reset = true;
            }
        }
    }
    s.camel.ready = Some(ready.clone());
    if s.camel.peer.is_some() && send(s, json!({"type":"ready","ready":ready})).is_err() {
        s.camel.pending_turn = None;
        fail(s, "The CaMeL session ended. Try again.");
        return for_turn;
    }
    if for_turn {
        let turn = s.camel.pending_turn.take().expect("matched pending turn");
        run_turn(sh, s, turn.segments, turn.wallet, turn.attachments);
    }
    for_turn
}

fn answered(s: &mut Shared, re: &str) -> Result<()> {
    ensure!(
        s.camel.peer.as_mut().unwrap().helper.answered(re)?,
        "unexpected pipeline response id"
    );
    Ok(())
}

fn receive(s: &mut Shared, message: FromPipe) -> Result<()> {
    match message {
        FromPipe::Hello { re, .. } | FromPipe::Ok { re } => answered(s, &re)?,
        FromPipe::Say(text) => assistant(s, &text, false),
        FromPipe::Show { title, text } => assistant(s, &format!("{title}\n{text}"), false),
        FromPipe::Confirm {
            id,
            question,
            lines,
        } => {
            ensure!(
                s.turn && s.camel.confirm.is_none() && s.busy.is_none(),
                "unexpected confirmation"
            );
            assistant(s, &format!("{}\n{}", question, lines.join("\n")), false);
            let prompt = next_id(s, "ca:");
            to_chrome(&json!({"type":"prompt","id":prompt,"re":prompt,"prompt":{
                "kind":"confirm","lines":[{"text":"Continue after reviewing the assistant's question in chat?","needs_password":false}]
            }}));
            s.camel.confirm = Some((prompt, id));
        }
        FromPipe::Choose {
            id,
            question,
            options,
        } => {
            ensure!(
                s.turn && s.camel.confirm.is_none() && s.busy.is_none(),
                "unexpected choice"
            );
            let prompt = next_id(s, "ca:");
            to_chrome(&json!({"type":"prompt","id":prompt,"re":prompt,"prompt":{
                "kind":"pipeline_choice","question":question,"options":options
            }}));
            s.camel.choice_count = Some(options.len());
            s.camel.confirm = Some((prompt, id));
        }
        FromPipe::Fallback {
            id,
            role,
            failed,
            error,
            fallback,
        } => {
            ensure!(
                s.turn && s.camel.confirm.is_none() && s.busy.is_none(),
                "unexpected fallback"
            );
            let prompt = next_id(s, "ca:");
            to_chrome(&json!({"type":"prompt","id":prompt,"re":prompt,"prompt":{
                "kind":"pipeline_fallback","question":format!("{role}: {failed} failed ({error}). Use {fallback}?")
            }}));
            s.camel.fallback_pending = true;
            s.camel.confirm = Some((prompt, id));
        }
        FromPipe::Query { id, mut query } => {
            let active_chain = s
                .camel
                .ready
                .as_ref()
                .and_then(|ready| ready["chain_id"].as_u64());
            if !s.turn || s.camel.query.is_some() || !allowed_query(&query, active_chain) {
                return send(
                    s,
                    json!({"type":"done","re":id,"ok":false,"code":"refused","message":"That grounding query is unavailable."}),
                );
            }
            if query["what"] == "recent" {
                query["results"] = json!(false);
            }
            let wire = next_id(s, "cq:");
            send_engine(s, &json!({"type":"query","id":wire,"query":query}))
                .map_err(anyhow::Error::msg)?;
            s.camel.query = Some((wire, id));
        }
        FromPipe::Attached { re, handle, .. } => {
            let peer = s.camel.peer.as_mut().unwrap();
            let attachment = peer
                .attaching
                .remove(&re)
                .context("unexpected attachment id")?;
            ensure!(
                peer.files.insert(handle, attachment).is_none(),
                "duplicated attachment handle"
            );
            answered(s, &re)?;
        }
        FromPipe::Reply { re, reply, attach } => {
            ensure!(s.turn && re == s.camel.turn_id, "unexpected turn reply");
            answered(s, &re)?;
            s.camel.cancellable = false;
            to_chrome(&json!({"type":"turn_state","re":s.camel.uid,"cancellable":false}));
            if let Err(e) = released(s, reply, attach) {
                assistant(
                    s,
                    &format!("The assistant's reply could not be used: {e:#}"),
                    true,
                );
                finish(s);
            }
        }
        FromPipe::Error { re, code, message } => {
            if re == s.camel.turn_id {
                s.camel.otel_code(&code);
            }
            let disconnected = s.camel.zk && code == "E_MODEL_UNAVAILABLE";
            if disconnected {
                assistant(
                    s,
                    &format!(
                        "{message} Open the zkAPI tab to check components and reconnect the client before retrying."
                    ),
                    true,
                );
            } else {
                assistant(s, &message, true);
            }
            if re == s.camel.turn_id {
                answered(s, &re)?;
                if disconnected {
                    s.camel.peer = None;
                }
                finish(s);
            } else {
                // An attachment or configuration failure must never release the queued turn.
                s.camel.peer = None;
                finish(s);
            }
        }
        FromPipe::Pong { .. } => bail!("unsolicited pipeline ping response"),
    }
    Ok(())
}

pub(super) fn answer(s: &mut Shared, re: &str, answer: &Value) -> bool {
    if !s.camel.confirm.as_ref().is_some_and(|(id, _)| id == re) {
        return false;
    }
    let (_, id) = s.camel.confirm.take().unwrap();
    if std::mem::take(&mut s.camel.fallback_pending) {
        let value = match (answer["kind"].as_str(), answer["value"].as_str()) {
            (Some("fallback"), Some(v @ ("once" | "always"))) => v,
            _ => "never",
        };
        to_chrome(
            &json!({"type":"done","re":re,"ok":value!="never","code":"pipeline_fallback","message":"Fallback choice received."}),
        );
        if send(s, json!({"type":"answer","re":id,"value":value})).is_err() {
            fail(s, "The CaMeL session ended. Try again.");
        }
        return true;
    }
    if let Some(count) = s.camel.choice_count.take() {
        let choice = answer["index"]
            .as_u64()
            .filter(|n| answer["kind"] == "choice" && (*n as usize) < count);
        to_chrome(
            &json!({"type":"done","re":re,"ok":choice.is_some(),"code":"pipeline_choice","message":if choice.is_some() {"Choice received."} else {"Choice declined."}}),
        );
        if send(s, json!({"type":"answer","re":id,"value":choice})).is_err() {
            fail(s, "The CaMeL session ended. Try again.");
        }
        return true;
    }
    let yes = answer["kind"] == "yes";
    to_chrome(
        &json!({"type":"done","re":re,"ok":yes,"code":"pipeline_confirmation",
        "message":if yes {"Continuing the pipeline check."} else {"Pipeline check declined."}}),
    );
    if send(s, json!({"type":"answer","re":id,"value":yes})).is_err() {
        fail(s, "The CaMeL session ended. Try again.");
    }
    true
}

fn released(s: &mut Shared, mut reply: Value, attach: Vec<(usize, Vec<String>)>) -> Result<()> {
    if let Some(text) = reply["chat"].as_str() {
        assistant(s, text, false);
        finish(s);
    } else if let Some(text) = reply["blocked"].as_str() {
        assistant(
            s,
            &format!("The assistant refused this request: {}", clip(text, 200)),
            true,
        );
        finish(s);
    } else if reply["intent"] == "preference" {
        assistant(
            s,
            "Change model preferences in the extension model configuration.",
            false,
        );
        finish(s);
    } else {
        let map_len = attach.len();
        let mut files: HashMap<_, _> = attach.into_iter().collect();
        ensure!(files.len() == map_len, "duplicated attachment index");
        let mut index = 0;
        if let Some(steps) = reply.get_mut("steps") {
            let steps = steps.as_array_mut().context("invalid sequence")?;
            ensure!(
                (1..=8).contains(&steps.len()),
                "a sequence holds 1 to 8 requests"
            );
            let mut intents = Vec::new();
            let mut frames = Vec::new();
            for request in steps {
                let item = request_item(s, request.take(), &mut index, &mut files)?;
                let Item::Submit(request, handles) = item else {
                    unreachable!()
                };
                let attachments = attachments(s, &handles);
                intents.push(request["intent"].as_str().unwrap().to_owned());
                frames.push(json!({"request":request,"attachments":attachments}));
            }
            ensure!(
                files.is_empty(),
                "attachment map has unknown request indices"
            );
            let show = if frames.len() == 1 {
                intents[0].clone()
            } else {
                "sequence".into()
            };
            let frame = if frames.len() == 1 {
                let mut frame = frames.remove(0);
                frame["type"] = json!("submit");
                frame
            } else {
                json!({"type":"sequence","steps":frames})
            };
            submit(s, frame, &show, intents)?;
        } else {
            let items = if let Some(plan) = reply.get_mut("plan") {
                let items = plan_items(s, plan.take(), &mut index, &mut files)?;
                ensure!(!items.is_empty(), "empty plan");
                items
            } else {
                vec![request_item(s, reply, &mut index, &mut files)?]
            };
            ensure!(
                files.is_empty(),
                "attachment map has unknown request indices"
            );
            s.camel.plan = items.into();
            advance(s)?;
        }
    }
    Ok(())
}

fn request_item(
    s: &Shared,
    request: Value,
    index: &mut usize,
    files: &mut HashMap<usize, Vec<String>>,
) -> Result<Item> {
    let intent = request["intent"]
        .as_str()
        .filter(|intent| *intent != "preference")
        .context("invalid released intent")?;
    let handles = files.remove(index).unwrap_or_default();
    *index += 1;
    ensure!(
        handles.is_empty() || intent == "pay",
        "only payments may carry files"
    );
    let peer = s.camel.peer.as_ref().unwrap();
    ensure!(
        handles.iter().all(|h| peer.files.contains_key(h)),
        "unknown attachment handle"
    );
    Ok(Item::Submit(request, handles))
}

fn plan_items(
    s: &Shared,
    plan: Value,
    index: &mut usize,
    files: &mut HashMap<usize, Vec<String>>,
) -> Result<Vec<Item>> {
    let Value::Array(plan) = plan else {
        bail!("invalid plan")
    };
    plan.into_iter()
        .map(|mut item| {
            let Some(mut read) = item.get_mut("if").map(Value::take) else {
                return request_item(s, item, index, files);
            };
            let object = read.as_object_mut().context("invalid condition")?;
            let kind = object.remove("read").context("missing condition reader")?;
            object.insert("kind".into(), kind);
            if read["kind"] == "balance" && read["wallet"].is_null() {
                read["wallet"] = json!(s.camel.peer.as_ref().and_then(|p| p.wallet.as_deref()));
            }
            cond_request(&read).map_err(anyhow::Error::msg)?;
            comparison(&read).context("invalid condition comparison")?;
            let then = plan_items(s, item["then"].take(), index, files)?;
            let otherwise = match item.get_mut("else") {
                Some(branch) => plan_items(s, branch.take(), index, files)?,
                None => vec![],
            };
            Ok(Item::Check(read, then, otherwise))
        })
        .collect()
}

fn comparison(read: &Value) -> Option<(&str, i128)> {
    let op = read["op"].as_str()?;
    let value = match &read["value"] {
        Value::Number(n) => decimal(&n.to_string())?,
        v => decimal(v.as_str()?)?,
    };
    [">", ">=", "<", "<=", "==", "!="]
        .contains(&op)
        .then_some((op, value))
}

fn decimal(value: &str) -> Option<i128> {
    let value = value.trim();
    let (sign, value) = value
        .strip_prefix('-')
        .map_or(("", value), |rest| ("-", rest));
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if fraction.len() > 18
        || whole.is_empty() && fraction.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    format!("{sign}{whole}{fraction:0<18}").parse().ok()
}

/// A browser file's "keep on this device" flag (pipeline D132), and the file as the engine
/// takes it: the name and the bytes only (`deny_unknown_fields`).
fn split_private(mut attachment: Value) -> (bool, Value) {
    let private = attachment
        .as_object_mut()
        .and_then(|o| o.remove("private"))
        .is_some_and(|v| v == Value::Bool(true));
    (private, attachment)
}

fn attachments(s: &Shared, handles: &[String]) -> Vec<Value> {
    let peer = s.camel.peer.as_ref().unwrap();
    handles.iter().map(|h| peer.files[h].clone()).collect()
}

fn advance(s: &mut Shared) -> Result<()> {
    match s.camel.plan.pop_front() {
        Some(Item::Submit(request, handles)) => {
            let intent = request["intent"].as_str().unwrap().to_owned();
            let attachments = attachments(s, &handles);
            submit(
                s,
                json!({"type":"submit","request":request,"attachments":attachments}),
                &intent,
                vec![intent.clone()],
            )?;
        }
        Some(Item::Check(read, then, otherwise)) => {
            let id = next_id(s, "cc:");
            let request = cond_request(&read).map_err(anyhow::Error::msg)?;
            let (_, request) = stamp(&request, "(pipeline condition)", crate::now())
                .map_err(anyhow::Error::msg)?;
            send_engine(s, &json!({"type":"submit","id":id,"request":request}))
                .map_err(anyhow::Error::msg)?;
            s.camel.condition = Some((id, read, then, otherwise));
        }
        None => finish(s),
    }
    Ok(())
}

fn submit(s: &mut Shared, mut frame: Value, intent: &str, intents: Vec<String>) -> Result<()> {
    let id = next_id(s, "s:");
    frame["id"] = json!(id);
    ensure!(s.busy.is_none(), "another engine request is open");
    ensure!(
        serde_json::to_vec(&frame)?.len() < engine_proto::MAX_LINE,
        "the request exceeds the engine's message size"
    );
    send_engine(s, &frame).map_err(anyhow::Error::msg)?;
    s.busy = Some(id.clone());
    s.camel.intents = intents;
    let show = matches!(
        intent,
        "status" | "history" | "activity" | "insight" | "rate"
    )
    .then_some(intent);
    to_chrome(&json!({"type":"submitted","re":s.camel.uid,"id":id,"intent":intent,"show":show}));
    Ok(())
}

pub(super) fn engine_private(s: &mut Shared, ty: &str, re: &str, message: &Value) -> bool {
    if re.starts_with("ct:") {
        if ty == "done"
            && s.camel
                .pending_turn
                .as_ref()
                .is_some_and(|turn| turn.hello_id == re)
        {
            s.camel.pending_turn = None;
            fail(s, "Could not read the wallet's Tor preference.");
        }
        return true;
    }
    if re.starts_with("cq:") {
        if ty == "done" && s.camel.query.as_ref().is_some_and(|(id, _)| id == re) {
            let (_, pid) = s.camel.query.take().unwrap();
            let mut done = message.clone();
            done["re"] = json!(pid);
            if send(s, done).is_err() {
                fail(s, "The CaMeL session ended. Try again.");
            }
        }
        return true;
    }
    if re.starts_with("cc:") {
        if ty == "done" && s.camel.condition.as_ref().is_some_and(|(id, ..)| id == re) {
            let (_, read, then, otherwise) = s.camel.condition.take().unwrap();
            let result = (|| {
                ensure!(
                    message["ok"] == true,
                    "the engine refused the condition read"
                );
                let got = cond_value(&read, &message["data"]).map_err(anyhow::Error::msg)?;
                let actual = decimal(&got).context("the condition result is not a decimal")?;
                let (op, target) = comparison(&read).context("invalid comparison")?;
                let pass = match op {
                    ">" => actual > target,
                    ">=" => actual >= target,
                    "<" => actual < target,
                    "<=" => actual <= target,
                    "==" => actual == target,
                    "!=" => actual != target,
                    _ => unreachable!(),
                };
                let branch = if pass { then } else { otherwise };
                for item in branch.into_iter().rev() {
                    s.camel.plan.push_front(item);
                }
                advance(s)
            })();
            if let Err(e) = result {
                assistant(s, &format!("The plan stopped: {e:#}"), true);
                finish(s);
            }
        }
        return true;
    }
    false
}

pub(super) fn engine_done(s: &mut Shared, message: &Value) {
    let intents = std::mem::take(&mut s.camel.intents);
    if intents.is_empty() {
        return;
    }
    if let Some(steps) = message["data"]["steps"].as_array() {
        s.camel.results.extend(
            intents
                .into_iter()
                .zip(steps)
                .map(|(intent, step)| json!({"intent":intent,"code":step["code"]})),
        );
    } else {
        s.camel.results.extend(
            intents
                .into_iter()
                .map(|intent| json!({"intent":intent,"code":message["code"]})),
        );
    }
    if let Err(e) = advance(s) {
        assistant(s, &format!("The plan stopped: {e:#}"), true);
        finish(s);
    }
}

#[cfg(test)]
mod model_settings_tests {
    use super::*;

    // regression: PR #124
    #[test]
    fn failed_ollama_start_does_not_block_a_remote_primary() {
        let mut config = json!({
            "pllm": {"primary": {"backend": "remote"}, "fallback": {"backend": "local"}},
            "qllm": {"primary": {"backend": "remote"}, "fallback": {"backend": "local"}},
        });
        prepare_ollama(&config, || bail!("Ollama is unavailable")).unwrap();
        config["qllm"]["primary"]["backend"] = json!("local");
        let err = prepare_ollama(&config, || bail!("Ollama is unavailable")).unwrap_err();
        assert_eq!(err.to_string(), "Ollama is unavailable");
    }

    // regression: pipeline D132
    #[test]
    fn a_private_file_is_flagged_for_the_pipeline_and_plain_for_the_engine() {
        let (private, file) =
            split_private(json!({"filename":"a.pdf","content":"eA==","private":true}));
        assert!(private);
        assert_eq!(file, json!({"filename":"a.pdf","content":"eA=="}));
        let (private, _) = split_private(json!({"filename":"a.pdf","content":"eA=="}));
        assert!(!private);
        // Only true keeps a file here; anything else is an ordinary file, and is dropped.
        let (private, file) =
            split_private(json!({"filename":"a.pdf","content":"eA==","private":"yes"}));
        assert!(!private && file.get("private").is_none());
    }

    // regression: policy engine D182
    #[test]
    fn fresh_extension_uses_openrouter_and_applies_ollama_tag_to_extractor() {
        let dir =
            std::env::temp_dir().join(format!("extension-model-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let get = json!({"type":"model_get"});
        let defaults = model_settings_in(&dir, &get).unwrap();
        assert_eq!(defaults["planner"]["provider"], "openrouter");
        assert_eq!(defaults["extractor"]["provider"], "ollama");
        assert_eq!(defaults["extractor"]["model"], "qwen2.5:7b-instruct");

        std::fs::write(dir.join("ollama_model"), "custom-ollama:7b\n").unwrap();
        let models = stored_models(&dir).unwrap();
        let config = models.to_config(Some(&dir), "medium", &Value::Null);
        assert_eq!(config["pllm"]["primary"]["endpoint"], "openrouter");
        assert_eq!(
            config["pllm"]["primary"]["model"],
            defaults["planner"]["model"]
        );
        assert_eq!(
            config["qllm"]["primary"],
            json!({"backend":"local","model":"custom-ollama:7b"})
        );

        Models::default().save(&dir).unwrap();
        assert_eq!(model_settings_in(&dir, &get).unwrap(), defaults);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // regression: policy-engine D231
    #[test]
    fn model_settings_have_no_tor_switch() {
        let session = Session::new().unwrap();
        let dir = &session.0;
        let get = json!({"type":"model_get"});
        let before = model_settings_in(dir, &get).unwrap();
        assert!(before.get("tor").is_none());
        // An old panel's `model_tor` changes nothing.
        assert_eq!(
            model_settings_in(dir, &json!({"type":"model_tor","on":false})).unwrap(),
            before
        );
    }

    #[test]
    fn settings_keep_keys_private_and_validate_roles() {
        let dir = std::env::temp_dir().join(format!("wallet-model-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let save = json!({"type":"model_set", "role":"planner", "provider":"openai",
                          "model":"example", "key":"test-key-123"});
        let view = model_settings_in(&dir, &save).unwrap();
        assert_eq!(view["planner"]["provider"], "openai");
        assert_eq!(view["planner"]["has_key"], true);
        assert!(!view.to_string().contains("test-key-123"));
        assert!(
            !std::fs::read_to_string(dir.join("models.json"))
                .unwrap()
                .contains("test-key-123")
        );
        assert!(
            model_settings_in(
                &dir,
                &json!({"type":"model_set", "role":"bad", "provider":"ollama", "model":"x"})
            )
            .is_err()
        );
        assert!(model_settings_in(&dir, &json!({"type":"model_set", "role":"extractor", "provider":"custom", "model":"x", "url":"https://user:secret@example.test"})).is_err());
        model_settings_in(
            &dir,
            &json!({"type":"model_set", "role":"extractor", "provider":"same"}),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
