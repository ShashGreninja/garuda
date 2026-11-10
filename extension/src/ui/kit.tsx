/** Small shared components. Every piece of text is rendered as text: no HTML injection paths. */
import type { ComponentChildren } from "preact";
import { formatEth, groupAddress } from "../shared/text";
import type { BridgeView } from "../shared/ui";

export function Lights({ bridge }: { bridge: BridgeView | undefined }) {
  const b = bridge;
  const light = (name: string, on: boolean) => (
    <span class={`light ${on ? "on" : "off"}`}>
      <span class={`dot${on ? "" : " off"}`} />
      {name}
    </span>
  );
  return (
    <div class="lights" title={b?.lastError ?? ""}>
      {light("BRIDGE", !!b?.port)}
      {light("AI", b?.pipeline === "connected")}
      {light("ENGINE", b?.engine === "connected")}
    </div>
  );
}

export function Brand({ sub }: { sub?: string | undefined }) {
  return (
    <div class="brand">
      <span class="mark">W</span>
      <span>
        Win<em>Sol</em>
      </span>
      {sub ? <small>{sub}</small> : null}
    </div>
  );
}

export function Top({ sub, children }: { sub?: string; children?: ComponentChildren }) {
  return (
    <header class="top">
      <Brand sub={sub} />
      {children}
    </header>
  );
}

export function Addr({ address, small }: { address: string; small?: boolean }) {
  let shown = address;
  try {
    shown = groupAddress(address);
  } catch {
    // shown raw if it doesn't parse
  }
  return <div class={`addr${small ? " sm" : ""}`}>{shown}</div>;
}

export function Eth({ wei, big, hero }: { wei: string | bigint; big?: boolean; hero?: boolean }) {
  const s = formatEth(typeof wei === "bigint" ? wei : BigInt(wei));
  if (big || hero) {
    return (
      <div class={hero ? "hero" : "amount"}>
        {s}
        <small>ETH</small>
      </div>
    );
  }
  return <span>{s} ETH</span>;
}

export function Err({ msg }: { msg: string | null }) {
  return msg ? (
    <div class="err" role="alert">
      <span>{msg}</span>
    </div>
  ) : null;
}

export function Ok({ msg }: { msg: string | null }) {
  return msg ? <div class="ok">{msg}</div> : null;
}

export function capPercent(used: string | undefined, cap: string | undefined): number | null {
  if (!used || !cap) return null;
  const c = BigInt(cap);
  if (c === 0n) return 100;
  return Number((BigInt(used) * 1000n) / c) / 10;
}
