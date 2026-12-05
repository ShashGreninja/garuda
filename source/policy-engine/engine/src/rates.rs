//! Rates from Uniswap V3's QuoterV2 on Sepolia, read with `cast call` (an `eth_call`: nothing
//! is signed or sent). The `rate` read intent answers from here, and a later swap prices from
//! the same code.
//!
//! What a rate is: an **effective** rate, the output of quoting a fixed input through the
//! pool. It includes the pool fee and the price impact of that size, so on a thin testnet
//! pool it can sit far from any "spot" price. It is indicative and never a market price.
//!
//! Rounding: every amount is an exact atomic `U256`. The effective rate is
//! `out * 10^din * 10^18 / (in * 10^dout)`, computed in `U512` integers and **truncated toward
//! zero** to 18 fractional digits. No floats.
//!
//! Which pool: per fee tier the pool must exist (`getPool`) and hold liquidity. The tier with
//! the most liquidity wins, not the best output, because on skewed testnet pools "best
//! output" picks the most mispriced one. If any other liquid tier's quote differs from the
//! winner's by more than [`MAX_TIER_SPREAD_BPS`] the quote is refused. A quoter revert at a
//! tier means "no usable pool there", never a hard error.
//!
//! Freshness: reads (`fresh = false`) may be served from a short cache. A swap must call with
//! `fresh = true`, which neither reads nor writes the cache, and then check the quote with
//! [`require_age`]. Errors are never cached.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use alloy_primitives::{Address, U256, U512};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use crate::batch::mandate::fmt_day;
use crate::cast;
use crate::input::{eth, fmt_units};
use crate::tokens::{self, Token, Venue};
use crate::types::Network;

/// Uniswap V3 fee tiers, in hundredths of a basis point (500 = 0.05%).
const FEE_TIERS: [u32; 4] = [100, 500, 3_000, 10_000];
/// Largest gap, in basis points of the winning tier's output, between it and any other
/// liquid tier before the quote is refused (5%). Healthy Sepolia ETH/USDC sits near 1.2%.
pub const MAX_TIER_SPREAD_BPS: u64 = 500;
/// How long a read may be served from the cache, in seconds.
pub const CACHE_TTL: u64 = 15;
/// The oldest a quote may be when a swap acts on it, in seconds.
pub const MAX_SWAP_QUOTE_AGE: u64 = 5;
/// Cached quotes kept at most; a request names the amount, so the key space is open.
const CACHE_MAX: usize = 64;
const RATE_DECIMALS: usize = 18;

/// Why a rate wasn't produced. The daemon maps each to its result code.
#[derive(Debug, PartialEq)]
pub enum RateError {
    /// `unsupported`: an unpinned asset or a network without rates.
    Unsupported(String),
    /// `bad_request`: a request that can't be quoted as written.
    BadRequest(String),
    /// `refused`: no usable pool, an RPC failure, or a stale quote.
    Refused(String),
    /// `refused`: the pools disagree, with individual quotes for display.
    Disagreement { message: String, data: Value },
}

impl RateError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "unsupported",
            Self::BadRequest(_) => "bad_request",
            Self::Refused(_) | Self::Disagreement { .. } => "refused",
        }
    }

    pub fn into_data(self) -> Value {
        match self {
            Self::Disagreement { data, .. } => data,
            _ => json!({"intent": "rate"}),
        }
    }
}

impl std::fmt::Display for RateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unsupported(m)
        | Self::BadRequest(m)
        | Self::Refused(m)
        | Self::Disagreement { message: m, .. }) = self;
        f.write_str(m)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rate {
    pub base: &'static str,
    pub quote: &'static str,
    /// Atomic units of `base` quoted, and of `quote` received.
    pub amount_in: U256,
    pub amount_out: U256,
    pub in_decimals: u8,
    pub out_decimals: u8,
    /// `quote` per `base`, in human units, truncated to 18 fractional digits.
    pub effective_rate: String,
    pub fee_tier: u32,
    pub chain_id: u64,
    /// Unix seconds when the chain was read.
    pub fetched_at: u64,
}

