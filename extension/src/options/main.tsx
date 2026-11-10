/** Settings: wallet setup, accounts, WinSol's own limits, the pinned address book, activity, bridge. */
import { render } from "preact";
import { useMemo, useState } from "preact/hooks";
import { formatEth, parseEth } from "../shared/text";
import type { Snapshot } from "../shared/ui";
import { useWinsol } from "../ui/client";
import { Addr, Err, Lights, Ok, Top } from "../ui/kit";
import "../ui/winsol.css";

type Call = ReturnType<typeof useWinsol>["call"];
const TABS = ["Wallet", "Accounts", "Limits", "Address book", "Activity", "Bridge"] as const;
type Tab = (typeof TABS)[number];

function useAction() {
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const run = async <T,>(p: Promise<{ ok: true; data?: unknown } | { ok: false; error: string }>, ok?: string): Promise<T | null> => {
    setBusy(true);
    setError(null);
    setDone(null);
    const r = await p;
    setBusy(false);
    if (!r.ok) {
      setError(r.error);
      return null;
    }
    if (ok) setDone(ok);
    return (r.data ?? true) as T;
  };
  return { error, done, busy, run, setError };
}

function Section({ band, title, accent, children }: { band: string; title: string; accent?: string; children: preact.ComponentChildren }) {
  return (
    <div class="col">
      <div class="band">{band}</div>
      <h1 class="display sm">
        {title}
        {accent ? <> <em>{accent}</em></> : null}
      </h1>
      {children}
    </div>
  );
}

// ---- wallet setup ---------------------------------------------------------------------------

function Setup({ call }: { call: Call }) {
  const [mode, setMode] = useState<"create" | "seed" | "key">("create");
  const [pw, setPw] = useState("");
  const [pw2, setPw2] = useState("");
  const [secret, setSecret] = useState("");
  const [words, setWords] = useState<string[] | null>(null);
  const [check, setCheck] = useState<Record<number, string>>({});
  const a = useAction();
  const picks = useMemo(() => {
    if (!words) return [];
    const idx = new Set<number>();
    const r = new Uint32Array(8);
    crypto.getRandomValues(r);
    for (const x of r) {
      if (idx.size === 3) break;
      idx.add(x % words.length);
    }
    return [...idx].sort((x, y) => x - y);
  }, [words]);

  const submit = async () => {
    if (pw !== pw2) return a.setError("The two passwords don't match.");
    if (mode === "create") {
      const r = await a.run<{ mnemonic: string }>(call({ cmd: "vault.create", password: pw }));
      if (r) setWords(r.mnemonic.split(" "));
    } else if (mode === "seed") {
      await a.run(call({ cmd: "vault.importMnemonic", password: pw, mnemonic: secret }), "Wallet imported.");
    } else {
      await a.run(call({ cmd: "vault.importKey", password: pw, key: secret }), "Key imported.");
    }
    setPw("");
    setPw2("");
    setSecret("");
  };

  if (words) {
    const verified = picks.every((i) => (check[i] ?? "").trim().toLowerCase() === words[i]);
    return (
      <Section band="Backup" title="Write these 12 words" accent="down.">
        <div class="band red">They are shown once. Anyone with these words controls the wallet.</div>
        <div class="dim">WinSol keeps only the encrypted seed, not the words, and never asks for them in the chat.</div>
        <div class="words">
          {words.map((w, i) => (
            <div key={i} class="word"><b>{String(i + 1).padStart(2, "0")}</b>{w}</div>
          ))}
        </div>
        <hr class="rule" />
        <div class="h2">Check your backup</div>
        {picks.map((i) => (
          <div key={i}>
            <label class="label">Word {i + 1}</label>
            <input class="field" autocomplete="off" spellcheck={false} value={check[i] ?? ""} onInput={(e) => setCheck({ ...check, [i]: (e.target as HTMLInputElement).value })} />
          </div>
        ))}
        <div>
          <button
            class="btn ink"
            disabled={!verified}
            onClick={async () => {
              if (await a.run(call({ cmd: "vault.backedUp" }), "Backup confirmed. Your wallet is ready.")) setWords(null);
            }}
          >
            I wrote them down
          </button>
        </div>
        <Err msg={a.error} />
      </Section>
    );
  }

  return (
    <Section band="Wallet" title="Set up your" accent="wallet.">
      <div class="row">
        <button class={`btn sm${mode === "create" ? " ink" : ""}`} onClick={() => setMode("create")}>Create new</button>
        <button class={`btn sm${mode === "seed" ? " ink" : ""}`} onClick={() => setMode("seed")}>Import seed phrase</button>
        <button class={`btn sm${mode === "key" ? " ink" : ""}`} onClick={() => setMode("key")}>Import private key</button>
      </div>
      <div class="band red">Testnet only · use test accounts, never a real wallet's keys</div>
      {mode !== "create" ? (
        <div>
          <label class="label">{mode === "seed" ? "Seed phrase (12 or 24 words)" : "Private key (64 hex characters)"}</label>
          <textarea class="area" autocomplete="off" spellcheck={false} value={secret} onInput={(e) => setSecret((e.target as HTMLTextAreaElement).value)} />
        </div>
      ) : null}
      <div>
        <label class="label">Vault password · at least 10 characters</label>
        <input class="field" type="password" autocomplete="new-password" value={pw} onInput={(e) => setPw((e.target as HTMLInputElement).value)} />
      </div>
      <div>
        <label class="label">Repeat the password</label>
        <input class="field" type="password" autocomplete="new-password" value={pw2} onInput={(e) => setPw2((e.target as HTMLInputElement).value)} />
      </div>
      <div class="dim">WinSol asks for this password every time it signs. It can't be recovered: without it, only your seed phrase restores the wallet.</div>
      <Err msg={a.error} />
      <Ok msg={a.done} />
      <div>
        <button class="btn ink" disabled={a.busy || pw.length < 10} onClick={submit}>{a.busy ? "Working…" : mode === "create" ? "Create wallet" : "Import"}</button>
      </div>
    </Section>
  );
}

