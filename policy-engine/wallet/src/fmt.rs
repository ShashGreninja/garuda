//! How amounts and addresses are drawn. Values stay exact everywhere else (the model's
//! context, the engine's data); these only shorten what the chat and the panel show. The
//! approval card never uses them: it shows exact amounts and full addresses.

/// Decimals shown for an ETH amount outside the approval card.
pub const DECIMALS: u32 = 6;

/// An exact decimal ETH string, rounded half-up to `DECIMALS` places with trailing zeros
/// trimmed. A value that isn't zero but rounds to zero shows as `<0.000001`. Anything that is
/// not a plain decimal comes back unchanged. No floating point: `0.1 + 0.2` stays exact.
pub fn eth(exact: &str) -> String {
    let s = exact.trim();
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let numeric = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !numeric(int) || !numeric(frac) {
        return exact.to_string();
    }
    let Ok(whole) = (if int.is_empty() {
        Ok(0)
    } else {
        int.parse::<u128>()
    }) else {
        return exact.to_string();
    };
    let places = DECIMALS as usize;
    let kept = format!("{frac:0<places$}");
    let (head, rest) = kept.split_at(places);
    let up = rest.as_bytes().first().is_some_and(|d| *d >= b'5');
    let scale = 10u128.pow(DECIMALS);
    let Some(scaled) = whole
        .checked_mul(scale)
        .and_then(|w| w.checked_add(head.parse::<u128>().unwrap_or(0) + u128::from(up)))
    else {
        return exact.to_string();
    };
    let sign = if neg { "-" } else { "" };
    if scaled == 0 {
        let nonzero = frac.bytes().any(|b| b != b'0');
        return match (nonzero, neg) {
            (false, _) => "0".into(),
            (true, false) => format!("<0.{:0>places$}", 1),
            (true, true) => format!(">-0.{:0>places$}", 1),
        };
    }
    let f = format!("{:0places$}", scaled % scale);
    let f = f.trim_end_matches('0');
    if f.is_empty() {
        format!("{sign}{}", scaled / scale)
    } else {
        format!("{sign}{}.{f}", scaled / scale)
    }
}

/// Wei (or any value scaled by 1e18) as an exact decimal ETH string.
pub fn wei_to_eth(wei: i128) -> String {
    let sign = if wei < 0 { "-" } else { "" };
    let w = wei.unsigned_abs();
    let frac = format!("{:018}", w % 1_000_000_000_000_000_000);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}{}", w / 1_000_000_000_000_000_000)
    } else {
        format!("{sign}{}.{frac}", w / 1_000_000_000_000_000_000)
    }
}

/// Wei as gwei, rounded like `eth` (`1.5` for 1.5 gwei).
pub fn gwei(wei: i128) -> String {
    eth(&wei_to_eth(wei.saturating_mul(1_000_000_000)))
}

/// Two exact ETH strings added exactly, or None when either isn't a plain decimal.
pub fn add_eth(a: &str, b: &str) -> Option<String> {
    let (a, b) = (crate::pipeline::decimal(a)?, crate::pipeline::decimal(b)?);
    Some(wei_to_eth(a.checked_add(b)?))
}

/// `"<amount> ETH"` text (the engine's `amountDisplay`) with the amount rounded by `eth`.
pub fn eth_text(text: &str) -> String {
    match text.strip_suffix(" ETH") {
        Some(n) => format!("{} ETH", eth(n)),
        None => text.to_string(),
    }
}

/// `0xC511…37f7`: the first 6 and last 4 characters of anything longer than 12.
pub fn short_addr(addr: &str) -> String {
    if addr.len() > 12 && addr.is_ascii() {
        format!("{}…{}", &addr[..6], &addr[addr.len() - 4..])
    } else {
        addr.to_string()
    }
}

/// The full addresses and tx hashes in `text` (`0x` and exactly 40 or 64 hex digits, not
/// part of a longer word), as slices of it.
pub fn ids(text: &str) -> impl Iterator<Item = &str> {
    let b = text.as_bytes();
    let hex = |i: usize| b.get(i).is_some_and(u8::is_ascii_hexdigit);
    let word = |i: usize| b.get(i).is_some_and(u8::is_ascii_alphanumeric);
    text.match_indices("0x").filter_map(move |(i, _)| {
        if i > 0 && word(i - 1) {
            return None;
        }
        let n = (i + 2..).take_while(|&k| hex(k)).count();
        (matches!(n, 40 | 64) && !word(i + 2 + n)).then(|| &text[i..i + 2 + n])
    })
}