impl Rate {
    /// The `data` of a `rate` answer (reference/PIPELINE-OUTPUT.md).
    pub fn json(&self) -> Value {
        json!({
            "base": self.base,
            "quote": self.quote,
            "amount_in": fmt_units(self.amount_in, usize::from(self.in_decimals)),
            "amount_out": fmt_units(self.amount_out, usize::from(self.out_decimals)),
            "effective_rate": self.effective_rate,
            "source": "uniswap-v3-quoter",
            "route": "direct",
            "fee_tier": self.fee_tier,
            "chain_id": self.chain_id,
            "fetched_at": rfc3339(self.fetched_at),
        })
    }
}

/// What a quote needs from the chain, so the logic around it is testable without one.
pub trait Chain: Sync {
    /// The pool for the pair at `fee`, or `None` when none exists.
    fn pool(&self, a: Address, b: Address, fee: u32) -> Result<Option<Address>>;
    fn liquidity(&self, pool: Address) -> Result<u128>;
    /// QuoterV2 `quoteExactInputSingle`. `None` when the quoter reverts (no usable pool).
    fn quote(
        &self,
        token_in: Address,
        token_out: Address,
        amount_in: U256,
        fee: u32,
    ) -> Result<Option<U256>>;
}

struct CastChain<'a> {
    net: &'a Network,
    venue: &'static Venue,
}

/// The first value `cast call` prints: a tuple comes one value per line, and a number may
/// be followed by a scientific-notation hint (`301238538 [3.012e8]`).
fn first_value(out: &str) -> Result<&str> {
    out.lines()
        .next()
        .and_then(|l| l.split_whitespace().next())
        .ok_or_else(|| anyhow!("cast call printed nothing"))
}

