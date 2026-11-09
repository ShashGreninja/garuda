/**
 * The approval window: the only place money moves (DECISIONS D2).
 *
 * Everything shown comes from the engine's structured data and WinSol's own decoding of each
 * transaction (Evaluation.txs). No pipeline text appears here.
 */
import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import type { Evaluation } from "../core/guards";
import { confirmationCode } from "../core/guards";
import { formatEth } from "../shared/text";
import type { RequestView, Snapshot } from "../shared/ui";
import { useWinsol } from "../ui/client";
import { Addr, capPercent, Err, Eth, Lights, Top } from "../ui/kit";
import { BLOCK_LABELS, CHOICE_LABELS, CHOICE_TITLES, STATE_LABELS } from "../ui/labels";
import "../ui/winsol.css";

const ACTIONABLE = ["approval", "choice", "password"];
type Call = ReturnType<typeof useWinsol>["call"];

function useNow(ms = 1000) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

function CapBar({ label, used, cap }: { label: string; used?: string | undefined; cap?: string | undefined }) {
  const pct = capPercent(used, cap);
  if (pct === null) return null;
  return (
    <div class="col">
      <div class="spread micro">
        <span>{label}</span>
        <span class={pct > 100 ? "" : "lime"}>{pct > 100 ? `over · ${pct.toFixed(0)}%` : `${pct.toFixed(0)}%`}</span>
      </div>
      <progress class={`cap${pct >= 80 ? " warn" : ""}`} max={100} value={Math.min(pct, 100)} />
    </div>
  );
}

