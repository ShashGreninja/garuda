/**
 * The key vault.
 *
 * - Encryption: scrypt(password) → AES-256-GCM (WebCrypto), with a fixed associated-data label.
 * - Contents (binary, never JSON, so no key ever becomes a JS string): the 64-byte BIP-39 seed
 *   (if the vault was created or imported from a seed phrase) and any imported private keys.
 *   The seed phrase itself is shown once at creation and not stored.
 * - Every secret buffer is wiped (`fill(0)`) as soon as it has been used. There is no unlocked
 *   session: `withPrivateKey` decrypts, runs one callback, and wipes (DECISIONS D5).
 *
 * JS can't guarantee that copies made inside libraries or the engine's GC are wiped; see
 * INADEQUACIES.
 */
import { secp256k1 } from "@noble/curves/secp256k1";
import { scryptAsync } from "@noble/hashes/scrypt";
import { keccak_256 } from "@noble/hashes/sha3";
import { HDKey } from "@scure/bip32";
import { generateMnemonic, mnemonicToSeedSync, validateMnemonic } from "@scure/bip39";
import { wordlist } from "@scure/bip39/wordlists/english";
import { getAddress } from "viem";
import { base64ToBytes, bytesToBase64 } from "../shared/text";
import type { VaultRecord } from "./db";

export interface KdfParams {
  N: number;
  r: number;
  p: number;
}

/** ~128 MiB and about a second per attempt on a laptop. Tests pass smaller parameters. */
export const DEFAULT_KDF: KdfParams = { N: 2 ** 17, r: 8, p: 1 };
export const MIN_PASSWORD = 10;
const AAD = new TextEncoder().encode("winsol-vault-v1");
/** WebCrypto wants ArrayBuffer-backed views; ours always are. */
const ab = (u: Uint8Array) => u as Uint8Array<ArrayBuffer>;

export class WrongPassword extends Error {
  constructor() {
    super("wrong vault password");
  }
}

export interface AccountRef {
  kind: "derived" | "imported";
  index: number;
  address: string;
}

interface Secrets {
  seed: Uint8Array | null;
  imported: Uint8Array[];
}

export function derivationPath(index: number): string {
  return `m/44'/60'/0'/0/${index}`;
}

export function addressFromPrivateKey(pk: Uint8Array): string {
  const pub = secp256k1.getPublicKey(pk, false);
  const h = keccak_256(pub.subarray(1));
  const hex = Array.from(h.subarray(12), (b) => b.toString(16).padStart(2, "0")).join("");
  pub.fill(0);
  return getAddress(`0x${hex}`);
}

function deriveKey(seed: Uint8Array, index: number): Uint8Array {
  const root = HDKey.fromMasterSeed(seed);
  const child = root.derive(derivationPath(index));
  const pk = child.privateKey;
  if (!pk) throw new Error("derivation produced no private key");
  const copy = new Uint8Array(pk);
  child.wipePrivateData();
  root.wipePrivateData();
  return copy;
}

// ---- binary encoding of the secrets ----------------------------------------------------
function encodeSecrets(s: Secrets): Uint8Array {
  const seedLen = s.seed ? s.seed.length : 0;
  if (seedLen !== 0 && seedLen !== 64) throw new Error("seed must be 64 bytes");
  if (s.imported.length > 255) throw new Error("too many imported keys");
  const out = new Uint8Array(3 + seedLen + 32 * s.imported.length);
  out[0] = 1;
  out[1] = seedLen;
  if (s.seed) out.set(s.seed, 2);
  out[2 + seedLen] = s.imported.length;
  s.imported.forEach((k, i) => {
    if (k.length !== 32) throw new Error("private keys are 32 bytes");
    out.set(k, 3 + seedLen + 32 * i);
  });
  return out;
}

function decodeSecrets(b: Uint8Array): Secrets {
  if (b[0] !== 1) throw new Error("unknown vault format");
  const seedLen = b[1] ?? 0;
  const seed = seedLen ? b.slice(2, 2 + seedLen) : null;
  const n = b[2 + seedLen] ?? 0;
  const imported: Uint8Array[] = [];
  for (let i = 0; i < n; i++) imported.push(b.slice(3 + seedLen + 32 * i, 3 + seedLen + 32 * (i + 1)));
  return { seed, imported };
}

function wipe(s: Secrets): void {
  s.seed?.fill(0);
  for (const k of s.imported) k.fill(0);
}

// ---- encryption ----------------------------------------------------------------------
async function aesKey(password: string, salt: Uint8Array, kdf: KdfParams): Promise<CryptoKey> {
  const dk = await scryptAsync(password.normalize("NFKC"), salt, { ...kdf, dkLen: 32 });
  try {
    return await crypto.subtle.importKey("raw", ab(dk), "AES-GCM", false, ["encrypt", "decrypt"]);
  } finally {
    dk.fill(0);
  }
}

async function seal(s: Secrets, password: string, kdf: KdfParams, prev?: VaultRecord): Promise<VaultRecord> {
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const key = await aesKey(password, salt, kdf);
  const plain = encodeSecrets(s);
  try {
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: AAD }, key, ab(plain)));
    return {
      v: 1,
      kdf: { name: "scrypt", ...kdf, dkLen: 32, salt: bytesToBase64(salt) },
      iv: bytesToBase64(iv),
      ct: bytesToBase64(ct),
      createdAt: prev?.createdAt ?? Date.now(),
      backedUp: prev?.backedUp ?? false,
      hasSeed: s.seed !== null,
    };
  } finally {
    plain.fill(0);
  }
}