impl Chain for CastChain<'_> {
    fn pool(&self, a: Address, b: Address, fee: u32) -> Result<Option<Address>> {
        let out = cast::call(
            self.net,
            &self.venue.factory.to_string(),
            "getPool(address,address,uint24)(address)",
            &[&a.to_string(), &b.to_string(), &fee.to_string()],
        )?;
        let text = first_value(&out)?;
        let pool: Address = text
            .parse()
            .with_context(|| format!("getPool returned {text:?}, not an address"))?;
        Ok((!pool.is_zero()).then_some(pool))
    }

    fn liquidity(&self, pool: Address) -> Result<u128> {
        let out = cast::call(self.net, &pool.to_string(), "liquidity()(uint128)", &[])?;
        let text = first_value(&out)?;
        text.parse()
            .with_context(|| format!("liquidity returned {text:?}, not a whole number"))
    }

    fn quote(
        &self,
        token_in: Address,
        token_out: Address,
        amount_in: U256,
        fee: u32,
    ) -> Result<Option<U256>> {
        let params = format!("({token_in},{token_out},{amount_in},{fee},0)");
        let sig = "quoteExactInputSingle((address,address,uint256,uint24,uint160))(uint256,uint160,uint32,uint256)";
        match cast::call(self.net, &self.venue.quoter.to_string(), sig, &[&params]) {
            Ok(out) => {
                let text = first_value(&out)?;
                U256::from_str_radix(text, 10)
                    .with_context(|| format!("the quoter returned {text:?}, not a whole number"))
                    .map(Some)
            }
            Err(e) if cast::is_revert(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Tier {
    fee: u32,
    liquidity: u128,
    out: U256,
}

/// One tier's usable quote, or `None` when the pool is missing, empty or reverts.
fn tier(chain: &dyn Chain, a: Address, b: Address, amount: U256, fee: u32) -> Result<Option<Tier>> {
    let Some(pool) = chain.pool(a, b, fee)? else {
        return Ok(None);
    };
    let liquidity = chain.liquidity(pool)?;
    if liquidity == 0 {
        return Ok(None);
    }
    Ok(chain
        .quote(a, b, amount, fee)?
        .filter(|out| !out.is_zero())
        .map(|out| Tier {
            fee,
            liquidity,
            out,
        }))
}

/// Every fee tier at once (one thread, so a few `cast` calls, each). Any chain error fails
/// the whole quote: a partial view could hide a skewed tier.
fn tiers(chain: &dyn Chain, a: Address, b: Address, amount: U256) -> Result<Vec<Tier>> {
    std::thread::scope(|s| {
        let handles: Vec<_> = FEE_TIERS
            .iter()
            .map(|&fee| s.spawn(move || tier(chain, a, b, amount, fee)))
            .collect();
        let mut found = Vec::new();
        for h in handles {
            let t = h.join().map_err(|_| anyhow!("a quote thread panicked"))??;
            found.extend(t);
        }
        Ok(found)
    })
}

/// "1.25%" from basis points.
fn pct(bps: u64) -> String {
    format!("{}.{:02}%", bps / 100, bps % 100)
}

/// The most liquid tier, unless another liquid tier's output is too far from it.
fn choose(
    mut found: Vec<Tier>,
    base: &Token,
    quote: &Token,
    amount_in: U256,
) -> Result<Tier, RateError> {
    let pair = format!("{}/{}", base.symbol, quote.symbol);
    found.sort_by(|x, y| y.liquidity.cmp(&x.liquidity).then(x.fee.cmp(&y.fee)));
    let Some(&best) = found.first() else {
        return Err(RateError::Refused(format!(
            "no pool with liquidity for {pair} on this network, so there is no rate"
        )));
    };
    for t in &found[1..] {
        let diff = if t.out > best.out {
            t.out - best.out
        } else {
            best.out - t.out
        };
        let bps = (U512::from(diff) * U512::from(10_000u32) / U512::from(best.out))
            .saturating_to::<u64>();
        if bps > MAX_TIER_SPREAD_BPS {
            let message = format!(
                "The {pair} pools disagree by {} ({} and {} fee tiers), above the {} limit. The price can't be trusted.",
                pct(bps),
                pct(u64::from(best.fee) / 100),
                pct(u64::from(t.fee) / 100),
                pct(MAX_TIER_SPREAD_BPS)
            );
            let pool_quotes: Vec<_> = found
                .iter()
                .map(|pool| {
                    json!({
                        "fee_tier": pool.fee,
                        "amount_out": fmt_units(pool.out, usize::from(quote.decimals)),
                        "effective_rate": effective_rate(amount_in, base.decimals, pool.out, quote.decimals).ok(),
                    })
                })
                .collect();
            return Err(RateError::Disagreement {
                message,
                data: json!({
                    "intent": "rate",
                    "base": base.symbol,
                    "quote": quote.symbol,
                    "amount_in": fmt_units(amount_in, usize::from(base.decimals)),
                    "pool_quotes": pool_quotes,
                }),
            });
        }
    }
    Ok(best)
}

/// `out / in` in human units, 18 fractional digits, truncated toward zero.
fn effective_rate(
    amount_in: U256,
    in_decimals: u8,
    amount_out: U256,
    out_decimals: u8,
) -> Result<String, RateError> {
    let ten = U512::from(10u8);
    let top = U512::from(amount_out)
        * ten.pow(U512::from(in_decimals))
        * ten.pow(U512::from(RATE_DECIMALS as u64));
    let bottom = U512::from(amount_in) * ten.pow(U512::from(out_decimals));
    let rate = top / bottom;
    let l = rate.as_limbs();
    if l[4..].iter().any(|&w| w != 0) {
        return Err(RateError::Refused(
            "the rate doesn't fit in 256 bits".into(),
        ));
    }
    Ok(fmt_units(
        U256::from_limbs([l[0], l[1], l[2], l[3]]),
        RATE_DECIMALS,
    ))
}

/// `s` (a decimal amount of `token`) in its smallest unit. More decimals than the token has
/// is refused, not rounded.
pub(crate) fn parse_amount(s: &str, token: &Token) -> Result<U256, RateError> {
    let bad = |e: anyhow::Error| RateError::BadRequest(format!("amount: {e:#}"));
    let wei = eth(s).map_err(bad)?;
    let scale = U256::from(10u8).pow(U256::from(18 - token.decimals));
    let (units, rest) = wei.div_rem(scale);
    if !rest.is_zero() {
        return Err(RateError::BadRequest(format!(
            "amount: {s:?} has more than {} decimals, which {} doesn't have",
            token.decimals, token.symbol
        )));
    }
    Ok(units)
}

/// The token for `symbol`, or why rates for it are unsupported.
pub(crate) fn lookup<'v>(venue: &'v Venue, symbol: &str) -> Result<&'v Token, RateError> {
    venue.token(symbol).ok_or_else(|| {
        RateError::Unsupported(format!(
            "{symbol} isn't a pinned asset on {}; rates cover {}",
            venue.network,
            venue.symbols()
        ))
    })
}

type Key = (u64, &'static str, &'static str, U256);

/// Recent quotes for `rate` reads. The daemon answers reads on several threads, so it is
/// behind a `Mutex`.
#[derive(Default)]
pub struct Cache(Mutex<HashMap<Key, Rate>>);

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Rate>> {
        // A panic while the lock was held leaves a map that is still valid.
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, key: &Key, now: u64) -> Option<Rate> {
        let map = self.lock();
        map.get(key)
            .filter(|r| now.saturating_sub(r.fetched_at) <= CACHE_TTL)
            .cloned()
    }

    fn put(&self, key: Key, rate: Rate, now: u64) {
        let mut map = self.lock();
        if map.len() >= CACHE_MAX {
            map.retain(|_, r| now.saturating_sub(r.fetched_at) <= CACHE_TTL);
            if map.len() >= CACHE_MAX {
                map.clear();
            }
        }
        map.insert(key, rate);
    }
}

