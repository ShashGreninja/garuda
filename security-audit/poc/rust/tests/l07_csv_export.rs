//! L7: the history CSV export (`query log` `format: "csv"`, ES §2 log, D132): RFC 4180, tags
//! joined with `|`, and a leading `'` on a field a spreadsheet would run as a formula (`=`,
//! `+`, `-`, `@`, tab, carriage return). Property: for any field text, the export parses
//! back as RFC 4180 into the same number of records and columns, every field reads back as
//! the original (with the `'` prefix exactly when it starts with a trigger), and no parsed
//! field starts with a trigger.
//!
//! Run: CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock \
//!   cargo test -j 4 --manifest-path $REPO/security-audit/poc/rust/Cargo.toml --test l07_csv_export
use policy_engine::log::{CSV_HEADER, csv, csv_field};
use policy_engine::storage::TxRow;
use proptest::prelude::*;

const TRIGGERS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// A strict RFC 4180 reader (records end with `\n`; quoted fields may hold anything).
fn parse(text: &str) -> Vec<Vec<String>> {
    let (mut out, mut rec, mut f) = (vec![], vec![], String::new());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    let mut at_start = true;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    f.push('"');
                } else {
                    quoted = false;
                }
            } else {
                f.push(c);
            }
            continue;
        }
        match c {
            '"' if at_start => {
                quoted = true;
                at_start = false;
            }
            ',' => {
                rec.push(std::mem::take(&mut f));
                at_start = true;
            }
            '\n' => {
                rec.push(std::mem::take(&mut f));
                out.push(std::mem::take(&mut rec));
                at_start = true;
            }
            c => {
                assert_ne!(c, '"', "bare quote inside an unquoted field: {text:?}");
                f.push(c);
                at_start = false;
            }
        }
    }
    assert!(f.is_empty() && rec.is_empty(), "no final newline: {text:?}");
    out
}

fn expect(s: &str) -> String {
    if s.starts_with(TRIGGERS) { format!("'{s}") } else { s.to_string() }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

    #[test]
    fn a_field_round_trips_and_never_starts_a_formula(s in "\\PC{0,12}|[=+@\\t\\r\\-\",\\n ].{0,8}") {
        let line = format!("{}\n", csv_field(&s));
        let recs = parse(&line);
        prop_assert_eq!(recs.len(), 1);
        prop_assert_eq!(recs[0].len(), 1);
        prop_assert_eq!(&recs[0][0], &expect(&s));
        prop_assert!(!recs[0][0].starts_with(TRIGGERS), "formula trigger survives: {:?}", recs[0][0]);
    }

    #[test]
    fn an_export_keeps_its_shape(names in proptest::collection::vec("[=+@a-z,\"\\n\\r\\t\\- ]{0,10}", 1..20),
                                 tags in proptest::collection::vec("[a-z\\-=]{1,6}", 0..3)) {
        let rows: Vec<TxRow> = names.iter().map(|n| TxRow {
            tx_id: "tx_1".into(), payee_name: Some(n.clone()), payer_wallet_name: n.clone(),
            tags: tags.clone(), amount_display: "0.1 ETH".into(), ..Default::default()
        }).collect();
        let text = csv(&rows);
        let recs = parse(&text);
        let cols = CSV_HEADER.split(',').count();
        prop_assert_eq!(recs.len(), rows.len() + 1);
        prop_assert!(recs.iter().all(|r| r.len() == cols));
        for (r, n) in recs[1..].iter().zip(&names) {
            prop_assert_eq!(&r[8], &expect(n));
            prop_assert_eq!(&r[10], &expect(&tags.join("|")));
            prop_assert!(r.iter().all(|f| !f.starts_with(TRIGGERS)));
        }
    }
}