function Payments({ ev, typed, setTyped }: { ev: Evaluation; typed: Record<string, string>; setTyped: (k: string, v: string) => void }) {
  return (
    <div class="col">
      {ev.txs.map((t) => (
        <div key={t.tx} class="col">
          <div class="spread micro">
            <span>
              {t.kind === "batch" ? `Batch of ${t.payments.length}` : "Transfer"} · tx {t.tx} · nonce {t.nonce}
            </span>
            <span>gas ≤ {formatEth(BigInt(t.gasMaxWei))} ETH</span>
          </div>
          {t.kind === "batch" && t.to ? <div class="micro">payChunk → {t.to}</div> : null}
          {t.payments.map((p, i) => {
            const key = `${t.tx}:${i}`;
            const confirm = ev.confirms.find((c) => c.key === key);
            const name = p.bookName ?? p.engineName;
            const typedNow = typed[key] ?? "";
            return (
              <div key={key} class={`pay${confirm ? " flag" : ""}`}>
                <div class="spread">
                  <div class="h1">{name ? <>To <em>{name}</em></> : "To an address"}</div>
                  <div class="row">
                    {p.bookName ? <span class="tag line">Saved</span> : null}
                    {p.oneOff ? <span class="tag">One-off · no cap</span> : null}
                    {p.untrusted ? <span class="tag white">From a document</span> : null}
                    {p.overridden ? <span class="tag white">Cap overridden</span> : null}
                  </div>
                </div>
                <Addr address={p.address} />
                <Eth wei={p.amountWei} big />
                <CapBar label="Per-payment cap" used={p.amountWei} cap={p.txCapWei} />
                <CapBar label="Weekly cap" used={p.weekTotalWei} cap={p.weeklyCapWei} />
                {confirm ? (
                  <div class="col">
                    <div class="band red">
                      {confirm.reasons.includes("lookalike") ? `Looks like ${String(confirm.like)}, but isn't. ` : ""}
                      {confirm.reasons.includes("untrusted") ? "This address came from a document or web page. " : ""}
                      Check it against a source you trust.
                    </div>
                    <label class="label" for={`c-${key}`}>Type the last 6 characters of the address</label>
                    <input
                      id={`c-${key}`}
                      class="field"
                      maxLength={6}
                      autocomplete="off"
                      spellcheck={false}
                      value={typedNow}
                      onInput={(e) => setTyped(key, (e.target as HTMLInputElement).value)}
                    />
                    {typedNow.length === 6 && typedNow.toLowerCase() !== confirmationCode(p.address).toLowerCase() ? (
                      <Err msg="That doesn't match the address." />
                    ) : null}
                  </div>
                ) : null}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

function ApprovalCard({ r, snap, call }: { r: RequestView; snap: Snapshot; call: Call }) {
  const [typed, setTypedState] = useState<Record<string, string>>({});
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const noRef = useRef<HTMLButtonElement>(null);
  const now = useNow();
  useEffect(() => noRef.current?.focus(), [r.id]);
  const a = r.approval!;
  const ev = r.evaluation!;
  const account = snap.accounts.find((x) => x.address === a.payer.address.toLowerCase());
  const left = Math.max(0, a.expires_at - Math.floor(now / 1000));
  const total = BigInt(ev.totalWei);
  const gas = BigInt(ev.gasMaxWei);
  const balance = a.balance_wei ? BigInt(a.balance_wei) : null;
  const setTyped = (k: string, v: string) => setTypedState((t) => ({ ...t, [k]: v }));

  const decide = async (decision: "approve" | "reject") => {
    setBusy(true);
    setError(null);
    const res = await call({ cmd: "approval.decide", request: r.id, decision, ...(decision === "approve" ? { password, typed } : {}) });
    setBusy(false);
    setPassword("");
    if (!res.ok) setError(res.error);
  };

  return (
    <div class="frame">
      <div class="band">Approval · decoded by WinSol</div>
      <div class="inner">
        <div class="spread">
          <div class="micro">You are sending</div>
          <span class={`tag ${left < 60 ? "white" : "line"}`}>Expires {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")}</span>
        </div>
        <Eth wei={total} hero />
        <dl class="kv">
          <dt>Network</dt>
          <dd>{a.network.name} · chain {a.network.chain_id} · testnet</dd>
          <dt>From</dt>
          <dd>
            {account?.label ?? a.payer.name} <span class="muted">({a.payer.name})</span>
            <Addr address={a.payer.address} small />
          </dd>
          <dt>Request</dt>
          <dd class="micro">{r.id}</dd>
        </dl>
        <hr class="rule" />
        <Payments ev={ev} typed={typed} setTyped={setTyped} />
        <hr class="rule" />
        <div class="stats">
          <div class="stat"><b>{formatEth(total)}</b><span class="micro">Payments, ETH</span></div>
          <div class="stat"><b>{formatEth(gas)}</b><span class="micro">Gas, at most</span></div>
          <div class="stat"><b>{formatEth(total + gas)}</b><span class="micro lime">Total, at most</span></div>
        </div>
        {balance !== null ? (
          <div class="micro">
            Balance {formatEth(balance)} → at least {formatEth(balance - total - gas)} ETH · engine's reading
          </div>
        ) : null}
        <div>
          <label class="label" for="vault-pw">Vault password · signs this request only</label>
          <input
            id="vault-pw"
            class="field"
            type="password"
            autocomplete="current-password"
            value={password}
            onInput={(e) => setPassword((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => e.key === "Enter" && password && void decide("approve")}
          />
        </div>
        <Err msg={error} />
        <div class="yesno">
          <button ref={noRef} class="btn big" disabled={busy} onClick={() => decide("reject")}>No, reject</button>
          <button class="btn big ink" disabled={busy || !password} onClick={() => decide("approve")}>{busy ? "Signing…" : "Yes, sign"}</button>
        </div>
      </div>
    </div>
  );
}

function BlockedCard({ r }: { r: RequestView }) {
  const blocks = r.evaluation?.blocks ?? [];
  return (
    <div class="box red col">
      <div class="band red">Blocked by WinSol · nothing was signed</div>
      <h1 class="display sm">Request stopped.</h1>
      <div>The engine was told no. These checks failed on the transaction WinSol decoded itself:</div>
      <ul class="reasons">
        {[...new Set(blocks.map((b) => b.code))].map((c) => (
          <li key={c}><b>{BLOCK_LABELS[c]}</b> <span class="muted">({c})</span></li>
        ))}
      </ul>
      {r.approval ? <div class="micro">{r.id} · {r.approval.network.name}</div> : null}
    </div>
  );
}

function ChoiceCard({ r, call }: { r: RequestView; call: Call }) {
  const [error, setError] = useState<string | null>(null);
  const c = r.choice!;
  return (
    <div class="box col">
      <div class="band">The engine needs a decision</div>
      <h1 class="display sm">{CHOICE_TITLES[c.kind]}</h1>
      {c.subject.name ? <div class="h2">Name · {c.subject.name}</div> : null}
      {c.subject.address ? <Addr address={c.subject.address} /> : null}
      <Err msg={error} />
      <div class="col">
        {c.options.map((o, i) => (
          <button key={o} class={`btn${i === 0 ? " ink" : ""}`} onClick={async () => {
            const res = await call({ cmd: "choice.answer", request: r.id, option: o });
            if (!res.ok) setError(res.error);
          }}>{CHOICE_LABELS[o] ?? o}</button>
        ))}
      </div>
    </div>
  );
}

function PasswordCard({ r, call }: { r: RequestView; call: Call }) {
  const [pw, setPw] = useState("");
  const [error, setError] = useState<string | null>(null);
  const p = r.password!;
  const send = async (cancelled: boolean) => {
    const res = await call({ cmd: "password.answer", request: r.id, ...(cancelled ? { cancelled: true } : { password: pw }) });
    setPw("");
    if (!res.ok) setError(res.error);
  };
  return (
    <div class="box col">
      <div class="band">Over a cap</div>
      <h1 class="display sm">Policy password <em>needed.</em></h1>
      <table class="tbl">
        <thead><tr><th>Payee</th><th>Cap</th><th>Over by</th></tr></thead>
        <tbody>
          {p.breaches.map((b, i) => (
            <tr key={i}>
              <td><Addr address={b.payee_address} small /></td>
              <td>{b.cap === "tx" ? "Per payment" : "Weekly"}</td>
              <td><Eth wei={b.over_wei} /></td>
            </tr>
          ))}
        </tbody>
      </table>
      <div class="dim">This is the engine's policy password, not your vault password. It goes to the engine once.</div>
      <input class="field" type="password" autocomplete="off" value={pw} onInput={(e) => setPw((e.target as HTMLInputElement).value)} />
      <Err msg={error} />
      <div class="yesno">
        <button class="btn" onClick={() => send(true)}>Cancel payment</button>
        <button class="btn white" disabled={pw.length < 8} onClick={() => send(false)}>Go over the cap</button>
      </div>
    </div>
  );
}

function App() {
  const { snap, call } = useWinsol();
  const [selected, setSelected] = useState<string | null>(null);
  const recent = (snap?.requests ?? []).filter(
    (r) => ACTIONABLE.includes(r.state) || (r.state === "blocked" && Date.now() - r.updatedAt < 30 * 60 * 1000),
  );
  useEffect(() => {
    if (!selected || !recent.some((r) => r.id === selected)) setSelected(recent.find((r) => ACTIONABLE.includes(r.state))?.id ?? recent[0]?.id ?? null);
  }, [snap]);
  const current = recent.find((r) => r.id === selected);

  if (!snap) {
    return (
      <div class="app">
        <Top sub="approval" />
        <div class="wrap"><div class="empty"><span class="dot pulse" />Connecting to WinSol…</div></div>
      </div>
    );
  }
  return (
    <div class="app">
      <Top sub="approval">
        <Lights bridge={snap.bridge} />
      </Top>
      <div class="wrap col narrow">
        {recent.length > 1 ? (
          <div class="queue" role="tablist">
            {recent.map((r) => (
              <button key={r.id} class={`qitem${r.id === selected ? " on" : ""}${ACTIONABLE.includes(r.state) ? " act" : ""}`} onClick={() => setSelected(r.id)}>
                {r.id} · {STATE_LABELS[r.state]}
              </button>
            ))}
          </div>
        ) : null}
        {!current ? (
          <div class="empty">
            <h1 class="display">Nothing to <em>approve.</em></h1>
            <div class="micro">Requests from the chat appear here</div>
          </div>
        ) : current.state === "approval" && current.approval && current.evaluation ? (
          <ApprovalCard key={current.id} r={current} snap={snap} call={call} />
        ) : current.state === "blocked" ? (
          <BlockedCard r={current} />
        ) : current.state === "choice" && current.choice ? (
          <ChoiceCard key={current.id} r={current} call={call} />
        ) : current.state === "password" && current.password ? (
          <PasswordCard key={current.id} r={current} call={call} />
        ) : (
          <div class="empty">{STATE_LABELS[current.state]}</div>
        )}
        {!snap.vault.exists ? <Err msg="No wallet in WinSol yet. Set one up in Settings." /> : null}
      </div>
    </div>
  );
}

render(<App />, document.getElementById("app")!);