static CACHE: LazyLock<Cache> = LazyLock::new(Cache::default);

/// A rate for `base` in `quote` on `net`. `amount` (human units of `base`) defaults to the
/// token's fixed quote size.
///
/// `fresh = false` is for planning and display and may return a cached quote. A swap passes
/// `fresh = true` (never reads or writes the cache) and then calls [`require_age`].
pub fn quote(
    net: &Network,
    base: &str,
    quote: &str,
    amount: Option<&str>,
    fresh: bool,
) -> Result<Rate, RateError> {
    let venue = tokens::venue(net.chain_id).ok_or_else(|| {
        RateError::Unsupported(format!(
            "rates are only available on sepolia, not {}",
            net.name
        ))
    })?;
    quote_with(
        &CastChain { net, venue },
        venue,
        &CACHE,
        (base, quote, amount),
        fresh,
        &crate::store::now,
    )
}

fn quote_with(
    chain: &dyn Chain,
    venue: &'static Venue,
    cache: &Cache,
    (base, quote, amount): (&str, &str, Option<&str>),
    fresh: bool,
    clock: &dyn Fn() -> u64,
) -> Result<Rate, RateError> {
    let (b, q) = (lookup(venue, base)?, lookup(venue, quote)?);
    if b.symbol == q.symbol {
        return Err(RateError::BadRequest(format!(
            "base and quote are both {}",
            b.symbol
        )));
    }
    let amount_in = match amount {
        Some(s) => parse_amount(s, b)?,
        None => U256::from(b.default_amount),
    };
    let key: Key = (venue.chain_id, b.symbol, q.symbol, amount_in);
    if !fresh && let Some(hit) = cache.get(&key, clock()) {
        return Ok(hit);
    }

    let pair = format!("{}/{}", b.symbol, q.symbol);
    let found = tiers(chain, b.address, q.address, amount_in)
        .map_err(|e| RateError::Refused(format!("reading the {pair} pools failed: {e:#}")))?;
    let won = choose(found, b, q, amount_in)?;
    let rate = Rate {
        base: b.symbol,
        quote: q.symbol,
        amount_in,
        amount_out: won.out,
        in_decimals: b.decimals,
        out_decimals: q.decimals,
        effective_rate: effective_rate(amount_in, b.decimals, won.out, q.decimals)?,
        fee_tier: won.fee,
        chain_id: venue.chain_id,
        fetched_at: clock(),
    };
    if !fresh {
        cache.put(key, rate.clone(), clock());
    }
    Ok(rate)
}

