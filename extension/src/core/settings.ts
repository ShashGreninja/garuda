/** WinSol's own limits and switches. Separate from the engine's caps on purpose: a compromised engine can't raise them. */
import { parseEth } from "../shared/text";
import type { DB } from "./db";

export interface Settings {
  networks: { sepolia: boolean; anvil: boolean };
  /** Largest single payment WinSol will sign. */
  perTxWei: string;
  /** Rolling 24 hours, per account, reserved + committed. */
  dailyWei: string;
  /** Rolling 7 days, per account. */
  weeklyWei: string;
  /** Most a single transaction may spend on gas (gas × maxFeePerGas). */
  gasCeilingWei: string;
  /** BatchPayer contracts the user allows `payChunk` to be sent to (EIP-7702 self-calls are always allowed). */
  batchContracts: string[];
  /** Open the approval window automatically when the engine asks for a decision. */
  autoOpenApproval: boolean;
}

export const DEFAULT_SETTINGS: Settings = {
  networks: { sepolia: true, anvil: true },
  perTxWei: parseEth("0.5")!.toString(),
  dailyWei: parseEth("1")!.toString(),
  weeklyWei: parseEth("2")!.toString(),
  gasCeilingWei: parseEth("0.01")!.toString(),
  batchContracts: [],
  autoOpenApproval: true,
};

export async function loadSettings(db: DB): Promise<Settings> {
  const s = (await db.get("meta", "settings")) as Partial<Settings> | undefined;
  return { ...DEFAULT_SETTINGS, ...(s ?? {}), networks: { ...DEFAULT_SETTINGS.networks, ...(s?.networks ?? {}) } };
}

/** True if `next` allows anything `prev` didn't (a higher limit, a new network or contract). */
export function loosens(prev: Settings, next: Settings): boolean {
  const up = (a: string, b: string) => BigInt(b) > BigInt(a);
  return (
    up(prev.perTxWei, next.perTxWei) ||
    up(prev.dailyWei, next.dailyWei) ||
    up(prev.weeklyWei, next.weeklyWei) ||
    up(prev.gasCeilingWei, next.gasCeilingWei) ||
    (!prev.networks.sepolia && next.networks.sepolia) ||
    (!prev.networks.anvil && next.networks.anvil) ||
    next.batchContracts.some((c) => !prev.batchContracts.some((p) => p.toLowerCase() === c.toLowerCase()))
  );
}
