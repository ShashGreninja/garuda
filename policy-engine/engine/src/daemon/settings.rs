//! wallet-engine-admin-messages. The `settings` and `preferences` intents (D135, PIPELINE-OUTPUT
//! 3.7): the `admin` ops `password_set`, `pipeline_allow` / `pipeline_deny`, `batch_mode`,
//! `recurring_method` and `watchdog`, with the same prompts and passwords as before.
//!
//! Neither touches the chain, so both run on the daemon's shared context: a provider that is
//! down never stops the user from changing them. Every line shown is engine-written from
//! values the parser already checked; nothing from the request is shown as is.

use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::Value;

use super::conn::{Conn, Outcome, stop};
use super::{Ctx, new_password, policy_password};
use crate::multi::settings::{self as saved, Mode, Settings};
use crate::store::Store;

/// `change_password`, `allow_reads`, `deny_reads` or `unflag`.
pub fn settings(c: &mut Conn, ctx: &Ctx, re: &str, action: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let message = match action {
        "change_password" => {
            policy_password(c, re, &mut store, "change the policy password", vec![])?;
            new_password(c, re, &mut store)?;
            "policy password set"
        }
        "allow_reads" => {
            if store.data.pipeline_reads {
                return Ok(("pipeline reads are already on".into(), Value::Null));
            }
            policy_password(
                c,
                re,
                &mut store,
                "allow reads: let the pipeline read history and caps",
                vec![],
            )?;
            store.data.pipeline_reads = true;
            "pipeline reads are on"
        }
        "deny_reads" => {
            let lines = vec![ConfigLine {
                text: "Deny reads: stop letting the pipeline read history and caps".into(),
                needs_password: false,
            }];
            if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
                return Err(stop("declined", "the user declined the change"));
            }
            store.data.pipeline_reads = false;
            "pipeline reads are off"
        }
        // Clears the prompt guard's flag before its 24 hours are up (D141).
        "unflag" => {
            if !super::guard::flagged(&ctx.db_path, crate::store::now()) {
                return Ok(("the session isn't flagged".into(), Value::Null));
            }
            policy_password(c, re, &mut store, "clear the session flag", vec![])?;
            store.save()?;
            super::guard::unflag(&mut crate::storage::Writer::open(&ctx.db_path)?)?;
            return Ok(("the session flag is cleared".into(), Value::Null));
        }
        other => {
            return Err(stop(
                "bad_request",
                format!("unknown settings action {other:?}"),
            ));
        }
    };
    store.save()?;
    Ok((message.into(), Value::Null))
}

fn mode_name(m: Option<Mode>) -> &'static str {
    m.map_or("ask each time", Mode::code)
}

fn method_name(m: Option<&str>) -> &str {
    m.unwrap_or("ask each time")
}