/// Refuses a quote older than `max_age` seconds at `now`. A swap calls this with
/// [`MAX_SWAP_QUOTE_AGE`] on a `fresh` quote, so an old price is rejected and not only
/// uncached.
pub fn require_age(rate: &Rate, max_age: u64, now: u64) -> Result<(), RateError> {
    let age = now.saturating_sub(rate.fetched_at);
    if age > max_age {
        return Err(RateError::Refused(format!(
            "the {}/{} quote is {age} s old, over the {max_age} s allowed",
            rate.base, rate.quote
        )));
    }
    Ok(())
}

/// `2026-11-18T09:30:00Z` from unix seconds.
pub(crate) fn rfc3339(secs: u64) -> String {
    let day = fmt_day((secs / 86_400) as i64);
    let t = secs % 86_400;
    format!(
        "{day}T{:02}:{:02}:{:02}Z",
        t / 3_600,
        t % 3_600 / 60,
        t % 60
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    /// A fake chain. Each entry is `(fee, pool)`: `None` has no pool; `Some((liquidity, out))`
    /// has one, whose quote is `out` (`None` = the quoter reverts).
    type Pool = Option<(u128, Option<u64>)>;

    struct Fake {
        tiers: Vec<(u32, Pool)>,
        quotes: AtomicUsize,
        down: AtomicBool,
    }

    impl Fake {
        fn new(tiers: Vec<(u32, Pool)>) -> Self {
            Fake {
                tiers,
                quotes: AtomicUsize::new(0),
                down: AtomicBool::new(false),
            }
        }
        fn at(&self, fee: u32) -> &Option<(u128, Option<u64>)> {
            &self.tiers.iter().find(|t| t.0 == fee).unwrap().1
        }
    }

    impl Chain for Fake {
        fn pool(&self, _: Address, _: Address, fee: u32) -> Result<Option<Address>> {
            if self.down.load(Ordering::SeqCst) {
                return Err(anyhow!("rpc down"));
            }
            // The pool's address encodes its fee so `liquidity` can find it again.
            Ok(self.at(fee).as_ref().map(|_| {
                let mut a = [0u8; 20];
                a[16..].copy_from_slice(&fee.to_be_bytes());
                Address::from(a)
            }))
        }
        fn liquidity(&self, pool: Address) -> Result<u128> {
            let fee = u32::from_be_bytes(pool.0[16..].try_into().unwrap());
            Ok(self.at(fee).unwrap().0)
        }
        fn quote(&self, _: Address, _: Address, _: U256, fee: u32) -> Result<Option<U256>> {
            self.quotes.fetch_add(1, Ordering::SeqCst);
            Ok(self.at(fee).unwrap().1.map(U256::from))
        }
    }

    const NO_POOL: Option<(u128, Option<u64>)> = None;

    /// Healthy ETH/USDC as measured on Sepolia for 0.01 ETH.
    fn healthy() -> Fake {
        Fake::new(vec![
            (100, NO_POOL),
            (500, Some((16_282_785, Some(301_238_538)))),
            (3_000, Some((12_257_811, Some(303_211_067)))),
            (10_000, Some((476_468_738, Some(299_463_242)))),
        ])
    }

    fn run(
        chain: &Fake,
        cache: &Cache,
        pair: (&str, &str, Option<&str>),
        fresh: bool,
        now: u64,
    ) -> Result<Rate, RateError> {
        quote_with(chain, &tokens::SEPOLIA, cache, pair, fresh, &|| now)
    }

    #[test]
    fn effective_rate_scales_by_decimals_and_truncates() {
        // 0.01 ETH -> 301.238538 USDC is 30123.8538 USDC per ETH.
        let r = effective_rate(
            U256::from(10u64).pow(U256::from(16)),
            18,
            U256::from(301_238_538u64),
            6,
        );
        assert_eq!(r.unwrap(), "30123.8538");
        // 10 USDC -> 0.0033 ETH is 0.00033 ETH per USDC.
        let r = effective_rate(
            U256::from(10_000_000u64),
            6,
            U256::from(3_300_000_000_000_000u64),
            18,
        );
        assert_eq!(r.unwrap(), "0.00033");
        // Truncated, never rounded up: 1/3 is 0.333... with the last digit 3, not 4.
        let r = effective_rate(U256::from(3u8), 6, U256::from(1u8), 6);
        assert_eq!(r.unwrap(), "0.333333333333333333");
        let r = effective_rate(U256::from(3u8), 6, U256::from(2u8), 6);
        assert_eq!(r.unwrap(), "0.666666666666666666");
    }

    #[test]
    fn amounts_use_the_tokens_decimals() {
        let usdc = tokens::SEPOLIA.token("USDC").unwrap();
        let eth_t = tokens::SEPOLIA.token("ETH").unwrap();
        assert_eq!(
            parse_amount("10.5", usdc).unwrap(),
            U256::from(10_500_000u64)
        );
        assert_eq!(
            parse_amount("0.01", eth_t).unwrap(),
            U256::from(10u64).pow(U256::from(16))
        );
        let e = parse_amount("1.0000001", usdc).unwrap_err();
        assert!(matches!(e, RateError::BadRequest(m) if m.contains("more than 6 decimals")));
        assert!(parse_amount("0", usdc).is_err());
        assert!(parse_amount("-1", usdc).is_err());
    }

    #[test]
    fn picks_the_most_liquid_tier_not_the_best_output() {
        let chain = healthy();
        let r = run(&chain, &Cache::default(), ("ETH", "USDC", None), true, 100).unwrap();
        // The 1% tier has the most liquidity and the lowest output; the 0.3% tier the best.
        assert_eq!(r.fee_tier, 10_000);
        assert_eq!(r.amount_out, U256::from(299_463_242u64));
        assert_eq!(r.effective_rate, "29946.3242");
        let j = r.json();
        assert_eq!(j["amount_in"], "0.01");
        assert_eq!(j["amount_out"], "299.463242");
        assert_eq!(j["route"], "direct");
        assert_eq!(j["fetched_at"], "1970-01-01T00:01:40Z");
    }

    // regression: policy engine D183
    #[test]
    fn a_skewed_usdt_tier_refuses_the_quote() {
        // The measured USDT/WETH quotes for 0.01 ETH: 905 to 19,832 USDT.
        let chain = Fake::new(vec![
            (100, Some((499_999_449, Some(904_507_463)))),
            (500, Some((11_624_109, Some(9_825_350_059)))),
            (3_000, Some((73_673_791, Some(17_104_498_692)))),
            (10_000, Some((72_569_668, Some(19_832_332_141)))),
        ]);
        let e = run(&chain, &Cache::default(), ("ETH", "USDT", None), false, 1).unwrap_err();
        assert!(
            matches!(&e, RateError::Disagreement { message, .. } if message.contains("disagree")),
            "{e}"
        );
        assert_eq!(e.code(), "refused");
        let data = e.into_data();
        assert_eq!(data["amount_in"], "0.01");
        assert_eq!(data["pool_quotes"].as_array().unwrap().len(), 4);
        assert_eq!(
            data["pool_quotes"][0],
            json!({"fee_tier": 100, "amount_out": "904.507463", "effective_rate": "90450.7463"})
        );
        assert!(data.get("effective_rate").is_none());
    }

    // regression: policy engine D183
    #[test]
    fn consistent_usdt_pools_quote_both_directions() {
        let chain = Fake::new(vec![
            (100, Some((100, Some(9_980_000)))),
            (500, Some((200, Some(9_950_000)))),
            (3_000, NO_POOL),
            (10_000, NO_POOL),
        ]);
        for (base, quote) in [("USDT", "USDC"), ("USDC", "USDT")] {
            let rate = run(&chain, &Cache::default(), (base, quote, None), false, 1).unwrap();
            assert_eq!((rate.base, rate.quote), (base, quote));
            assert_eq!(rate.json()["amount_in"], "10");
            assert_eq!(rate.json()["amount_out"], "9.95");
        }
    }

    #[test]
    fn no_usable_pool_is_refused() {
        let none = Fake::new(vec![
            (100, NO_POOL),
            (500, NO_POOL),
            (3_000, NO_POOL),
            (10_000, NO_POOL),
        ]);
        let e = run(&none, &Cache::default(), ("ETH", "USDC", None), true, 1).unwrap_err();
        assert!(matches!(&e, RateError::Refused(m) if m.contains("no pool with liquidity")));
        // An empty pool, a reverting quoter and a zero output are all "no pool at this tier".
        let dud = Fake::new(vec![
            (100, Some((0, Some(5)))),
            (500, Some((9, None))),
            (3_000, Some((9, Some(0)))),
            (10_000, Some((7, Some(300)))),
        ]);
        let r = run(&dud, &Cache::default(), ("ETH", "USDC", None), true, 1).unwrap();
        assert_eq!(r.fee_tier, 10_000);
    }

    #[test]
    fn a_chain_error_fails_the_quote_and_is_not_cached() {
        let chain = healthy();
        let cache = Cache::default();
        chain.down.store(true, Ordering::SeqCst);
        let e = run(&chain, &cache, ("ETH", "USDC", None), false, 10).unwrap_err();
        assert!(matches!(&e, RateError::Refused(m) if m.contains("rpc down")));
        chain.down.store(false, Ordering::SeqCst);
        assert!(run(&chain, &cache, ("ETH", "USDC", None), false, 10).is_ok());
    }

    #[test]
    fn unsupported_and_bad_requests() {
        let chain = healthy();
        let cache = Cache::default();
        let e = run(&chain, &cache, ("DAI", "USDC", None), false, 1).unwrap_err();
        assert!(matches!(&e, RateError::Unsupported(m) if m.contains("ETH, USDC, USDT")));
        let e = run(&chain, &cache, ("ETH", "ETH", None), false, 1).unwrap_err();
        assert_eq!(e.code(), "bad_request");
        assert_eq!(
            chain.quotes.load(Ordering::SeqCst),
            0,
            "nothing reaches the chain"
        );
    }

    #[test]
    fn cache_serves_reads_until_its_ttl() {
        let chain = healthy();
        let cache = Cache::default();
        let pair = ("ETH", "USDC", None);
        let first = run(&chain, &cache, pair, false, 100).unwrap();
        let calls = chain.quotes.load(Ordering::SeqCst);
        assert_eq!(calls, 3, "one quote per liquid tier");
        let again = run(&chain, &cache, pair, false, 100 + CACHE_TTL).unwrap();
        assert_eq!(again, first);
        assert_eq!(
            chain.quotes.load(Ordering::SeqCst),
            calls,
            "served from the cache"
        );
        run(&chain, &cache, pair, false, 100 + CACHE_TTL + 1).unwrap();
        assert!(
            chain.quotes.load(Ordering::SeqCst) > calls,
            "expired, fetched again"
        );
        // A different amount is a different key.
        let before = chain.quotes.load(Ordering::SeqCst);
        run(
            &chain,
            &cache,
            ("ETH", "USDC", Some("0.02")),
            false,
            100 + CACHE_TTL + 1,
        )
        .unwrap();
        assert!(chain.quotes.load(Ordering::SeqCst) > before);
    }

    #[test]
    fn fresh_never_reads_or_writes_the_cache() {
        let chain = healthy();
        let cache = Cache::default();
        let pair = ("ETH", "USDC", None);
        run(&chain, &cache, pair, true, 100).unwrap();
        assert!(
            cache.lock().is_empty(),
            "a fresh quote isn't written to the cache"
        );
        let calls = chain.quotes.load(Ordering::SeqCst);
        run(&chain, &cache, pair, true, 100).unwrap();
        assert!(
            chain.quotes.load(Ordering::SeqCst) > calls,
            "a second fresh quote asks the chain"
        );
        // Even with a warm cache, a fresh quote ignores it.
        run(&chain, &cache, pair, false, 100).unwrap();
        let warm = chain.quotes.load(Ordering::SeqCst);
        run(&chain, &cache, pair, true, 100).unwrap();
        assert!(
            chain.quotes.load(Ordering::SeqCst) > warm,
            "fresh bypassed a warm cache"
        );
    }

    #[test]
    fn the_cache_stays_bounded() {
        let cache = Cache::default();
        let chain = healthy();
        for i in 1..=(CACHE_MAX as u64 + 10) {
            let amount = format!("0.0{i}");
            let _ = run(&chain, &cache, ("ETH", "USDC", Some(&amount)), false, 50);
        }
        assert!(cache.lock().len() <= CACHE_MAX);
    }

    #[test]
    fn require_age_rejects_an_old_quote() {
        let chain = healthy();
        let r = run(
            &chain,
            &Cache::default(),
            ("ETH", "USDC", None),
            true,
            1_000,
        )
        .unwrap();
        assert!(require_age(&r, MAX_SWAP_QUOTE_AGE, 1_000).is_ok());
        assert!(require_age(&r, MAX_SWAP_QUOTE_AGE, 1_000 + MAX_SWAP_QUOTE_AGE).is_ok());
        let e = require_age(&r, MAX_SWAP_QUOTE_AGE, 1_000 + MAX_SWAP_QUOTE_AGE + 1).unwrap_err();
        assert!(matches!(&e, RateError::Refused(m) if m.contains("6 s old")));
        // A clock that reads earlier than the quote is age 0, not an underflow.
        assert!(require_age(&r, MAX_SWAP_QUOTE_AGE, 999).is_ok());
    }

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    /// Real Sepolia through `cast` (Foundry on PATH, network access):
    /// `cargo test -p policy-engine --lib -- --ignored sepolia_live`.
    #[test]
    #[ignore = "needs cast and a Sepolia RPC"]
    fn sepolia_live_eth_usdc() {
        let net = cast::network("sepolia").unwrap();
        let r = quote(&net, "ETH", "USDC", None, true).unwrap();
        assert_eq!((r.base, r.quote, r.chain_id), ("ETH", "USDC", 11_155_111));
        assert!(r.amount_out > U256::ZERO);
        let rate: f64 = r.effective_rate.parse().unwrap();
        assert!((100.0..1_000_000.0).contains(&rate), "implausible: {rate}");
        assert!(FEE_TIERS.contains(&r.fee_tier));
        require_age(&r, MAX_SWAP_QUOTE_AGE, crate::store::now()).unwrap();
        // The reverse direction, with an amount, and the cache path agree on shape.
        let back = quote(&net, "USDC", "ETH", Some("10"), false).unwrap();
        assert_eq!(back.amount_in, U256::from(10_000_000u64));
        assert_eq!(back.json()["amount_in"], "10");
        println!("{}\n{}", r.json(), back.json());
    }

    #[test]
    #[ignore = "uses the Sepolia RPC and the pinned Uniswap V3 contracts"]
    fn sepolia_live_usdt() {
        let net = cast::network("sepolia").unwrap();
        for (base, target) in [
            ("ETH", "USDT"),
            ("USDT", "ETH"),
            ("USDC", "USDT"),
            ("USDT", "USDC"),
        ] {
            match quote(&net, base, target, None, false) {
                Ok(rate) => {
                    assert_eq!(
                        (rate.base, rate.quote, rate.chain_id),
                        (base, target, 11_155_111)
                    );
                    assert!(rate.amount_out > U256::ZERO);
                    println!("{}", rate.json());
                }
                Err(RateError::Disagreement { message, data }) => println!("{message}\n{data}"),
                Err(RateError::Refused(reason)) if reason.contains("no pool with liquidity") => {
                    println!("{reason}");
                }
                Err(e) => panic!("{base}/{target}: {e}"),
            }
        }
    }

    #[test]
    fn first_value_reads_cast_output() {
        assert_eq!(
            first_value("301238538 [3.012e8]\n123\n").unwrap(),
            "301238538"
        );
        assert_eq!(
            first_value("0x6Ce0896eAE6D4BD668fDe41BB784548fb8F59b50\n")
                .unwrap()
                .len(),
            42
        );
        assert!(first_value("").is_err());
    }
}
