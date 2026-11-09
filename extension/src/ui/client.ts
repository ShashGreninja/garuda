/** Page side of the page ↔ service worker channel: a snapshot subscription plus request/response commands. */
import { useEffect, useRef, useState } from "preact/hooks";
import { type Snapshot, UI_PORT, type UiCommand, type UiResult } from "../shared/ui";

type Pending = Map<number, (r: UiResult) => void>;

export function useWinsol(): { snap: Snapshot | null; call: (cmd: UiCommand) => Promise<UiResult>; connected: boolean } {
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [connected, setConnected] = useState(false);
  const port = useRef<chrome.runtime.Port | null>(null);
  const pending = useRef<Pending>(new Map());
  const rid = useRef(1);

  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const connect = () => {
      if (stopped) return;
      const p = chrome.runtime.connect({ name: UI_PORT });
      port.current = p;
      setConnected(true);
      p.onMessage.addListener((m: { type: string; data?: Snapshot; rid?: number; result?: UiResult }) => {
        if (m.type === "snapshot" && m.data) setSnap(m.data);
        if (m.type === "result" && typeof m.rid === "number") {
          pending.current.get(m.rid)?.(m.result ?? { ok: false, error: "No answer." });
          pending.current.delete(m.rid);
        }
      });
      p.onDisconnect.addListener(() => {
        port.current = null;
        setConnected(false);
        for (const resolve of pending.current.values()) resolve({ ok: false, error: "WinSol restarted. Try again." });
        pending.current.clear();
        // The service worker restarts on demand; reconnecting wakes it.
        timer = setTimeout(connect, 400);
      });
      p.postMessage({ rid: rid.current++, cmd: "snapshot" });
    };
    connect();
    return () => {
      stopped = true;
      if (timer) clearTimeout(timer);
      port.current?.disconnect();
    };
  }, []);

  const call = (cmd: UiCommand): Promise<UiResult> =>
    new Promise((resolve) => {
      const p = port.current;
      if (!p) return resolve({ ok: false, error: "Not connected to WinSol yet." });
      const id = rid.current++;
      pending.current.set(id, resolve);
      p.postMessage({ rid: id, ...cmd });
    });

  return { snap, call, connected };
}
