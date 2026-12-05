//! Public market reference prices for display. Execution quotes live in rates.rs.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use alloy_primitives::{U256, U512};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::tor;
use crate::input::{fmt_units, units};
use crate::rates::{RateError, lookup, parse_amount, rfc3339};
use crate::tokens::{SEPOLIA, Token};

const URL: &str = "https://api.kraken.com/0/public/Ticker?pair=ETHUSD,USDCUSD,USDTUSD";
const TTL: Duration = Duration::from_secs(15);
const BODY_LIMIT: u64 = 16 * 1024;
const DECIMALS: u8 = 18;

struct Prices {
    eth: u128,
    usdc: u128,
    usdt: u128,
}

impl Prices {
    fn parse(body: &[u8]) -> Result<Self> {
        let data: Value = serde_json::from_slice(body)?;
        ensure!(
            data["error"].as_array().is_some_and(Vec::is_empty),
            "ticker request failed"
        );
        let midpoint = |pair: &str| -> Result<u128> {
            let tick = &data["result"][pair];
            let price = |side: &str| -> Result<u128> {
                let raw = tick[side][0].as_str().context("missing ticker price")?;
                units(raw, DECIMALS)?
                    .try_into()
                    .context("ticker price is too large")
            };
            let ask = price("a")?;
            let bid = price("b")?;
            ensure!(bid > 0 && ask >= bid, "invalid bid or ask");
            Ok(bid + (ask - bid) / 2)
        };
        Ok(Self {
            eth: midpoint("XETHZUSD")?,
            usdc: midpoint("USDCUSD")?,
            usdt: midpoint("USDTZUSD")?,
        })
    }

    fn price(&self, token: &Token) -> U512 {
        U512::from(match token.symbol {
            "ETH" => self.eth,
            "USDC" => self.usdc,
            "USDT" => self.usdt,
            _ => unreachable!("market asset must have a ticker"),
        })
    }
}

fn fetch(proxy: Option<&str>) -> Result<Prices> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "--disable",
        "--fail",
        "--silent",
        "--max-time",
        "8",
        "--proto",
        "=https",
    ]);
    if let Some(proxy) = proxy {
        cmd.args(["--proxy", proxy, "--noproxy", ""]);
    } else {
        cmd.args(["--noproxy", "*"]);
    }
    let mut child = cmd
        .arg(URL)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("running curl")?;
    let mut body = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut body);
    if !matches!(read, Ok(size) if size as u64 <= BODY_LIMIT) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    ensure!(read? as u64 <= BODY_LIMIT, "ticker response is too large");
    ensure!(status.success(), "ticker request failed");
    Prices::parse(&body)
}

struct Snapshot {
    proxy: Option<String>,
    prices: Prices,
    fetched: Instant,
    fetched_at: u64,
}

impl Snapshot {
    fn is_current(&self, proxy: Option<&str>, now: Instant) -> bool {
        self.proxy.as_deref() == proxy && now.saturating_duration_since(self.fetched) < TTL
    }
}

static CACHE: Mutex<Option<Snapshot>> = Mutex::new(None);

pub(super) fn reference(base: &str, quote: &str, amount: Option<&str>) -> Result<Value, RateError> {
    let base = lookup(&SEPOLIA, base)?;
    let quote = lookup(&SEPOLIA, quote)?;
    if base.symbol == quote.symbol {
        return Err(RateError::BadRequest(format!(
            "base and quote are both {}",
            base.symbol
        )));
    }
    let amount = match amount {
        Some(amount) => parse_amount(amount, base)?,
        None => U256::from(base.default_amount),
    };
    let proxy = tor::proxy_for(URL);
    let mut cache = CACHE.lock().unwrap_or_else(|err| err.into_inner());
    if !cache
        .as_ref()
        .is_some_and(|entry| entry.is_current(proxy.as_deref(), Instant::now()))
    {
        let prices = fetch(proxy.as_deref()).map_err(|_| {
            let via = if proxy.is_some() { " over Tor" } else { "" };
            RateError::Refused(format!(
                "Market rate unavailable. Could not read Kraken tickers{via}."
            ))
        })?;
        *cache = Some(Snapshot {
            proxy,
            prices,
            fetched: Instant::now(),
            fetched_at: crate::store::now(),
        });
    }
    let snapshot = cache.as_ref().expect("market cache populated");
    estimate(snapshot, base, quote, amount)
}