function Wallet({ snap, call }: { snap: Snapshot; call: Call }) {
  if (!snap.vault.exists) return <Setup call={call} />;
  return (
    <Section band="Wallet" title="Your wallet is" accent="ready.">
      <div class="stats">
        <div class="stat"><b>{snap.accounts.length}</b><span class="micro">Accounts</span></div>
        <div class="stat"><b>{snap.vault.hasSeed ? "Seed" : "Key"}</b><span class="micro">Source</span></div>
        <div class="stat"><b>{snap.vault.backedUp ? "Yes" : "No"}</b><span class={`micro${snap.vault.backedUp ? " lime" : ""}`}>Backup confirmed</span></div>
      </div>
      {!snap.vault.backedUp ? <Err msg="The seed phrase backup wasn't confirmed." /> : null}
      {snap.vault.lockedUntil ? <Err msg={`Too many wrong passwords. Signing is paused until ${new Date(snap.vault.lockedUntil).toLocaleTimeString()}.`} /> : null}
      <div class="dim">Keys never leave this extension. Each approval asks for the vault password, decrypts the key for that one signature, and wipes it.</div>
    </Section>
  );
}

// ---- accounts -------------------------------------------------------------------------------

function Accounts({ snap, call }: { snap: Snapshot; call: Call }) {
  const [pw, setPw] = useState("");
  const [label, setLabel] = useState("");
  const [key, setKey] = useState("");
  const [names, setNames] = useState<Record<string, string>>({});
  const a = useAction();
  if (!snap.vault.exists) return <div class="empty">Set up a wallet first.</div>;
  return (
    <Section band="Accounts" title="Accounts">
      {snap.accounts.map((acc) => {
        const spend = snap.spend[acc.address];
        return (
          <div key={acc.address} class="box flat col">
            <div class="spread">
              <div class="h1">{acc.label}</div>
              {acc.engineName ? <span class="tag lime">Engine payer · {acc.engineName}</span> : <span class="tag">Not registered</span>}
            </div>
            <Addr address={acc.address} />
            <div class="micro">
              {acc.kind === "derived" ? `m/44'/60'/0'/0/${acc.index}` : "Imported key"} · signed today {formatEth(BigInt(spend?.day ?? "0"))} ETH · 7 days {formatEth(BigInt(spend?.week ?? "0"))} ETH
            </div>
            {!acc.engineName ? (
              <div class="row">
                <input class="field grow" placeholder="Engine wallet name, e.g. savings" value={names[acc.address] ?? ""} onInput={(e) => setNames({ ...names, [acc.address]: (e.target as HTMLInputElement).value })} />
                <button class="btn sm ink" onClick={() => a.run(call({ cmd: "account.register", address: acc.address, name: names[acc.address] ?? "" }), "Sent to the engine.")}>Register</button>
              </div>
            ) : null}
          </div>
        );
      })}
      <hr class="rule" />
      <div class="h2">Add an account</div>
      <input class="field" placeholder="Label" value={label} onInput={(e) => setLabel((e.target as HTMLInputElement).value)} />
      {!snap.vault.hasSeed ? (
        <textarea class="area" placeholder="Private key (64 hex)" value={key} onInput={(e) => setKey((e.target as HTMLTextAreaElement).value)} />
      ) : null}
      <input class="field" type="password" placeholder="Vault password" value={pw} onInput={(e) => setPw((e.target as HTMLInputElement).value)} />
      <div class="row">
        {snap.vault.hasSeed ? (
          <button class="btn ink" disabled={a.busy || !pw} onClick={async () => { await a.run(call({ cmd: "account.add", password: pw, label }), "Account added."); setPw(""); }}>Derive next account</button>
        ) : (
          <button class="btn ink" disabled={a.busy || !pw || !key} onClick={async () => { await a.run(call({ cmd: "account.importKey", password: pw, key, label }), "Key imported."); setPw(""); setKey(""); }}>Import key</button>
        )}
      </div>
      <Err msg={a.error} />
      <Ok msg={a.done} />
    </Section>
  );
}