/// One confirm listing the real changes, then the policy password once if any needs it
/// (a saved batching mode or recurring method, any value; the watchdog off; a higher
/// speed-up limit; Tor for chain traffic off). Unchanged
/// fields are left out; with nothing left, nothing is asked.
pub fn preferences(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    (batch_mode, recurring_method, watchdog): (Option<&str>, Option<&str>, Option<bool>),
    (speedup_limit, tor): (Option<&str>, Option<bool>),
    (unsaved_payees, cooloff_hours): (Option<&str>, Option<u64>),
) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let path = saved::path_for(&ctx.store_path);
    let mut s = Settings::load(&path)?;
    let mode = match batch_mode {
        None => None,
        Some("ask") => Some(None),
        Some(code) => Some(Some(
            (Mode::ALL.into_iter())
                .find(|m| m.code() == code)
                .ok_or_else(|| stop("bad_request", "the modes are A, B, B.1, B.2 and ask"))?,
        )),
    }
    .filter(|m| *m != s.mode);
    let method = recurring_method
        .map(|m| (m != "ask").then(|| m.to_string()))
        .filter(|m| *m != s.recurring);
    let watchdog = watchdog.filter(|on| *on == store.data.watchdog_off);
    let tor = tor.filter(|on| *on == store.data.tor_off);
    let old_limit = super::watch::limit(&store.data);
    let limit = speedup_limit
        .map(super::autopay::Speed::parse)
        .filter(|l| *l != old_limit);
    let old_rule = store.data.unsaved_rule();
    let rule = unsaved_payees
        .and_then(crate::types::UnsavedRule::parse)
        .filter(|r| *r != old_rule);
    let old_cooloff = store.data.payee_cooloff_secs.unwrap_or(0);
    let cooloff = cooloff_hours
        .map(|h| h * 3_600)
        .filter(|s| *s != old_cooloff);
    let mut lines = Vec::new();
    if let Some(m) = mode {
        lines.push(ConfigLine {
            text: format!(
                "batching mode: {} -> {}{}",
                mode_name(s.mode),
                mode_name(m),
                m.map(|m| format!(" ({})", m.label())).unwrap_or_default()
            ),
            needs_password: true,
        });
    }
    if let Some(m) = &method {
        lines.push(ConfigLine {
            text: format!(
                "recurring method: {} -> {}",
                method_name(s.recurring.as_deref()),
                method_name(m.as_deref())
            ),
            needs_password: true,
        });
    }
    if let Some(on) = watchdog {
        // Off hides stuck payments from the user, so it takes the password; on doesn't (BUG-10).
        lines.push(ConfigLine {
            text: format!(
                "watchdog: {} (ask about stuck payments: {})",
                if on { "on" } else { "off" },
                if on { "yes" } else { "no" }
            ),
            needs_password: !on,
        });
    }
    if let Some(on) = tor {
        // Off sends the RPC and the indexer this machine's IP, so it takes the password; on
        // doesn't (D185).
        lines.push(ConfigLine {
            text: format!(
                "Tor for chain traffic and remote models: {} (services see {})",
                if on { "on" } else { "off" },
                if on {
                    "a Tor exit, not your IP"
                } else {
                    "your IP address"
                }
            ),
            needs_password: !on,
        });
    }
    if let Some(l) = limit {
        // Raising it lets a stuck payment's fee grow further, so it takes the password;
        // lowering it doesn't (D142).
        lines.push(ConfigLine {
            text: format!(
                "speed-up limit: {} ({}x the first fee) -> {} ({}x)",
                old_limit.name(),
                old_limit.ceiling(),
                l.name(),
                l.ceiling()
            ),
            needs_password: l > old_limit,
        });
    }
    if let Some(r) = rule {
        // Towards allow lets more addresses be paid without a step, so it takes the password;
        // towards block doesn't (D206).
        let says = |r: crate::types::UnsavedRule| match r {
            crate::types::UnsavedRule::Allow => "allow (paid with the card's warning)",
            crate::types::UnsavedRule::Password => "password (each needs the policy password)",
            crate::types::UnsavedRule::Block => "block (saved payees only)",
        };
        lines.push(ConfigLine {
            text: format!("unsaved payees: {} -> {}", says(old_rule), says(r)),
            needs_password: r < old_rule,
        });
    }
    if let Some(secs) = cooloff {
        // A shorter cool-off lets a new payee be paid sooner, so it takes the password (D207).
        let hours = |s: u64| {
            if s == 0 {
                "off".to_string()
            } else {
                format!("{} h", s / 3_600)
            }
        };
        lines.push(ConfigLine {
            text: format!(
                "cool-off for new payees: {} -> {} (paying a payee saved more recently asks the policy password)",
                hours(old_cooloff),
                hours(secs)
            ),
            needs_password: secs < old_cooloff,
        });
    }
    if lines.is_empty() {
        return Ok((
            "preferences unchanged: they are already set that way".into(),
            Value::Null,
        ));
    }
    let details: Vec<String> = (lines.iter())
        .filter(|l| l.needs_password)
        .map(|l| l.text.clone())
        .collect();
    let summary: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    if !details.is_empty() {
        policy_password(c, re, &mut store, "change your preferences", details)?;
    }
    if mode.is_some() || method.is_some() {
        if let Some(m) = mode {
            s.mode = m;
        }
        if let Some(m) = method {
            s.recurring = m;
        }
        s.save(&path)?;
    }
    if let Some(on) = watchdog {
        eprintln!(
            "request {re}: watchdog {} by {}",
            if on { "on" } else { "off" },
            c.peer.as_deref().unwrap_or("?")
        );
        store.data.watchdog_off = !on;
    }
    if let Some(l) = limit {
        store.data.speedup_limit = Some(l.name().into());
    }
    if let Some(r) = rule {
        store.data.unsaved_payees =
            (r != crate::types::UnsavedRule::Allow).then(|| r.name().to_string());
    }
    if let Some(secs) = cooloff {
        store.data.payee_cooloff_secs = (secs > 0).then_some(secs);
    }
    if let Some(on) = tor {
        eprintln!(
            "request {re}: tor {} by {}",
            if on { "on" } else { "off" },
            c.peer.as_deref().unwrap_or("?")
        );
        store.data.tor_off = !on;
    }
    store.save()?;
    if let Some(on) = tor {
        // Only once saved: a failed save leaves both as they were.
        super::tor::set(on);
    }
    Ok((summary.join("; "), Value::Null))
}
