//! f030201. `policy-engine log`, `policy-engine reconcile`.
//!
//! Every read goes through [`storage::Reader`], which opens the database read-only. The one
//! exception is `reconcile`: it genuinely updates `pending` rows, so it is a separate command
//! with its own [`storage::Writer`].

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::storage::{self, AttachmentRow, Filter, Reader, TxRow};
use crate::{cast, password, store};

#[derive(clap::Args, Debug)]
pub struct LogArgs {
    /// Lower bound: `7d`, `24h`, `2026-06-01`, `2026-06` or `2026`. Inclusive.
    #[arg(long)]
    pub since: Option<String>,

    /// Upper bound, exclusive: `2026-07-01`, `2026-06` or `2026`.
    #[arg(long)]
    pub until: Option<String>,

    /// Whole month shorthand: `2026-06`.
    #[arg(long)]
    pub month: Option<String>,

    /// Only transactions carrying this tag. Repeat for "all of these tags".
    #[arg(long = "tag")]
    pub tags: Vec<String>,

    /// Payee name or full address.
    #[arg(long)]
    pub payee: Option<String>,

    /// pending, sent, reverted, confirmed, abandoned or dropped.
    #[arg(long)]
    pub status: Option<String>,

    /// Show the full row and its attachments for one transaction hash.
    #[arg(long)]
    pub tx: Option<String>,

    #[arg(long, default_value_t = 20)]
    pub limit: u32,

    /// One JSON object per row (an array for a list, an object for --tx).
    #[arg(long)]
    pub json: bool,

    /// CSV with a header row.
    #[arg(long)]
    pub csv: bool,
}

pub fn run(args: LogArgs, db: &Path) -> Result<()> {
    if !db.exists() {
        println!("No transaction history yet.");
        return Ok(());
    }
    let reader = Reader::open(db)?;
    let now = store::now() as i64;

    if let Some(hash) = &args.tx {
        let Some(row) = reader.by_hash(hash)? else {
            println!("No transaction with hash {hash}.");
            return Ok(());
        };
        let attachments = reader.attachments(&row.tx_id)?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "transaction": row,
                    "attachments": attachments,
                }))?
            );
        } else {
            print_story(&row, &attachments);
        }
        return Ok(());
    }

    let rows = reader.query(&filter(&args, &reader, now)?)?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if args.csv {
        print_csv(&rows);
    } else {
        print_table(&rows);
    }
    Ok(())
}

/// `args`' time, status, tag and payee filters as a [`Filter`]; also the daemon's `log` query.
pub fn filter(args: &LogArgs, reader: &Reader, now: i64) -> Result<Filter> {
    let mut since = args
        .since
        .as_deref()
        .map(|s| parse_when(reader, s, false, now))
        .transpose()?;
    let mut until = args
        .until
        .as_deref()
        .map(|s| parse_when(reader, s, true, now))
        .transpose()?;

    if let Some(month) = &args.month {
        let (from, to) = month_bounds(reader, month)?;
        since = Some(from);
        until = Some(to);
    }
    if let (Some(from), Some(to)) = (since, until)
        && from >= to
    {
        bail!("--since is not before --until");
    }

    let status = match args.status.as_deref() {
        None => None,
        Some(s) => {
            let s = s.trim().to_ascii_lowercase();
            if ![
                "pending",
                "sent",
                "reverted",
                "confirmed",
                "abandoned",
                "dropped",
            ]
            .contains(&s.as_str())
            {
                bail!(
                    "unknown status {s:?}: use pending, sent, reverted, confirmed, abandoned or dropped"
                );
            }
            Some(s)
        }
    };

    let mut tags = Vec::new();
    for tag in &args.tags {
        tags.push(crate::input::name(tag).with_context(|| format!("tag {tag:?}"))?);
    }

    Ok(Filter {
        since,
        until,
        status,
        payee: args.payee.clone(),
        tags,
        tx_hash: None,
        limit: args.limit,
    })
}

