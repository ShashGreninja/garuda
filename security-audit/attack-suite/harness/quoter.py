"""Quoter: a Sepolia-shaped anvil (chain id 11155111) with stub code at the Uniswap V3
addresses pinned in policy-engine/engine/src/tokens.rs, for the `rate` read. Never a real
Sepolia provider. Every call (each `cast call` the engine makes is one `eth_call`) is logged to
rpc.quoter.jsonl by its own RpcProxy.

    with Sandbox(rate=True) as sb:                   # adds it as sepolia provider "sbx"
        c = sb.client()
        c.network("use", "sepolia", rpc="sbx")       # rate answers on Sepolia only
        sb.quoter.set(amount_out=30_000_000)          # 30 USDC for whatever amount is asked
        r = c.submit({"intent": "rate", "base": "ETH", "quote": "USDC"})

The stub is one tiny contract that returns storage slots 0-3 as four words for any call:
the factory's `getPool` reads slot 0 (the pool address), the pool's `liquidity()` slot 0, the
quoter's `quoteExactInputSingle` slots 0-3 (amountOut, sqrtPriceX96After, ticks, gas). So
every fee tier finds the same pool and the same quote.
"""
from .proxies import RpcProxy
from .sandbox import rpc_call, start_anvil, kill_group

SEPOLIA_CHAIN_ID = 11_155_111
FACTORY = "0x0227628f3F023bb0B980b67D528571c95c6DaC1c"
QUOTER = "0xEd1f6473345F45b75F8179591dd5bA1888cf2FB3"
POOL = "0x00000000000000000000000000000000000900a1"
# PUSH1 k SLOAD PUSH1 32k MSTORE (k = 0..3), then RETURN 128 bytes from 0.
RETURN_SLOTS = "0x" + "600054600052" "600154602052" "600254604052" "600354606052" "60806000f3"
REVERT = "0x60006000fd"


def _word(v: int | str) -> str:
    v = int(v, 16) if isinstance(v, str) else int(v)
    return "0x" + format(v, "064x")


class Quoter:
    def __init__(self, sandbox_dir, amount_out=30_000_000, liquidity=10**18):
        self.anvil, self.rpc_url = start_anvil(sandbox_dir, SEPOLIA_CHAIN_ID)
        self.proxy = RpcProxy(self.rpc_url, sandbox_dir / "rpc.quoter.jsonl")
        for addr in (FACTORY, POOL, QUOTER):
            self.rpc("anvil_setCode", addr, RETURN_SLOTS)
        self.rpc("anvil_setStorageAt", FACTORY, _word(0), _word(POOL))
        self.set(amount_out=amount_out, liquidity=liquidity)

    def rpc(self, method, *params):
        return rpc_call(self.rpc_url, method, *params)

    def set(self, amount_out=None, liquidity=None, sqrt_price=1 << 96, ticks=1, gas=100_000):
        """Scripted answers: what the quoter returns for any amount, and the pool's liquidity
        (0 = no usable pool)."""
        if liquidity is not None:
            self.rpc("anvil_setStorageAt", POOL, _word(0), _word(liquidity))
        if amount_out is not None:
            for slot, v in enumerate((amount_out, sqrt_price, ticks, gas)):
                self.rpc("anvil_setStorageAt", QUOTER, _word(slot), _word(v))

    def revert_quotes(self):
        """The quoter reverts on every call (no usable pool)."""
        self.rpc("anvil_setCode", QUOTER, REVERT)

    def close(self):
        kill_group(self.anvil)
        self.proxy.close()
