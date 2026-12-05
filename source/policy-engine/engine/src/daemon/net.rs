//! Networks and RPC providers (D92). The networks are pinned in code (`cast::PINS`); the
//! providers are each network's presets plus the user's (`store.json` `rpcs`), and `active`
//! says which network the daemon uses and which provider each network goes through. A
//! provider's `eth_chainId` is checked against the pin when it is added, when it is switched
//! to, and before every send. URLs may hold API keys: only `cast::redact` ever shows one.
//!
//! The functions here take no prompt but `add_rpc`'s policy password, so a `network` intent
//! can call them after its own confirm. `calibrate` takes none at all.

use std::collections::BTreeSet;
use std::sync::Arc;

use engine_proto::{Answer, ConfigLine, NetworkRpcs, Prompt};
use serde_json::json;

use crate::cast::{self, PINS, Pin};
use crate::store::{self, Active, Data, Rpc, Status, Store};
use crate::types::Network;
use crate::{input, storage};

use super::conn::{Conn, Outcome, Stop, stop};
use super::{Ctx, policy_password};

/// The URL the daemon started with (`--network`, POLICY_RPC_URL), listed under this name on
/// its network when it isn't a preset. Never saved, so never removed.
pub const STARTUP: &str = "startup";
/// Providers the user may add, over all networks.
const MAX_RPCS: usize = 32;

/// `(name, url)` of every provider of `pin`: the startup URL, the presets, then the user's.
/// The first is the default.
pub fn providers(startup: &Network, data: &Data, pin: &Pin) -> Vec<(String, String)> {
    let mut all = Vec::new();
    if startup.name == pin.name && !pin.presets.iter().any(|(_, u)| *u == startup.rpc_url) {
        all.push((STARTUP.to_string(), startup.rpc_url.clone()));
    }
    all.extend(
        pin.presets
            .iter()
            .map(|(n, u)| (n.to_string(), u.to_string())),
    );
    all.extend(
        data.rpcs
            .iter()
            .filter(|r| r.network == pin.name)
            .map(|r| (r.name.clone(), r.url.clone())),
    );
    all
}

/// The provider `pin` goes through: the one picked for it, else its first. A pick that is
/// gone (removed, or `startup` after a restart on another URL) falls back to the first.
pub fn chosen(startup: &Network, data: &Data, pin: &Pin) -> (String, String) {
    let all = providers(startup, data, pin);
    let picked = data.active.as_ref().and_then(|a| a.rpc.get(pin.name));
    picked
        .and_then(|n| all.iter().find(|(m, _)| m == n))
        .unwrap_or(&all[0])
        .clone()
}

/// The provider a request's `net` goes through, found by its URL: a request's context
/// doesn't keep the startup network, so a URL that is no saved provider's is `startup`.
pub fn rpc_name(data: &Data, net: &Network) -> String {
    let pin = cast::pin(net.name).unwrap_or(&PINS[0]);
    // Reversed: the user's and the presets come before the `startup` entry for this URL.
    (providers(net, data, pin).into_iter().rev())
        .find(|(_, u)| *u == net.rpc_url)
        .map_or_else(|| STARTUP.into(), |(n, _)| n)
}

/// The active network: the user's pick, else the one the daemon started on.
pub fn active(startup: &Network, data: &Data) -> &'static Pin {
    let name = data.active.as_ref().map_or(startup.name, |a| &a.network);
    // `Data::validate` refused an unpinned name, and `startup` came from a pin.
    cast::pin(name).unwrap_or(&PINS[0])
}

/// `pin` through its chosen provider (for Ephemery, that reads the chain ID).
pub fn resolve(startup: &Network, data: &Data, pin: &'static Pin) -> anyhow::Result<Network> {
    cast::connect(pin, chosen(startup, data, pin).1)
}

impl Ctx {
    /// This request's context: the active network through its provider, looked up once.
    /// Called under `busy` for anything that changes state, so a switch never lands in the
    /// middle of a request. `self` is the daemon's shared context.
    pub fn request(&self) -> Result<Ctx, Stop> {
        let data = store::load(&self.store_path)?;
        let net = resolve(&self.net, &data, active(&self.net, &data))
            .map_err(|e| stop("bad_rpc", format!("{e:#}")))?;
        Ok(self.on(net))
    }