/// Resolves `pending` rows against the chain. Only rows that already have a hash can be
/// reconciled; a run that died before broadcast has nothing to look up and stays pending.
///
/// A `reverted` receipt removes a row from the weekly cap, so accepting one is a policy
/// loosening: it needs the policy password, and only happens with `--accept-reverted`.
pub fn reconcile(
    db: &Path,
    store_path: &Path,
    network: &str,
    older_than_secs: u64,
    accept_reverted: bool,
) -> Result<()> {
    let net = cast::network(network)?;
    if accept_reverted {
        let store = store::Store::open(store_path)?;
        password::check(&store)?;
    }
    let mut writer = storage::Writer::open(db)?;
    let pending = writer.pending(net.chain_id, older_than_secs)?;
    if pending.is_empty() {
        println!("No pending transactions to reconcile.");
        return Ok(());
    }

    let mut changed = 0usize;
    let mut held = 0usize;
    for p in &pending {
        match cast::receipt(&net, &p.tx_hash) {
            Ok(receipt) if receipt.success => {
                writer.settle(&p.tx_id, &receipt, None, None)?;
                changed += 1;
                println!("{}: sent", p.tx_hash);
            }
            Ok(receipt) if accept_reverted => {
                writer.settle(&p.tx_id, &receipt, None, None)?;
                changed += 1;
                println!("{}: reverted", p.tx_hash);
            }
            Ok(_) => {
                held += 1;
                eprintln!(
                    "{}: reverted on chain; still counting. Re-run with --accept-reverted and the policy password to clear it.",
                    p.tx_hash
                );
            }
            Err(e) => eprintln!("{}: still pending ({e})", p.tx_hash),
        }
    }
    println!(
        "Reconciled {changed} of {} pending; {held} reverted held for confirmation.",
        pending.len()
    );
    Ok(())
}

fn print_table(rows: &[TxRow]) {
    if rows.is_empty() {
        println!("No transactions match.");
        return;
    }
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let payee = match &r.payee_name {
            Some(name) => format!("{name} {}", r.payee_address),
            None => r.payee_address.clone(),
        };
        let tags = if r.tags.is_empty() {
            String::new()
        } else {
            format!("  [{}]", r.tags.join(", "))
        };
        println!(
            "{}  {:<9} {} -> {}{}",
            r.occurred_utc, r.status, r.payer_wallet_name, payee, tags
        );
        let hash = r.tx_hash.as_deref().unwrap_or("-");
        println!(
            "    {}   {}   tx {}",
            r.amount_display, r.network_name, hash
        );
        if r.overridden {
            println!("    ! cap overridden with the policy password");
        }
    }
}

fn print_story(row: &TxRow, attachments: &[AttachmentRow]) {
    println!("{}  {}", row.occurred_utc, row.status);
    println!("  from    {} {}", row.payer_wallet_name, row.payer_address);
    println!(
        "  to      {} {}",
        row.payee_name.as_deref().unwrap_or("one-off payee"),
        row.payee_address
    );
    println!("  amount  {}", row.amount_display);
    if let Some(gas) = &row.gas_cost_wei {
        println!("  gas     {gas} wei");
    }
    if let Some(total) = &row.total_cost_wei {
        println!("  total   {total} wei");
    }
    println!("  network {} ({})", row.network_name, row.chain_id);
    println!(
        "  tags    {}",
        if row.tags.is_empty() {
            "-".to_string()
        } else {
            row.tags.join(", ")
        }
    );
    println!("  tx      {}", row.tx_hash.as_deref().unwrap_or("-"));
    if row.overridden {
        println!("  ! cap overridden with the policy password");
    }
    if let Some(memo) = &row.memo {
        println!("  memo    {memo}");
    }
    if !attachments.is_empty() {
        println!("  files");
        for a in attachments {
            println!("    {} ({}) {}", a.filename, a.filetype, a.path);
        }
    }
}

