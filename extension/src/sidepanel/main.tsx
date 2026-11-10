/**
 * The side panel: chat with the pipeline. Typing "yes" here only answers the AI's questions;
 * payments are approved in the separate approval window (DECISIONS D2).
 */
import { render } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { MessageRec } from "../core/db";
import { ATTACH_MIMES, MAX_ATTACH_BYTES, type AttachMime } from "../shared/protocol";
import { bytesToBase64 } from "../shared/text";
import { useWinsol } from "../ui/client";
import { Err, Lights, Top } from "../ui/kit";
import { STATE_LABELS, systemText } from "../ui/labels";
import "../ui/winsol.css";

function Message({ m, onAnswer }: { m: MessageRec; onAnswer: (question: string, option: string) => void }) {
  if (m.role === "user") {
    if (m.kind === "text") return <div class="msg user">{m.text}</div>;
    if (m.kind === "file") return <div class="msg user">▤ {m.name} · {Math.ceil(m.size / 1024)} KB</div>;
    if (m.kind === "url") return <div class="msg user break">↗ {m.url}</div>;
    return <div class="msg user">↳ {m.label}</div>;
  }
  if (m.role === "ai") {
    if (m.kind === "text") return <div class="msg ai">{m.text}</div>;
    return (
      <div class="msg ai">
        {m.text}
        <div class="opts">
          {m.options.map((o) => (
            <button
              key={o.id}
              class={`btn sm${m.answered === o.id ? " ink" : ""}`}
              disabled={!!m.answered}
              onClick={() => onAnswer(m.question, o.id)}
            >
              {o.label}
            </button>
          ))}
        </div>
      </div>
    );
  }
  const s = systemText(m.code, m.request, m.detail);
  return <div class={`msg sys${s.bad ? " bad" : ""}`}>{s.text}</div>;
}

function App() {
  const { snap, call } = useWinsol();
  const [active, setActive] = useState<string | null>(null);
  const [text, setText] = useState("");
  const [url, setUrl] = useState("");
  const [showUrl, setShowUrl] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);
  const endRef = useRef<HTMLDivElement>(null);

  const conversations = snap?.conversations ?? [];
  useEffect(() => {
    if (!snap) return;
    if (!active || !conversations.some((c) => c.id === active)) {
      if (conversations[0]) setActive(conversations[0].id);
      else void call({ cmd: "conversation.new" }).then((r) => r.ok && setActive((r.data as { id: string }).id));
    }
  }, [snap, active]);

  const messages = useMemo(() => (active && snap?.messages[active]) || [], [snap, active]);
  useEffect(() => endRef.current?.scrollIntoView({ block: "end" }), [messages.length]);

  const waiting = (snap?.requests ?? []).filter((r) => r.state === "approval" || r.state === "choice" || r.state === "password");

  const run = async (p: Promise<{ ok: boolean; error?: string }>) => {
    setBusy(true);
    setError(null);
    const r = await p;
    setBusy(false);
    if (!r.ok) setError(r.error ?? "Failed.");
    return r.ok;
  };

  const send = async () => {
    const t = text.trim();
    if (!t || !active) return;
    if (await run(call({ cmd: "chat.send", conversation: active, text: t }))) setText("");
  };

  const sendUrl = async () => {
    if (!url.trim() || !active) return;
    if (await run(call({ cmd: "chat.url", conversation: active, url: url.trim() }))) {
      setUrl("");
      setShowUrl(false);
    }
  };

  const attach = async (f: File | undefined) => {
    if (!f || !active) return;
    if (!(ATTACH_MIMES as readonly string[]).includes(f.type)) return setError("Attach a PDF, PNG, JPEG, WEBP or TXT file.");
    if (f.size > MAX_ATTACH_BYTES) return setError("Files can be at most 8 MiB.");
    const data = bytesToBase64(new Uint8Array(await f.arrayBuffer()));
    await run(call({ cmd: "chat.attach", conversation: active, name: f.name, mime: f.type as AttachMime, size: f.size, data }));
    if (fileRef.current) fileRef.current.value = "";
  };

  const newChat = () => call({ cmd: "conversation.new" }).then((r) => r.ok && setActive((r.data as { id: string }).id));

  if (!snap) {
    return (
      <div class="app">
        <Top />
        <div class="wrap"><div class="empty"><span class="dot pulse" />Connecting to WinSol…</div></div>
      </div>
    );
  }

  return (
    <div class="app fill">
      <Top>
        <Lights bridge={snap.bridge} />
      </Top>

      {waiting.length ? (
        <div class="pending">
          <span class="row"><span class="dot pulse" />{waiting.length} waiting · {STATE_LABELS[waiting[0]!.state]}</span>
          <button class="btn sm ink" onClick={() => call({ cmd: "approval.open" })}>Review</button>
        </div>
      ) : null}

      {!snap.vault.exists ? (
        <div class="wrap">
          <div class="box col">
            <div class="band">Wallet</div>
            <h1 class="display sm">No wallet <em>yet.</em></h1>
            <div class="dim">Create or import a wallet before WinSol can approve payments. Chat works without one.</div>
            <div><button class="btn ink" onClick={() => chrome.runtime.openOptionsPage()}>Set up wallet</button></div>
          </div>
        </div>
      ) : null}

      <div class="wrap row">
        <select class="field grow" value={active ?? ""} onChange={(e) => setActive((e.target as HTMLSelectElement).value)} aria-label="Chat">
          {conversations.map((c) => (
            <option key={c.id} value={c.id}>{c.title}</option>
          ))}
        </select>
        <button class="btn sm" onClick={newChat}>New</button>
        <button class="btn sm" onClick={() => chrome.runtime.openOptionsPage()}>Settings</button>
      </div>

      <div class="chat" aria-live="polite">
        {messages.length === 0 ? (
          <div class="empty">
            <h1 class="display">Ask in <em>plain</em> words.</h1>
            <div class="micro">“Pay vinay 0.01 eth” · attach an invoice · paste a link</div>
          </div>
        ) : (
          messages.map((m) => (
            <Message key={m.seq} m={m} onAnswer={(question, option) => active && void run(call({ cmd: "chat.answer", conversation: active, question, option }))} />
          ))
        )}
        <div ref={endRef} />
      </div>

      <div class="composer">
        <Err msg={error} />
        {showUrl ? (
          <div class="row">
            <input class="field grow" placeholder="https://…" value={url} onInput={(e) => setUrl((e.target as HTMLInputElement).value)} onKeyDown={(e) => e.key === "Enter" && void sendUrl()} />
            <button class="btn sm ink" disabled={busy} onClick={sendUrl}>Add link</button>
          </div>
        ) : null}
        <textarea
          class="area"
          rows={2}
          maxLength={4000}
          placeholder="Type a request…"
          value={text}
          onInput={(e) => setText((e.target as HTMLTextAreaElement).value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <div class="spread">
          <div class="row">
            <button class="btn sm" onClick={() => fileRef.current?.click()} aria-label="Attach a file">+ File</button>
            <button class="btn sm" onClick={() => setShowUrl(!showUrl)} aria-label="Add a link">+ Link</button>
            {active ? <button class="btn sm" onClick={() => call({ cmd: "chat.cancel", conversation: active })}>Cancel task</button> : null}
          </div>
          <button class="btn ink" disabled={busy || !text.trim()} onClick={send}>Send ↵</button>
        </div>
        <input ref={fileRef} type="file" class="hidden" accept={ATTACH_MIMES.join(",")} onChange={(e) => void attach((e.target as HTMLInputElement).files?.[0])} />
      </div>
    </div>
  );
}

render(<App />, document.getElementById("app")!);
