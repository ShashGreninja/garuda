import { generateMnemonic } from "@scure/bip39";
import { wordlist } from "@scure/bip39/wordlists/english";
import { secp256k1 } from "@noble/curves/secp256k1";
import { describe, expect, it } from "vitest";
import {
  addImportedKey,
  addressFromPrivateKey,
  createVault,
  deriveAddress,
  importMnemonic,
  importPrivateKey,
  withPrivateKey,
  WrongPassword,
} from "../src/core/vault";
import { FAST_KDF, PASSWORD } from "./helpers";

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");

describe("vault", () => {
  it("creates a 12-word wallet and signs only with the right password", async () => {
    const { record, mnemonic, account } = await createVault(PASSWORD, FAST_KDF);
    expect(mnemonic.split(" ")).toHaveLength(12);
    expect(record.ct).not.toContain(mnemonic);
    const seen = await withPrivateKey(record, PASSWORD, account, (pk) => addressFromPrivateKey(pk));
    expect(seen).toBe(account.address);
    await expect(withPrivateKey(record, "wrong password!!", account, () => 1)).rejects.toBeInstanceOf(WrongPassword);
  });

  it("wipes the key after use", async () => {
    const { record, account } = await createVault(PASSWORD, FAST_KDF);
    let kept: Uint8Array | null = null;
    await withPrivateKey(record, PASSWORD, account, (pk) => {
      kept = pk;
    });
    expect(kept!.every((b) => b === 0)).toBe(true);
  });

  it("imports a seed phrase deterministically and derives more accounts", async () => {
    const phrase = generateMnemonic(wordlist, 128);
    const a = await importMnemonic(PASSWORD, phrase, FAST_KDF);
    const b = await importMnemonic("another password", ` ${phrase.toUpperCase()} `, FAST_KDF);
    expect(a.account.address).toBe(b.account.address);
    const second = await deriveAddress(a.record, PASSWORD, 1);
    expect(second).not.toBe(a.account.address);
    await expect(importMnemonic(PASSWORD, "not a real phrase at all", FAST_KDF)).rejects.toThrow();
  });

  it("imports raw keys and refuses a key that doesn't match the account", async () => {
    const k1 = secp256k1.utils.randomPrivateKey();
    const k2 = secp256k1.utils.randomPrivateKey();
    const v1 = await importPrivateKey(PASSWORD, hex(k1), FAST_KDF);
    expect(v1.account.address).toBe(addressFromPrivateKey(k1));
    const v2 = await addImportedKey(v1.record, PASSWORD, `0x${hex(k2)}`, FAST_KDF);
    expect(v2.account.index).toBe(1);
    const got = await withPrivateKey(v2.record, PASSWORD, v2.account, (pk) => addressFromPrivateKey(pk));
    expect(got).toBe(addressFromPrivateKey(k2));
    await expect(
      withPrivateKey(v2.record, PASSWORD, { ...v2.account, address: v1.account.address }, () => 1),
    ).rejects.toThrow(/does not match/);
    await expect(importPrivateKey(PASSWORD, "1234", FAST_KDF)).rejects.toThrow();
  });
});
