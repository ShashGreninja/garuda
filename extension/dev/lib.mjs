// Shared helpers for the mock clients: connect to a winsol-bridge socket, say hello, exchange lines.
// These mocks stand in for the real pipeline and engine so WinSol can be built and demoed alone.
import { mkdirSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { createConnection } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { randomBytes } from "node:crypto";

export const HOME = process.env.WINSOL_HOME || join(homedir(), ".winsol");
export const DEV = join(HOME, "dev");
export const SPOOL = join(DEV, "spool");

export function ensureDev() {
  mkdirSync(SPOOL, { recursive: true, mode: 0o700 });
}

export function id(prefix) {
  return `${prefix}-${randomBytes(6).toString("hex")}`;
}

export function readJson(file, fallback) {
  try {
    return JSON.parse(readFileSync(file, "utf8"));
  } catch {
    return fallback;
  }
}

export function writeJson(file, value) {
  writeFileSync(file, JSON.stringify(value, null, 2), { mode: 0o600 });
}

export function log(role, ...args) {
  console.error(`[mock-${role}]`, ...args);
}

/** Connects to `$WINSOL_HOME/<role>.sock`, retrying until the bridge is up. Calls onMessage for each line. */
export function connect(role, onMessage) {
  const sock = join(HOME, `${role}.sock`);
  const tokenFile = join(HOME, `${role}.token`);
  let socket = null;

  const api = {
    send(msg) {
      if (!socket) return false;
      socket.write(`${JSON.stringify(msg)}\n`);
      return true;
    },
    connected: false,
  };

  const attempt = () => {
    if (!existsSync(sock) || !existsSync(tokenFile)) return setTimeout(attempt, 500);
    const s = createConnection(sock);
    s.on("error", () => {
      api.connected = false;
      socket = null;
      setTimeout(attempt, 1000);
    });
    s.on("connect", () => {
      const token = readFileSync(tokenFile, "utf8").trim();
      s.write(`${JSON.stringify({ type: "hello", id: id("h"), v: 1, role, token })}\n`);
      const rl = createInterface({ input: s });
      rl.on("line", (line) => {
        let m;
        try {
          m = JSON.parse(line);
        } catch {
          return;
        }
        if (m.type === "hello.ok") {
          socket = s;
          api.connected = true;
          log(role, "connected to winsol-bridge");
          onMessage({ type: "__connected" }, api);
          return;
        }
        if (m.type === "hello.err") {
          log(role, `refused: ${m.code}`);
          s.destroy();
          return;
        }
        if (m.type === "error") {
          log(role, `bridge refused a message: ${m.code}`);
          return;
        }
        Promise.resolve(onMessage(m, api)).catch((e) => log(role, "handler error:", e.message));
      });
      s.on("close", () => {
        api.connected = false;
        socket = null;
        log(role, "disconnected; retrying");
        setTimeout(attempt, 1000);
      });
    });
  };
  attempt();
  return api;
}