/// `text` with every full address and tx hash in it shortened by `short_addr`. Popups never
/// use it: the approval card and the confirms show addresses in full.
pub fn shorten_all(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for a in ids(text) {
        let i = a.as_ptr() as usize - text.as_ptr() as usize;
        out.push_str(&text[at..i]);
        out.push_str(&short_addr(a));
        at = i + a.len();
    }
    out.push_str(&text[at..]);
    out
}

/// Truncate only the visible fraction. The caller keeps the original for inspection.
pub fn truncate_decimal(exact: &str, places: usize) -> String {
    let Some((whole, fractional)) = exact.split_once('.') else {
        return exact.to_string();
    };
    if whole.is_empty()
        || !whole
            .trim_start_matches('-')
            .bytes()
            .all(|c| c.is_ascii_digit())
        || !fractional.bytes().all(|c| c.is_ascii_digit())
    {
        return exact.to_string();
    }
    let visible = fractional
        .get(..places)
        .unwrap_or(fractional)
        .trim_end_matches('0');
    if visible.is_empty() {
        if (whole == "0" || whole == "-0") && fractional.bytes().any(|b| b != b'0') {
            let unit = format!("0.{:0>places$}", 1);
            return if whole == "-0" {
                format!(">-{unit}")
            } else {
                format!("<{unit}")
            };
        }
        return whole.to_string();
    }
    format!("{whole}.{visible}")
}

/// Percentage and breach status are derived from the engine's already-resolved amounts.
pub fn cap_percent(amount: &str, cap: Option<&str>) -> (String, bool) {
    let Some(cap) = cap else {
        return ("No limit".into(), false);
    };
    let (Some(amount), Some(cap)) = (
        crate::pipeline::decimal(amount),
        crate::pipeline::decimal(cap),
    ) else {
        return ("—".into(), false);
    };
    if amount < 0 || cap < 0 {
        return ("—".into(), false);
    }
    if cap == 0 {
        return (
            if amount > 0 { "Over zero limit" } else { "0%" }.into(),
            amount > 0,
        );
    }
    let pct = (amount as f64 / cap as f64) * 100.0;
    let shown = if amount > cap && pct < 100.05 {
        ">100%".into()
    } else if amount < cap && pct >= 99.95 {
        "<100%".into()
    } else {
        let shown = format!("{pct:.1}");
        format!("{}%", shown.strip_suffix(".0").unwrap_or(&shown))
    };
    (shown, amount > cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_address_and_hash_in_a_text_is_shortened() {
        let a = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let hash = format!("0x{}", "ab".repeat(32));
        let text = format!("{a} is already saved as \"vinay\"; tx {hash} (to {a}).");
        assert_eq!(ids(&text).collect::<Vec<_>>(), [a, hash.as_str(), a]);
        assert_eq!(
            shorten_all(&text),
            "0x7099…79C8 is already saved as \"vinay\"; tx 0xabab…abab (to 0x7099…79C8)."
        );
        assert_eq!(shorten_all("pay vinay 0.01"), "pay vinay 0.01");
        assert_eq!(
            shorten_all(&format!("{a}1")),
            format!("{a}1"),
            "41 digits: neither"
        );
        assert_eq!(
            shorten_all(&format!("x{a}")),
            format!("x{a}"),
            "inside a word"
        );
    }

    #[test]
    fn eth_rounds_for_display_only() {
        for (exact, shown) in [
            ("1", "1"),
            ("0.01", "0.01"),
            ("0.0100004", "0.01"),
            ("0.0100005", "0.010001"),
            ("1.9999996", "2"),
            ("0.123456789123456789", "0.123457"),
            ("0.000000000000000001", "<0.000001"),
            ("0.0000000", "0"),
            ("-0.5000004", "-0.5"),
            ("-0.0000001", ">-0.000001"),
            ("12345678.000000", "12345678"),
            (".5", "0.5"),
            ("none", "none"),
            ("", ""),
            ("1e18", "1e18"),
        ] {
            assert_eq!(eth(exact), shown, "{exact}");
        }
        assert_eq!(eth_text("0.0100004 ETH"), "0.01 ETH");
        assert_eq!(add_eth("0.5", "0.000021").as_deref(), Some("0.500021"));
        assert_eq!(add_eth("0.1", "0.2").as_deref(), Some("0.3"));
        assert_eq!(add_eth("1", "x"), None);
        assert_eq!(wei_to_eth(1), "0.000000000000000001");
        assert_eq!(gwei(1_500_000_000), "1.5");
        assert_eq!(gwei(1_234), "0.000001");
        assert_eq!(eth_text("pending"), "pending");
    }

    #[test]
    fn addresses_are_shortened() {
        assert_eq!(
            short_addr("0xC51133c1b3fB0B2c2a1e6d5e3E6f2B6C1A2B37f7"),
            "0xC511…37f7"
        );
        assert_eq!(short_addr("vinay.eth"), "vinay.eth");
    }
}
