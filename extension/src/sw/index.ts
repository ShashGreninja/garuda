/**
 * The service worker: Chrome glue around WinsolCore.
 *
 * - One Native Messaging port to `com.winsol.bridge`, reconnected with backoff.
 * - Page ports (`winsol-ui`) from WinSol's own pages only.
 * - The approval window, the side panel behaviour and the badge.
 *
 * Listeners are registered synchronously at the top level, as MV3 requires; they wait for the
 * database before acting.
 */
import { WinsolCore } from "../core/core";
import { openWinsolDb } from "../core/db";
import type { Outgoing } from "../shared/protocol";
import { UI_PORT } from "../shared/ui";

const HOST = "com.winsol.bridge";
const APPROVAL_URL = chrome.runtime.getURL("pages/approval.html");
const EXTENSION_ORIGIN = chrome.runtime.getURL("");

let native: chrome.runtime.Port | null = null;
let retryMs = 1000;
let retryTimer: ReturnType<typeof setTimeout> | null = null;
const uiPorts = new Set<chrome.runtime.Port>();
let notifyTimer: ReturnType<typeof setTimeout> | null = null;

function send(out: Outgoing): boolean {
  if (!native) return false;
  try {
    native.postMessage(out);
    return true;
  } catch {
    return false;
  }
}

function notify(): void {
  if (notifyTimer) return;
  notifyTimer = setTimeout(async () => {
    notifyTimer = null;
    const core = await ready;
    const snap = await core.snapshot();
    for (const p of uiPorts) {
      try {
        p.postMessage({ type: "snapshot", data: snap });
      } catch {
        uiPorts.delete(p);
      }
    }
    const waiting = snap.requests.filter((r) => r.state === "approval" || r.state === "choice" || r.state === "password").length;
    void chrome.action.setBadgeText({ text: waiting ? String(waiting) : "" });
    void chrome.action.setBadgeBackgroundColor({ color: "#FF2D00" });
  }, 60);
}

async function openApproval(): Promise<void> {
  const { approvalWindow } = (await chrome.storage.session.get("approvalWindow")) as { approvalWindow?: number };
  if (approvalWindow !== undefined) {
    try {
      await chrome.windows.update(approvalWindow, { focused: true, drawAttention: true });
      return;
    } catch {
      // closed: open a new one
    }
  }
  const w = await chrome.windows.create({ url: APPROVAL_URL, type: "popup", width: 540, height: 860, focused: true });
  if (w?.id !== undefined) await chrome.storage.session.set({ approvalWindow: w.id });
}

const ready: Promise<WinsolCore> = openWinsolDb().then(
  (db) => new WinsolCore({ db, send, openApproval: () => void openApproval(), notify }),
);

function connectNative(): void {
  if (retryTimer) {
    clearTimeout(retryTimer);
    retryTimer = null;
  }
  if (native) return;
  void ready.then((core) => {
    let port: chrome.runtime.Port;
    try {
      port = chrome.runtime.connectNative(HOST);
    } catch (e) {
      core.setPortError(e instanceof Error ? e.message : "cannot start winsol-bridge");
      scheduleReconnect();
      return;
    }
    native = port;
    core.setPort(true);
    port.onMessage.addListener((m: unknown) => {
      retryMs = 1000;
      void core.handleBridge(m);
    });
    port.onDisconnect.addListener(() => {
      const err = chrome.runtime.lastError?.message ?? "winsol-bridge disconnected";
      native = null;
      core.setPortError(err);
      scheduleReconnect();
    });
    send({ v: 1, ch: "bridge", msg: { type: "bridge.status.get", id: "s-start" } });
  });
}

function scheduleReconnect(): void {
  if (retryTimer) return;
  retryTimer = setTimeout(() => {
    retryTimer = null;
    connectNative();
  }, retryMs);
  retryMs = Math.min(retryMs * 2, 30_000);
}

chrome.runtime.onConnect.addListener((port) => {
  const url = port.sender?.url ?? "";
  if (port.name !== UI_PORT || port.sender?.id !== chrome.runtime.id || !url.startsWith(EXTENSION_ORIGIN)) {
    port.disconnect();
    return;
  }
  uiPorts.add(port);
  port.onDisconnect.addListener(() => uiPorts.delete(port));
  port.onMessage.addListener(async (m: { rid?: unknown; cmd?: unknown }) => {
    const core = await ready;
    if (typeof m?.rid !== "number") return;
    if (m.cmd === "bridge.reconnect") {
      native?.disconnect();
      native = null;
      retryMs = 1000;
      connectNative();
    }
    const { rid, ...cmd } = m;
    const result = await core.handleUi(cmd);
    try {
      port.postMessage({ type: "result", rid, result });
    } catch {
      uiPorts.delete(port);
    }
  });
  notify();
});

chrome.windows.onRemoved.addListener(async (id) => {
  const { approvalWindow } = (await chrome.storage.session.get("approvalWindow")) as { approvalWindow?: number };
  if (approvalWindow === id) await chrome.storage.session.remove("approvalWindow");
});

chrome.runtime.onInstalled.addListener(async (details) => {
  await chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true });
  if (details.reason === "install") await chrome.runtime.openOptionsPage();
});

chrome.runtime.onStartup.addListener(() => {
  void chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true });
});

setInterval(() => {
  void ready.then((c) => c.sweep()).then(notify);
}, 15_000);

connectNative();