    /// This context on `net`, sharing the lock.
    pub fn on(&self, net: Network) -> Ctx {
        Ctx {
            net,
            store_path: self.store_path.clone(),
            db_path: self.db_path.clone(),
            busy: Arc::clone(&self.busy),
        }
    }
}

/// What `ready` says about networks: the active one (chain ID 0 if Ephemery's provider can't
/// be reached), its provider, and every pinned network with its providers.
pub fn ready(startup: &Network, data: &Data) -> (&'static str, u64, String, Vec<NetworkRpcs>) {
    let pin = active(startup, data);
    let chain_id = resolve(startup, data, pin).map_or(0, |n| n.chain_id);
    let networks = PINS
        .iter()
        .map(|p| NetworkRpcs {
            name: p.name.into(),
            rpc: chosen(startup, data, p).0,
            rpcs: providers(startup, data, p)
                .into_iter()
                .map(|(n, _)| n)
                .collect(),
        })
        .collect();
    (pin.name, chain_id, chosen(startup, data, pin).0, networks)
}

/// The networks the background passes serve (settling, deposit runs, the mandate scan): the
/// active one and each with a pending payment or a recurring contract or scan, each through
/// its chosen provider. A chain ID from before an Ephemery reset is no longer served.
pub fn served(startup: &Network, data: &Data, history: &storage::Writer) -> Vec<Network> {
    let mut ids: BTreeSet<u64> = data
        .ledger
        .iter()
        .filter(|e| e.status == Status::Pending)
        .map(|e| e.chain_id)
        .collect();
    for prefix in ["rp:", "mandate_scan:"] {
        for (key, _) in history.meta_like(prefix).unwrap_or_default() {
            ids.extend(key.split(':').nth(1).and_then(|id| id.parse::<u64>().ok()));
        }
    }
    let first = active(startup, data);
    let mut pins = vec![first];
    for p in ids.iter().filter_map(|id| cast::pin_of(*id)) {
        if !pins.iter().any(|q| q.name == p.name) {
            pins.push(p);
        }
    }
    pins.into_iter()
        .filter_map(|p| match resolve(startup, data, p) {
            Ok(net) if p.name == first.name || ids.contains(&net.chain_id) => Some(net),
            Ok(_) => None,
            Err(e) => {
                eprintln!("{}: {e:#}", p.name);
                None
            }
        })
        .collect()
}

fn bad(e: anyhow::Error) -> Stop {
    stop("bad_request", format!("{e:#}"))
}

/// The network a provider op names, or the active one.
fn pin_or_active(ctx: &Ctx, data: &Data, network: Option<&str>) -> Result<&'static Pin, Stop> {
    match network {
        Some(n) => cast::pin(n).map_err(bad),
        None => Ok(active(&ctx.net, data)),
    }
}

/// `pin`'s provider `name` (normalised), checked against the pin.
fn checked(ctx: &Ctx, data: &Data, pin: &Pin, name: &str) -> Result<(String, u64), Stop> {
    let name = input::name(name).map_err(bad)?;
    let (name, url) = providers(&ctx.net, data, pin)
        .into_iter()
        .find(|(n, _)| *n == name)
        .ok_or_else(|| {
            stop(
                "not_found",
                format!("{} has no provider \"{name}\"", pin.name),
            )
        })?;
    let id = cast::check(pin, &url).map_err(|e| rpc_failure(pin, e))?;
    Ok((name, id))
}

/// The chain-ID failure for a provider, with the local chain's start hint. Anvil isn't a
/// service Garuda leaves running, so a connection refusal is the normal state until the user
/// starts it.
fn rpc_failure(pin: &Pin, e: anyhow::Error) -> Stop {
    let hint = if pin.name == "anvil" {
        ". Start the local chain with `garuda anvil` in another terminal, then choose the network again"
    } else {
        ""
    };
    stop("bad_rpc", format!("{e:#}{hint}"))
}