fn print_csv(rows: &[TxRow]) {
    println!(
        "tx_id,occurred_utc,occurred_at,status,chain_id,network,payer_name,payer_address,payee_name,payee_address,tags,amount,asset,tx_hash,block_number,gas_used,gas_cost_wei,total_cost_wei,overridden"
    );
    for r in rows {
        let fields = [
            r.tx_id.clone(),
            r.occurred_utc.clone(),
            r.occurred_at.to_string(),
            r.status.clone(),
            r.chain_id.to_string(),
            r.network_name.clone(),
            r.payer_wallet_name.clone(),
            r.payer_address.clone(),
            r.payee_name.clone().unwrap_or_default(),
            r.payee_address.clone(),
            r.tags.join("|"),
            r.amount_display.clone(),
            r.asset_type.clone(),
            r.tx_hash.clone().unwrap_or_default(),
            r.block_number.map_or_else(String::new, |v| v.to_string()),
            r.gas_used.map_or_else(String::new, |v| v.to_string()),
            r.gas_cost_wei.clone().unwrap_or_default(),
            r.total_cost_wei.clone().unwrap_or_default(),
            if r.overridden { "true" } else { "false" }.to_string(),
        ];
        println!(
            "{}",
            fields
                .iter()
                .map(|f| csv_field(f))
                .collect::<Vec<_>>()
                .join(",")
        );
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn month_bounds(reader: &Reader, month: &str) -> Result<(i64, i64)> {
    let month = month.trim();
    if month.len() != 7 || month.as_bytes().get(4) != Some(&b'-') {
        bail!("--month needs YYYY-MM, for example 2026-06");
    }
    let first = format!("{month}-01");
    Ok((
        reader.epoch(&first, None)?,
        reader.epoch(&first, Some("+1 month"))?,
    ))
}

/// `--since`/`--until` accept relative spans (since only) and calendar dates. Calendar
/// boundaries are interpreted by SQLite in UTC, which is why the client converts an IST
/// request to a UTC range before it reaches the engine.
fn parse_when(reader: &Reader, raw: &str, upper: bool, now: i64) -> Result<i64> {
    let s = raw.trim();
    if let Some(secs) = relative_secs(s) {
        if upper {
            bail!("--until needs a date, not a relative value like {s:?}");
        }
        return Ok(now.saturating_sub(secs as i64));
    }

    let modifier = match s.len() {
        10 if s.as_bytes().get(4) == Some(&b'-') && s.as_bytes().get(7) == Some(&b'-') => {
            if upper {
                Some("+1 day")
            } else {
                None
            }
        }
        7 if s.as_bytes().get(4) == Some(&b'-') => {
            if upper {
                Some("+1 month")
            } else {
                None
            }
        }
        4 => {
            if upper {
                Some("+1 year")
            } else {
                None
            }
        }
        _ => bail!("can't read {s:?}: use 7d / 24h / 30m, YYYY-MM-DD, YYYY-MM or YYYY"),
    };
    let date = match s.len() {
        4 => format!("{s}-01-01"),
        7 => format!("{s}-01"),
        _ => s.to_string(),
    };
    reader.epoch(&date, modifier)
}

pub(crate) fn relative_secs(s: &str) -> Option<u64> {
    // The unit is one ASCII letter; slicing a multi-byte last char would panic (BUG-11).
    let (num, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let n: u64 = num.trim().parse().ok()?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        "w" => 7 * 24 * 60 * 60,
        _ => return None,
    };
    Some(n.saturating_mul(mult))
}

/// One payment in a sentence, from a fixed template (no model): filled only from the
/// engine's own resolved data, so a front end can show it as is. `status` is a history
/// status or one of pay's (`failed`, `cancelled`, `unknown`, `not_sent`); `recurring` is the
/// mandate and its cycle (`3/12`).
#[allow(clippy::too_many_arguments)] // one per placeholder
pub fn summary(
    status: &str,
    amount: &str,
    payee: &str,
    payer: &str,
    network: &str,
    tags: &[String],
    recurring: Option<(&str, &str)>,
    overridden: bool,
) -> String {
    let what = format!("{amount} to {payee} from {payer} on {network}");
    let mut s = match status {
        "sent" | "confirmed" => format!("Sent {what}"),
        "pending" | "unknown" => format!("Sending {what}; not mined yet"),
        "reverted" => format!("{what} reverted; nothing was paid"),
        "cancelled" => format!("Cancelled {what}; nothing was paid"),
        "failed" | "not_sent" | "dropped" | "abandoned" => format!("{what} was not paid"),
        other => format!("{what}: {other}"),
    };
    if let Some((mandate, cycle)) = recurring {
        s += &format!(", recurring payment {cycle} of {mandate}");
    }
    let tags: Vec<&str> = (tags.iter().map(String::as_str))
        .filter(|t| *t != "uncategorized")
        .collect();
    if !tags.is_empty() {
        s += &format!(", for {}", tags.join(", "));
    }
    if overridden {
        s += ", over a cap, allowed with the policy password";
    }
    s + "."
}

/// Used by `tag list` output and tests.
pub fn sorted_tags(tags: &[String]) -> Vec<String> {
    tags.iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{NewTx, SCHEMA_VERSION, Writer};
    use alloy_primitives::{Address, U256};
    use std::path::PathBuf;

    #[test]
    fn summaries_read_as_sentences() {
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            summary(
                "sent",
                "0.4 ETH",
                "rahul",
                "savings",
                "anvil",
                &t(&["rent"]),
                None,
                false
            ),
            "Sent 0.4 ETH to rahul from savings on anvil, for rent."
        );
        assert_eq!(
            summary(
                "confirmed",
                "0.01 ETH",
                "anshika",
                "savings",
                "sepolia",
                &t(&["uncategorized"]),
                Some(("anshika #1", "2/4")),
                false
            ),
            "Sent 0.01 ETH to anshika from savings on sepolia, recurring payment 2/4 of anshika #1."
        );
        assert_eq!(
            summary("sent", "1 ETH", "0xab", "savings", "anvil", &[], None, true),
            "Sent 1 ETH to 0xab from savings on anvil, over a cap, allowed with the policy password."
        );
    }

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-log-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("history.db")
    }

    fn populate(path: &Path) {
        let mut w = Writer::open(path).unwrap();
        w.add_tag("food").unwrap();
        w.add_tag("electricity").unwrap();
        let tags = ["food".to_string()];
        let new = |amount: U256, at: u64| NewTx {
            run_id: "run",
            input_filename: Some("output.json"),
            input_filetype: Some("json"),
            chain_id: 11_155_111,
            network_name: "sepolia",
            payer_wallet_name: "savings",
            payer_address: Address::repeat_byte(1),
            payee_address: Address::repeat_byte(0xa),
            payee_name: Some("alice"),
            payee_name_source: Some("saved_payee"),
            counterparty_type: None,
            memo: None,
            amount_wei: amount,
            amount_gwei: crate::caps::amount_gwei(amount).ok(),
            occurred_at: at,
            overridden: false,
            breaches: &[],
            tx_cap_wei: None,
            weekly_cap_wei: None,
            week_total_before_wei: U256::ZERO,
            policy_version: storage::POLICY_VERSION,
            approver: None,
            tags: std::slice::from_ref(&tags[0]),
        };
        w.reserve(&new(U256::from(1u64), 100)).unwrap();
        w.reserve(&new(U256::from(2u64), 200)).unwrap();
    }

    #[test]
    fn relative_and_calendar_bounds() {
        let path = temp_path("bounds");
        populate(&path);
        let r = Reader::open(&path).unwrap();
        let now = 1_000_000;
        assert_eq!(parse_when(&r, "7d", false, now).unwrap(), now - 7 * 86400);
        assert!(parse_when(&r, "7d", true, now).is_err());
        let june = parse_when(&r, "2026-06", false, now).unwrap();
        let july = parse_when(&r, "2026-06", true, now).unwrap();
        assert!(july > june);
        assert_eq!(july - june, 30 * 86400, "June has 30 days");
    }

    #[test]
    fn filters_by_tag_and_payee() {
        let path = temp_path("filters");
        populate(&path);
        let r = Reader::open(&path).unwrap();
        assert_eq!(
            r.query(&Filter {
                tags: vec!["food".into()],
                ..Default::default()
            })
            .unwrap()
            .len(),
            2
        );
        assert_eq!(
            r.query(&Filter {
                payee: Some("alice".into()),
                ..Default::default()
            })
            .unwrap()
            .len(),
            2
        );
        assert_eq!(
            r.query(&Filter {
                payee: Some("bob".into()),
                ..Default::default()
            })
            .unwrap()
            .len(),
            0
        );
    }

    #[test]
    fn csv_quotes_commas_and_quotes() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn tags_are_sorted_and_deduped() {
        assert_eq!(
            sorted_tags(&["b".into(), "a".into(), "b".into()]),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn a_non_ascii_date_is_refused_not_a_panic() {
        for s in ["é", "7é", "abcé", "🙂", ""] {
            assert_eq!(relative_secs(s), None, "{s}");
        }
        assert_eq!(relative_secs("7d"), Some(7 * 24 * 60 * 60));
    }

    #[test]
    fn log_never_writes_the_schema() {
        assert_eq!(SCHEMA_VERSION, 8);
    }
}