fn estimate(
    snapshot: &Snapshot,
    base: &Token,
    quote: &Token,
    amount: U256,
) -> Result<Value, RateError> {
    let numerator = snapshot.prices.price(base);
    let denominator = snapshot.prices.price(quote);
    let out_scale = U512::from(10u64.pow(u32::from(DECIMALS - base.decimals)));
    let out = U512::from(amount) * out_scale * numerator / denominator;
    let rate = U512::from(10u64.pow(u32::from(DECIMALS))) * numerator / denominator;
    let decimal = |value: U512| -> Result<String, RateError> {
        let limbs = value.as_limbs();
        if limbs[4..].iter().any(|&limb| limb != 0) {
            return Err(RateError::Refused("Market estimate is too large.".into()));
        }
        let value = U256::from_limbs([limbs[0], limbs[1], limbs[2], limbs[3]]);
        Ok(fmt_units(value, usize::from(DECIMALS)))
    };
    Ok(json!({
        "base": base.symbol, "quote": quote.symbol,
        "amount_in": fmt_units(amount, usize::from(base.decimals)),
        "amount_out": decimal(out)?, "effective_rate": decimal(rate)?,
        "rate_kind": "market_reference", "source": "kraken",
        "route": null, "fee_tier": null, "chain_id": null,
        "fetched_at": rfc3339(snapshot.fetched_at),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = br#"{
        "error": [], "result": {
            "XETHZUSD": {"a":["2001"],"b":["1999"]},
            "USDCUSD": {"a":["1.01"],"b":["0.99"]},
            "USDTZUSD": {"a":["0.81"],"b":["0.79"]}
        }
    }"#;

    // regression: policy engine D247
    #[test]
    fn market_estimates_use_the_requested_assets_in_both_directions() {
        let snapshot = Snapshot {
            proxy: None,
            prices: Prices::parse(FIXTURE).unwrap(),
            fetched: Instant::now(),
            fetched_at: 0,
        };
        for (base, quote, amount, expected) in [
            ("ETH", "USDC", "0.125", "250"),
            ("USDC", "ETH", "2.5", "0.00125"),
            ("ETH", "USDT", "0.125", "312.5"),
            ("USDT", "ETH", "2.5", "0.001"),
            ("USDT", "USDC", "2.5", "2"),
            ("USDC", "USDT", "2.5", "3.125"),
        ] {
            let base = lookup(&SEPOLIA, base).unwrap();
            let quote = lookup(&SEPOLIA, quote).unwrap();
            let data =
                estimate(&snapshot, base, quote, parse_amount(amount, base).unwrap()).unwrap();
            assert_eq!(data["amount_in"], amount);
            assert_eq!(data["amount_out"], expected);
            assert_eq!(data["rate_kind"], "market_reference");
            assert_eq!(data["source"], "kraken");
            assert!(data["chain_id"].is_null());
        }
    }

    #[test]
    fn rejects_malformed_or_unusable_tickers() {
        for body in [
            "{}".to_owned(),
            "{broken".to_owned(),
            String::from_utf8_lossy(FIXTURE).replace("[]", r#"["provider unavailable"]"#),
            String::from_utf8_lossy(FIXTURE).replace("USDCUSD", "unexpected"),
            String::from_utf8_lossy(FIXTURE).replace("0.79", "0"),
            String::from_utf8_lossy(FIXTURE).replace("1999", "3000"),
        ] {
            assert!(Prices::parse(body.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn expires_prices_and_keeps_routes_separate() {
        let now = Instant::now();
        let snapshot = Snapshot {
            proxy: None,
            prices: Prices::parse(FIXTURE).unwrap(),
            fetched: now,
            fetched_at: 0,
        };
        assert!(snapshot.is_current(None, now + Duration::from_secs(14)));
        assert!(!snapshot.is_current(None, now + TTL));
        assert!(!snapshot.is_current(Some("socks5h://127.0.0.1:9050"), now));
    }

    #[test]
    #[ignore = "live Kraken ticker request"]
    fn kraken_live_tickers() {
        let prices = fetch(None).unwrap();
        assert!(prices.eth > 0 && prices.usdc > 0 && prices.usdt > 0);
    }
}