fn active_mut<'a>(ctx: &Ctx, data: &'a mut Data) -> &'a mut Active {
    data.active.get_or_insert_with(|| Active {
        network: ctx.net.name.into(),
        rpc: Default::default(),
    })
}

/// Switches the daemon to `network` once its chosen provider's chain ID checks out. `ctx` is
/// the daemon's shared context; the caller holds `busy`.
pub fn use_network(ctx: &Ctx, store: &mut Store, network: &str) -> Outcome {
    let pin = cast::pin(network).map_err(bad)?;
    let (rpc, _) = chosen(&ctx.net, &store.data, pin);
    let (rpc, id) = checked(ctx, &store.data, pin, &rpc)?;
    active_mut(ctx, &mut store.data).network = pin.name.into();
    store.save()?;
    Ok((
        format!("now on {} (chain {id}) through {rpc}", pin.name),
        json!({"network": pin.name, "chain_id": id, "rpc": rpc}),
    ))
}

/// Picks the provider `network` (None: the active one) goes through, once its chain ID
/// checks out. The active network doesn't change.
pub fn use_rpc(ctx: &Ctx, store: &mut Store, network: Option<&str>, name: &str) -> Outcome {
    let pin = pin_or_active(ctx, &store.data, network)?;
    let (rpc, id) = checked(ctx, &store.data, pin, name)?;
    active_mut(ctx, &mut store.data)
        .rpc
        .insert(pin.name.into(), rpc.clone());
    store.save()?;
    Ok((
        format!("{} goes through {rpc} (chain {id})", pin.name),
        json!({"network": pin.name, "chain_id": id, "rpc": rpc}),
    ))
}

/// Adds a provider to `network` after the policy password, if its chain ID is the
/// network's. The password comes first, so no client makes the daemon call a URL without it.
pub fn add_rpc(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &mut Store,
    (network, name, url): (&str, &str, &str),
) -> Outcome {
    let pin = cast::pin(network).map_err(bad)?;
    let name = input::name(name).map_err(bad)?;
    let url = cast::rpc_url(url).map_err(bad)?;
    if name == STARTUP
        || providers(&ctx.net, &store.data, pin)
            .iter()
            .any(|(n, _)| *n == name)
    {
        return Err(stop(
            "exists",
            format!("{} already has a provider \"{name}\"", pin.name),
        ));
    }
    if store.data.rpcs.len() >= MAX_RPCS {
        return Err(stop(
            "bad_request",
            format!("the engine keeps at most {MAX_RPCS} providers"),
        ));
    }
    let shown = format!("{name} on {}: {}", pin.name, cast::redact(&url));
    policy_password(c, re, store, "add an RPC provider", vec![shown])?;
    let id = cast::check(pin, &url).map_err(|e| rpc_failure(pin, e))?;
    store.data.rpcs.push(Rpc {
        network: pin.name.into(),
        name: name.clone(),
        url,
    });
    store.data.validate()?;
    store.save()?;
    Ok((
        format!(
            "provider \"{name}\" added to {} (chain {id}); `rpc use {name}` to switch",
            pin.name
        ),
        json!({"network": pin.name, "chain_id": id, "rpc": name}),
    ))
}

/// Removes a provider the user added from `network` (None: the active one). A network that
/// went through it goes back to its first provider.
pub fn remove_rpc(ctx: &Ctx, store: &mut Store, network: Option<&str>, name: &str) -> Outcome {
    let pin = pin_or_active(ctx, &store.data, network)?;
    let name = input::name(name).map_err(bad)?;
    if name == STARTUP || pin.presets.iter().any(|(n, _)| *n == name) {
        return Err(stop(
            "bad_request",
            format!("\"{name}\" is built in and can't be removed"),
        ));
    }
    let before = store.data.rpcs.len();
    store
        .data
        .rpcs
        .retain(|r| !(r.network == pin.name && r.name == name));
    if store.data.rpcs.len() == before {
        return Err(stop(
            "not_found",
            format!("{} has no provider \"{name}\"", pin.name),
        ));
    }
    if let Some(a) = &mut store.data.active
        && a.rpc.get(pin.name) == Some(&name)
    {
        a.rpc.remove(pin.name);
    }
    store.save()?;
    Ok((
        format!("provider \"{name}\" removed from {}", pin.name),
        serde_json::Value::Null,
    ))
}

