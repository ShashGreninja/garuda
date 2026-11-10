/**
 * Text and number helpers shared by the core and the pages.
 *
 * `clean` is applied to every piece of untrusted text before display: it removes control
 * characters, bidirectional overrides and other invisible format characters, so pipeline text
 * can't reorder what the user sees or hide content. Pages render it as plain text only.
 */
import { getAddress } from "viem";

// Cc (except \n and \t), Cf (format: bidi overrides, zero-width), Co (private use), Cs, line/para separators.
const UNSAFE_RANGES: [number, number][] = [
  [0x0000, 0x0008], [0x000b, 0x001f], [0x007f, 0x009f], [0x00ad, 0x00ad], [0x061c, 0x061c],
  [0x115f, 0x1160], [0x17b4, 0x17b5], [0x180b, 0x180f], [0x200b, 0x200f], [0x202a, 0x202e],
  [0x2028, 0x2029], [0x2060, 0x206f], [0x3164, 0x3164], [0xfe00, 0xfe0f], [0xfeff, 0xfeff],
  [0xffa0, 0xffa0], [0xfff0, 0xfffb], [0xe0000, 0xe0fff], [0xf0000, 0x10ffff],
];
const hex = (n: number) => `\\u{${n.toString(16)}}`;
const UNSAFE = new RegExp(`[${UNSAFE_RANGES.map(([a, b]) => (a === b ? hex(a) : `${hex(a)}-${hex(b)}`)).join("")}]`, "gu");

export function clean(text: string, max = 4000): string {
  return text.normalize("NFKC").replace(UNSAFE, "").slice(0, max);
}

/** Exact decimal ETH from wei, without floats. Trailing zeros trimmed. */
export function formatEth(wei: bigint): string {
  const neg = wei < 0n;
  const w = neg ? -wei : wei;
  const whole = w / 10n ** 18n;
  const frac = (w % 10n ** 18n).toString().padStart(18, "0").replace(/0+$/, "");
  return `${neg ? "-" : ""}${whole}${frac ? `.${frac}` : ""}`;
}

/** Parses a decimal ETH string to wei. Returns null for anything that isn't a plain positive decimal with ≤ 18 places. */
export function parseEth(s: string): bigint | null {
  const m = /^(0|[1-9][0-9]{0,20})(?:\.([0-9]{1,18}))?$/.exec(s.trim());
  if (!m) return null;
  const whole = BigInt(m[1] ?? "0");
  const frac = BigInt((m[2] ?? "").padEnd(18, "0"));
  return whole * 10n ** 18n + frac;
}

/** EIP-55 checksummed address. */
export function checksum(address: string): string {
  return getAddress(address);
}

/** "0x1234 5678 …" groups of four after 0x, for reading a full address aloud. */
export function groupAddress(address: string): string {
  const a = checksum(address);
  return `0x ${a.slice(2).match(/.{1,4}/g)!.join(" ")}`;
}

export function sameAddress(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase();
}

/** Random id matching the protocol's id format. */
export function newId(prefix: string): string {
  const b = new Uint8Array(9);
  crypto.getRandomValues(b);
  const s = Array.from(b, (x) => x.toString(36).padStart(2, "0")).join("");
  return `${prefix}-${s}`;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(bin);
}

export function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}