async function open(rec: VaultRecord, password: string): Promise<Secrets> {
  const { N, r, p } = rec.kdf;
  const key = await aesKey(password, base64ToBytes(rec.kdf.salt), { N, r, p });
  let plain: Uint8Array;
  try {
    plain = new Uint8Array(
      await crypto.subtle.decrypt(
        { name: "AES-GCM", iv: ab(base64ToBytes(rec.iv)), additionalData: AAD },
        key,
        ab(base64ToBytes(rec.ct)),
      ),
    );
  } catch {
    throw new WrongPassword();
  }
  try {
    return decodeSecrets(plain);
  } finally {
    plain.fill(0);
  }
}

// ---- operations ------------------------------------------------------------------------
export function checkPassword(password: string): string | null {
  if (password.length < MIN_PASSWORD) return `The vault password must be at least ${MIN_PASSWORD} characters.`;
  if (password.length > 256) return "The vault password is too long.";
  return null;
}

/** New vault from a fresh 12-word seed phrase. Returns the phrase once, for the backup step. */
export async function createVault(password: string, kdf = DEFAULT_KDF) {
  const mnemonic = generateMnemonic(wordlist, 128);
  const seed = mnemonicToSeedSync(mnemonic);
  try {
    const pk = deriveKey(seed, 0);
    const address = addressFromPrivateKey(pk);
    pk.fill(0);
    const record = await seal({ seed, imported: [] }, password, kdf);
    return { record, mnemonic, account: { kind: "derived", index: 0, address } satisfies AccountRef };
  } finally {
    seed.fill(0);
  }
}

export async function importMnemonic(password: string, mnemonic: string, kdf = DEFAULT_KDF) {
  const phrase = mnemonic.trim().toLowerCase().split(/\s+/).join(" ");
  if (!validateMnemonic(phrase, wordlist)) throw new Error("That isn't a valid 12 or 24 word seed phrase.");
  const seed = mnemonicToSeedSync(phrase);
  try {
    const pk = deriveKey(seed, 0);
    const address = addressFromPrivateKey(pk);
    pk.fill(0);
    const record = await seal({ seed, imported: [] }, password, kdf);
    return { record, account: { kind: "derived", index: 0, address } satisfies AccountRef };
  } finally {
    seed.fill(0);
  }
}

function parsePrivateKey(hex: string): Uint8Array {
  const h = hex.trim().replace(/^0x/i, "");
  if (!/^[0-9a-fA-F]{64}$/.test(h)) throw new Error("A private key is 64 hex characters.");
  const b = new Uint8Array(32);
  for (let i = 0; i < 32; i++) b[i] = parseInt(h.slice(2 * i, 2 * i + 2), 16);
  if (!secp256k1.utils.isValidPrivateKey(b)) {
    b.fill(0);
    throw new Error("That private key is out of range.");
  }
  return b;
}

export async function importPrivateKey(password: string, hex: string, kdf = DEFAULT_KDF) {
  const pk = parsePrivateKey(hex);
  try {
    const address = addressFromPrivateKey(pk);
    const record = await seal({ seed: null, imported: [pk] }, password, kdf);
    return { record, account: { kind: "imported", index: 0, address } satisfies AccountRef };
  } finally {
    pk.fill(0);
  }
}

/** Address of derived account `index` (needs the password, because the seed is encrypted). */
export async function deriveAddress(rec: VaultRecord, password: string, index: number): Promise<string> {
  const s = await open(rec, password);
  try {
    if (!s.seed) throw new Error("This vault has no seed phrase; import another key instead.");
    const pk = deriveKey(s.seed, index);
    try {
      return addressFromPrivateKey(pk);
    } finally {
      pk.fill(0);
    }
  } finally {
    wipe(s);
  }
}

/** Adds an imported private key and re-seals the vault. */
export async function addImportedKey(rec: VaultRecord, password: string, hex: string, kdf = DEFAULT_KDF) {
  const s = await open(rec, password);
  const pk = parsePrivateKey(hex);
  try {
    const address = addressFromPrivateKey(pk);
    s.imported.push(pk);
    const record = await seal(s, password, kdf, rec);
    return { record, account: { kind: "imported", index: s.imported.length - 1, address } satisfies AccountRef };
  } finally {
    wipe(s);
    pk.fill(0);
  }
}

/** Throws WrongPassword if the password doesn't open the vault. */
export async function verifyPassword(rec: VaultRecord, password: string): Promise<void> {
  wipe(await open(rec, password));
}

/**
 * Decrypts the vault, hands the account's private key to `fn`, and wipes everything after,
 * whether `fn` succeeds or throws. The key's address is checked against the account first.
 */
export async function withPrivateKey<T>(
  rec: VaultRecord,
  password: string,
  account: AccountRef,
  fn: (pk: Uint8Array) => T | Promise<T>,
): Promise<T> {
  const s = await open(rec, password);
  let pk: Uint8Array | null = null;
  try {
    if (account.kind === "derived") {
      if (!s.seed) throw new Error("vault has no seed");
      pk = deriveKey(s.seed, account.index);
    } else {
      const k = s.imported[account.index];
      if (!k) throw new Error("imported key not found");
      pk = new Uint8Array(k);
    }
    if (addressFromPrivateKey(pk).toLowerCase() !== account.address.toLowerCase()) {
      throw new Error("vault key does not match the account");
    }
    return await fn(pk);
  } finally {
    pk?.fill(0);
    wipe(s);
  }
}