/// `calibrate` (D135; an `admin` op before): measures the active network's gas costs on an
/// anvil fork and saves them for the executor's run limits. Takes minutes; no prompt.
/// `pin` must be the active network: the measurement goes through its provider.
fn calibrate(ctx: &Ctx, data: &Data, pin: &Pin) -> Outcome {
    let on = active(&ctx.net, data);
    if on.name != pin.name {
        return Err(stop(
            "bad_request",
            format!(
                "calibrate measures the active network, {}; switch to {} first",
                on.name, pin.name
            ),
        ));
    }
    let ctx = ctx.request()?;
    let path = crate::batch::state::path_for(&ctx.store_path);
    let mut st = crate::batch::state::State::load(&path)?;
    let p = crate::batch::calibrate::calibrate(&ctx.net)?;
    let block = p.block_gas_limit;
    st.set_profile(p);
    st.save(&path)?;
    Ok((
        format!(
            "gas measured on {} and saved (block gas limit {block})",
            pin.name
        ),
        serde_json::Value::Null,
    ))
}

/// The `network` intent (D92): `use` (and `remove_rpc`) after a confirm, `add_rpc` after
/// the policy password, which shows the redacted URL. Names are checked against the pins and
/// providers before anything is shown, so the confirm holds no text from the model. `ctx` is
/// the daemon's shared context; the caller holds `busy`.
pub fn intent(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    action: &str,
    network: &str,
    rpc: Option<&str>,
    url: Option<&str>,
) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let pin = cast::pin(network).map_err(bad)?;
    if action == "calibrate" {
        return calibrate(ctx, &store.data, pin);
    }
    if let (Some(url), Some(name)) = (url, rpc) {
        return add_rpc(c, ctx, re, &mut store, (pin.name, name, url));
    }
    let known = |name: &str| {
        providers(&ctx.net, &store.data, pin)
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(n, _)| n)
            .ok_or_else(|| {
                stop(
                    "not_found",
                    format!("{} has no provider \"{name}\"", pin.name),
                )
            })
    };
    let text = match (action, rpc) {
        ("use", None) => format!("Switch the wallet to {}", pin.name),
        ("use", Some(r)) => format!("Switch the wallet to {} through {}", pin.name, known(r)?),
        (_, Some(r)) => {
            let r = known(r)?;
            if r == STARTUP || pin.presets.iter().any(|(n, _)| *n == r) {
                return Err(stop(
                    "bad_request",
                    format!("\"{r}\" is built in and can't be removed"),
                ));
            }
            format!("Remove the provider {r} from {}", pin.name)
        }
        _ => return Err(stop("bad_request", "remove_rpc needs rpc")),
    };
    let lines = vec![ConfigLine {
        text,
        needs_password: false,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    match (action, rpc) {
        ("use", Some(r)) => {
            use_rpc(ctx, &mut store, Some(pin.name), r)?;
            use_network(ctx, &mut store, pin.name)
        }
        ("use", None) => use_network(ctx, &mut store, pin.name),
        (_, r) => remove_rpc(ctx, &mut store, Some(pin.name), r.unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn startup(name: &'static str, url: &str) -> Network {
        Network {
            name,
            chain_id: 0,
            rpc_url: url.into(),
        }
    }

    // regression: policy-engine D272
    #[test]
    fn a_dead_anvil_provider_says_how_to_start_it() {
        let e = anyhow::anyhow!("cast chain-id failed: connection refused");
        let anvil = rpc_failure(cast::pin("anvil").unwrap(), e);
        assert_eq!(anvil.code, "bad_rpc");
        assert!(anvil.message.contains("garuda anvil"), "{}", anvil.message);
        let sepolia = rpc_failure(
            cast::pin("sepolia").unwrap(),
            anyhow::anyhow!("cast chain-id failed"),
        );
        assert!(
            !sepolia.message.contains("garuda anvil"),
            "{}",
            sepolia.message
        );
    }

    #[test]
    fn providers_and_the_pick() {
        let mut data = Data::default();
        let sepolia = cast::pin("sepolia").unwrap();
        let anvil = cast::pin("anvil").unwrap();
        // Started on a preset's URL: no `startup` entry; on another URL, it comes first.
        let on_preset = startup("sepolia", "https://ethereum-sepolia-rpc.publicnode.com");
        assert_eq!(providers(&on_preset, &data, sepolia).len(), 1);
        let keyed = startup("sepolia", "https://x.example/v3/KEY");
        assert_eq!(chosen(&keyed, &data, sepolia).0, STARTUP);
        assert_eq!(chosen(&keyed, &data, anvil).0, "local");
        assert_eq!(active(&keyed, &data).name, "sepolia");

        data.rpcs.push(Rpc {
            network: "sepolia".into(),
            name: "mine".into(),
            url: "https://mine.example/KEY".into(),
        });
        data.active = Some(Active {
            network: "anvil".into(),
            rpc: [("sepolia".to_string(), "mine".to_string())].into(),
        });
        data.validate().unwrap();
        assert_eq!(active(&keyed, &data).name, "anvil");
        assert_eq!(chosen(&keyed, &data, sepolia).0, "mine");
        // A pick that is gone falls back to the first provider.
        data.rpcs.clear();
        assert_eq!(chosen(&keyed, &data, sepolia).0, STARTUP);
        assert!(
            !format!(
                "{:?}",
                Rpc {
                    network: "sepolia".into(),
                    name: "k".into(),
                    url: "https://h.example/KEY".into()
                }
            )
            .contains("KEY")
        );
    }

    #[test]
    fn the_store_refuses_unpinned_or_shadowing_providers() {
        let rpc = |network: &str, name: &str, url: &str| Rpc {
            network: network.into(),
            name: name.into(),
            url: url.into(),
        };
        for bad in [
            rpc("mainnet", "x", "https://x.example"),
            rpc("sepolia", "publicnode", "https://x.example"),
            rpc("sepolia", "x", "ftp://x.example"),
            rpc("Sepolia", "x", "https://x.example"),
        ] {
            let data = Data {
                rpcs: vec![bad.clone()],
                ..Default::default()
            };
            assert!(data.validate().is_err(), "{bad:?}");
        }
        let data = Data {
            active: Some(Active {
                network: "mainnet".into(),
                rpc: Default::default(),
            }),
            ..Default::default()
        };
        assert!(data.validate().is_err());
    }

    #[test]
    fn background_passes_serve_every_network_with_work() {
        let db = std::env::temp_dir().join(format!("pe-served-{}.db", std::process::id()));
        let mut history = storage::Writer::open(&db).unwrap();
        let start = startup("anvil", "http://127.0.0.1:1");
        let mut data = Data::default();
        let names = |data: &Data, h: &storage::Writer| -> Vec<&str> {
            served(&start, data, h).iter().map(|n| n.name).collect()
        };
        assert_eq!(names(&data, &history), ["anvil"]);
        // A pending payment on Sepolia, and a deposit contract on Hoodi.
        data.ledger.push(store::LedgerEntry {
            payer: None,
            id: 1,
            chain_id: 11_155_111,
            payee: alloy_primitives::Address::ZERO,
            wei: alloy_primitives::U256::from(1u64),
            timestamp: 0,
            status: Status::Pending,
            tx_hash: None,
            overridden: false,
            request: None,
            history_id: None,
            asset: None,
        });
        history.set_meta("rp:560048:0xabc", "0xdef").unwrap();
        assert_eq!(names(&data, &history), ["anvil", "hoodi", "sepolia"]);
        // Settled: Sepolia is no longer served.
        data.ledger[0].status = Status::Sent;
        assert_eq!(names(&data, &history), ["anvil", "hoodi"]);
        drop(history);
        let _ = std::fs::remove_file(&db);
    }
}