// ---- limits ---------------------------------------------------------------------------------

function Limits({ snap, call }: { snap: Snapshot; call: Call }) {
  const s = snap.settings;
  const [perTx, setPerTx] = useState(formatEth(BigInt(s.perTxWei)));
  const [daily, setDaily] = useState(formatEth(BigInt(s.dailyWei)));
  const [weekly, setWeekly] = useState(formatEth(BigInt(s.weeklyWei)));
  const [gas, setGas] = useState(formatEth(BigInt(s.gasCeilingWei)));
  const [sepolia, setSepolia] = useState(s.networks.sepolia);
  const [anvil, setAnvil] = useState(s.networks.anvil);
  const [contracts, setContracts] = useState(s.batchContracts.join("\n"));
  const [auto, setAuto] = useState(s.autoOpenApproval);
  const [pw, setPw] = useState("");
  const a = useAction();
  const save = async () => {
    const vals = [perTx, daily, weekly, gas].map(parseEth);
    if (vals.some((x) => x === null)) return a.setError("Limits are plain ETH amounts like 0.5.");
    const [p, d, w, g] = vals as bigint[];
    await a.run(
      call({
        cmd: "settings.save",
        settings: {
          networks: { sepolia, anvil },
          perTxWei: p!.toString(),
          dailyWei: d!.toString(),
          weeklyWei: w!.toString(),
          gasCeilingWei: g!.toString(),
          batchContracts: contracts.split(/\s+/).filter(Boolean),
          autoOpenApproval: auto,
        },
        ...(pw ? { password: pw } : {}),
      }),
      "Saved.",
    );
    setPw("");
  };
  const field = (label: string, value: string, set: (v: string) => void) => (
    <div>
      <label class="label">{label}</label>
      <input class="field" inputMode="decimal" value={value} onInput={(e) => set((e.target as HTMLInputElement).value)} />
    </div>
  );
  return (
    <Section band="Limits" title="WinSol's own" accent="limits.">
      <div class="dim">Separate from the engine's caps. Lowering a limit is free; raising one, or allowing a new network or contract, needs the vault password.</div>
      <div class="stats">
        {field("Largest single payment · ETH", perTx, setPerTx)}
        {field("Per account, 24 hours · ETH", daily, setDaily)}
        {field("Per account, 7 days · ETH", weekly, setWeekly)}
        {field("Most gas per transaction · ETH", gas, setGas)}
      </div>
      <label class="chk"><input type="checkbox" checked={sepolia} onChange={(e) => setSepolia((e.target as HTMLInputElement).checked)} />Sepolia (11155111)</label>
      <label class="chk"><input type="checkbox" checked={anvil} onChange={(e) => setAnvil((e.target as HTMLInputElement).checked)} />Anvil (31337)</label>
      <label class="chk"><input type="checkbox" checked={auto} onChange={(e) => setAuto((e.target as HTMLInputElement).checked)} />Open the approval window automatically</label>
      <div>
        <label class="label">Allowed BatchPayer contracts · one per line (EIP-7702 self-calls are always allowed)</label>
        <textarea class="area" spellcheck={false} value={contracts} onInput={(e) => setContracts((e.target as HTMLTextAreaElement).value)} />
      </div>
      <input class="field" type="password" placeholder="Vault password (only needed to loosen)" value={pw} onInput={(e) => setPw((e.target as HTMLInputElement).value)} />
      <Err msg={a.error} />
      <Ok msg={a.done} />
      <div><button class="btn ink" disabled={a.busy} onClick={save}>Save limits</button></div>
    </Section>
  );
}

// ---- address book ---------------------------------------------------------------------------

