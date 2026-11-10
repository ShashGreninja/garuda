/**
 * Decoding, signing and checking transactions. The extension never takes the engine's word for
 * what a transaction does: it decodes `unsigned` itself and signs exactly those bytes.
 */
import { secp256k1 } from "@noble/curves/secp256k1";
import {
  decodeFunctionData,
  encodeFunctionData,
  hexToBytes,
  keccak256,
  numberToHex,
  parseTransaction,
  recoverTransactionAddress,
  serializeTransaction,
  toFunctionSelector,
  type Hex,
  type TransactionSerializableEIP1559,
} from "viem";

export const PAY_CHUNK_ABI = [
  {
    type: "function",
    name: "payChunk",
    stateMutability: "payable",
    inputs: [
      { name: "chunk", type: "bytes32" },
      { name: "to", type: "address[]" },
      { name: "amounts", type: "uint256[]" },
      { name: "atomic", type: "bool" },
    ],
    outputs: [],
  },
] as const;

export const PAY_CHUNK_SELECTOR = toFunctionSelector("payChunk(bytes32,address[],uint256[],bool)");

export interface DecodedTx {
  chainId: number;
  nonce: number;
  to: string | null;
  value: bigint;
  data: Hex;
  gas: bigint;
  maxFeePerGas: bigint;
  maxPriorityFeePerGas: bigint;
  unsignedHash: Hex;
  parsed: TransactionSerializableEIP1559;
}

export type DecodeError = "not_eip1559" | "undecodable" | "noncanonical" | "already_signed" | "access_list";

export function decodeUnsigned(hex: string): { ok: true; tx: DecodedTx } | { ok: false; error: DecodeError } {
  const h = hex.toLowerCase() as Hex;
  if (!h.startsWith("0x02")) return { ok: false, error: "not_eip1559" };
  let parsed: ReturnType<typeof parseTransaction>;
  try {
    parsed = parseTransaction(h);
  } catch {
    return { ok: false, error: "undecodable" };
  }
  if (parsed.type !== "eip1559") return { ok: false, error: "not_eip1559" };
  const p = parsed as TransactionSerializableEIP1559 & { r?: Hex; s?: Hex; yParity?: number; v?: bigint };
  if (p.r !== undefined || p.s !== undefined || p.yParity !== undefined || p.v !== undefined) {
    return { ok: false, error: "already_signed" };
  }
  if (p.accessList && p.accessList.length > 0) return { ok: false, error: "access_list" };
  if (p.chainId === undefined || p.nonce === undefined || p.gas === undefined || p.maxFeePerGas === undefined) {
    return { ok: false, error: "undecodable" };
  }
  // Re-encoding must give back the exact bytes, so nothing can hide in a non-standard encoding.
  if (serializeTransaction(p).toLowerCase() !== h) return { ok: false, error: "noncanonical" };
  return {
    ok: true,
    tx: {
      chainId: p.chainId,
      nonce: p.nonce,
      to: p.to ?? null,
      value: p.value ?? 0n,
      data: (p.data ?? "0x") as Hex,
      gas: p.gas,
      maxFeePerGas: p.maxFeePerGas,
      maxPriorityFeePerGas: p.maxPriorityFeePerGas ?? 0n,
      unsignedHash: keccak256(h),
      parsed: p,
    },
  };
}

export interface PayChunk {
  chunk: Hex;
  to: readonly string[];
  amounts: readonly bigint[];
  atomic: boolean;
}

/** Decodes `payChunk` calldata, or null if it isn't exactly that call (no trailing bytes). */
export function decodePayChunk(data: Hex): PayChunk | null {
  if (!data.toLowerCase().startsWith(PAY_CHUNK_SELECTOR)) return null;
  try {
    const d = decodeFunctionData({ abi: PAY_CHUNK_ABI, data });
    const [chunk, to, amounts, atomic] = d.args;
    const again = encodeFunctionData({ abi: PAY_CHUNK_ABI, functionName: "payChunk", args: [chunk, to, amounts, atomic] });
    if (again.toLowerCase() !== data.toLowerCase()) return null;
    return { chunk, to, amounts, atomic };
  } catch {
    return null;
  }
}

/** Signs the decoded transaction with `pk` and returns the raw signed transaction. */
export function signDecoded(tx: DecodedTx, pk: Uint8Array): Hex {
  const digest = hexToBytes(keccak256(serializeTransaction(tx.parsed)));
  const sig = secp256k1.sign(digest, pk, { lowS: true });
  digest.fill(0);
  return serializeTransaction(tx.parsed, {
    r: numberToHex(sig.r, { size: 32 }),
    s: numberToHex(sig.s, { size: 32 }),
    yParity: sig.recovery,
  });
}

/** The address that signed `raw`. */
export function signerOf(raw: Hex): Promise<string> {
  return recoverTransactionAddress({ serializedTransaction: raw as never });
}