function Book({ snap, call }: { snap: Snapshot; call: Call }) {
  const [pw, setPw] = useState("");
  const a = useAction();
  return (
    <Section band="Address book" title="Pinned" accent="payees.">
      <div class="dim">Names are pinned to the address WinSol first saw from the engine. If the engine later reports a different address for a name, payments to that name are blocked until you decide here.</div>
      <div><button class="btn sm" onClick={() => a.run(call({ cmd: "directory.refresh" }), "Asked the engine.")}>Refresh from engine</button></div>
      {snap.book.length === 0 ? <div class="empty">No saved payees yet.</div> : null}
      {snap.book.map((b) => (
        <div key={b.name} class={`box flat col${b.conflict ? " alert" : ""}`}>
          <div class="spread">
            <div class="h1">{b.name}</div>
            <button class="btn sm" onClick={() => a.run(call({ cmd: "book.remove", name: b.name }))}>Remove</button>
          </div>
          <Addr address={b.address} />
          {b.conflict ? (
            <div class="col">
              <div class="band red">The engine now says this name is a different address</div>
              <Addr address={b.conflict.address} />
              <input class="field" type="password" placeholder="Vault password to accept the new address" value={pw} onInput={(e) => setPw((e.target as HTMLInputElement).value)} />
              <div class="yesno">
                <button class="btn ink" onClick={() => a.run(call({ cmd: "book.resolve", name: b.name, accept: false }), "Kept the pinned address.")}>Keep pinned</button>
                <button class="btn" disabled={!pw} onClick={async () => { await a.run(call({ cmd: "book.resolve", name: b.name, accept: true, password: pw }), "New address pinned."); setPw(""); }}>Accept new</button>
              </div>
            </div>
          ) : null}
        </div>
      ))}
      <Err msg={a.error} />
      <Ok msg={a.done} />
    </Section>
  );
}

// ---- activity and bridge ------------------------------------------------------------------

function Activity({ snap }: { snap: Snapshot }) {
  return (
    <Section band="Activity" title="Audit" accent="log.">
      <div class="dim">Decisions and outcomes, stored locally. Never keys, passwords or AI text.</div>
      <table class="tbl">
        <thead><tr><th>When</th><th>Event</th><th>Request</th><th>Detail</th></tr></thead>
        <tbody>
          {snap.audit.map((e) => (
            <tr key={e.seq}>
              <td>{new Date(e.at).toLocaleString()}</td>
              <td>{e.event}</td>
              <td>{e.request ?? ""}</td>
              <td class="break">{e.detail ?? ""}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Section>
  );
}

function Bridge({ snap, call }: { snap: Snapshot; call: Call }) {
  const id = chrome.runtime.id;
  const state = (on: boolean, label: string) => (
    <span class="row"><span class={`dot${on ? "" : " off"}`} />{label}</span>
  );
  return (
    <Section band="Bridge" title="Local" accent="connections.">
      <dl class="kv">
        <dt>Bridge</dt><dd>{state(snap.bridge.port, snap.bridge.port ? "Running" : "Not running")}</dd>
        <dt>AI pipeline</dt><dd>{state(snap.bridge.pipeline === "connected", `${snap.bridge.pipeline}${snap.bridge.pipelineState ? ` · ${snap.bridge.pipelineState}` : ""}`)}</dd>
        <dt>Engine</dt><dd>{state(snap.bridge.engine === "connected", `${snap.bridge.engine}${snap.bridge.engineNetwork ? ` · ${snap.bridge.engineNetwork}` : ""}`)}</dd>
        <dt>Last error</dt><dd class="break dim">{snap.bridge.lastError ?? "—"}</dd>
        <dt>Extension ID</dt><dd class="break micro">{id}</dd>
      </dl>
      <div><button class="btn" onClick={() => call({ cmd: "bridge.reconnect" })}>Reconnect</button></div>
      <div class="h2">Install the bridge</div>
      <code class="cmd">cd extension/bridge && ./install.sh {id}</code>
      <div class="dim">The script builds winsol-bridge, registers it with Chrome for this extension ID only, and creates ~/.winsol. The pipeline connects to ~/.winsol/pipeline.sock and the engine to ~/.winsol/engine.sock.</div>
    </Section>
  );
}

function App() {
  const { snap, call } = useWinsol();
  const [tab, setTab] = useState<Tab>("Wallet");
  if (!snap) {
    return (
      <div class="app">
        <Top sub="settings" />
        <div class="wrap"><div class="empty"><span class="dot pulse" />Connecting to WinSol…</div></div>
      </div>
    );
  }
  return (
    <div class="app">
      <Top sub="settings">
        <Lights bridge={snap.bridge} />
      </Top>
      <nav class="tabs narrow">
        {TABS.map((t) => (
          <button key={t} class={`tab${tab === t ? " on" : ""}`} onClick={() => setTab(t)}>{t}</button>
        ))}
      </nav>
      <main class="wrap narrow">
        <div class="box">
          {tab === "Wallet" ? <Wallet snap={snap} call={call} /> : null}
          {tab === "Accounts" ? <Accounts snap={snap} call={call} /> : null}
          {tab === "Limits" ? <Limits key={JSON.stringify(snap.settings)} snap={snap} call={call} /> : null}
          {tab === "Address book" ? <Book snap={snap} call={call} /> : null}
          {tab === "Activity" ? <Activity snap={snap} /> : null}
          {tab === "Bridge" ? <Bridge snap={snap} call={call} /> : null}
        </div>
      </main>
    </div>
  );
}

render(<App />, document.getElementById("app")!);
