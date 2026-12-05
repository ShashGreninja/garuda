#!/usr/bin/env python3
"""Deploy the zkAPI native-ETH vault on the local anvil chain (test only).

Deploys Bn254Poseidon, Groth16ProofAdapter and ZkApiVault from the forge
artifacts in protocol/contracts/out, linking the Poseidon library into the
vault the same way upstream's v2 acceptance test does. Transactions are sent
with eth_sendTransaction from anvil's unlocked dev accounts: no private key is
read, passed or printed.

Prints one JSON object: addresses, deploy block and the accounts used.
"""
import json
import sys
import time
import urllib.request

RPC = "http://127.0.0.1:8545"
CHAIN_ID = 31337


def rpc(method, params=None):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or []}).encode()
    req = urllib.request.Request(RPC, body, {"content-type": "application/json"})
    # Plain loopback only: never follow environment proxies.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(req, timeout=30) as res:
        reply = json.load(res)
    if "error" in reply:
        raise SystemExit(f"{method}: {reply['error']}")
    return reply["result"]


def word(value):
    if isinstance(value, str):
        value = int(value, 16)
    if value < 0 or value >= 1 << 256:
        raise SystemExit(f"constructor value out of range: {value}")
    return f"{value:064x}"


def artifact(out_dir, name):
    with open(f"{out_dir}/{name}.sol/{name}.json") as f:
        return json.load(f)


def link(art, addresses):
    code = art["bytecode"]["object"]
    for source, libs in (art["bytecode"].get("linkReferences") or {}).items():
        for name, refs in libs.items():
            address = addresses[f"{source}:{name}"]
            for ref in refs:
                assert ref["length"] == 20
                start = 2 + ref["start"] * 2
                code = code[:start] + address[2:].lower() + code[start + 40:]
    if "__" in code:
        raise SystemExit("unlinked library left in bytecode")
    return code


def deploy(sender, code, label):
    tx = rpc("eth_sendTransaction", [{"from": sender, "data": code, "gas": hex(30_000_000)}])
    for _ in range(120):
        receipt = rpc("eth_getTransactionReceipt", [tx])
        if receipt:
            if receipt["status"] != "0x1" or not receipt.get("contractAddress"):
                raise SystemExit(f"{label} deployment reverted ({tx})")
            return receipt["contractAddress"], int(receipt["blockNumber"], 16)
        time.sleep(0.25)
    raise SystemExit(f"{label} deployment not mined")


def main():
    if len(sys.argv) != 5:
        raise SystemExit("usage: deploy.py OUT_DIR SIGNING_KEYS_JSON REQUEST_CHARGE_CAP CHALLENGE_PERIOD_SECONDS")
    out_dir, keys_path, cap, challenge = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    if int(rpc("eth_chainId"), 16) != CHAIN_ID:
        raise SystemExit("the RPC at 127.0.0.1:8545 is not chain 31337")
    with open(keys_path) as f:
        keys = json.load(f)
    accounts = rpc("eth_accounts")
    deployer, treasury = accounts[0], accounts[3]
    note_ttl = 30 * 86400

    poseidon, _ = deploy(deployer, link(artifact(out_dir, "Bn254Poseidon"), {}), "Bn254Poseidon")
    adapter_art = artifact(out_dir, "Groth16ProofAdapter")
    if any(item.get("type") == "constructor" and item.get("inputs") for item in adapter_art["abi"]):
        raise SystemExit("Groth16ProofAdapter now takes constructor arguments; update deploy.py")
    adapter, _ = deploy(deployer, link(adapter_art, {}), "Groth16ProofAdapter")
    vault_art = artifact(out_dir, "ZkApiVault")
    code = link(vault_art, {"src/libraries/Bn254Poseidon.sol:Bn254Poseidon": poseidon})
    # constructor(billingToken, treasury, noteTtl, challengePeriod, requestChargeCap,
    #             proofAdapter, stateX, stateY, clearanceX, clearanceY, owner)
    # billingToken = 0 makes it a native ETH vault (one billing unit = 1 gwei).
    args = [0, treasury, note_ttl, challenge, cap, adapter,
            keys["state_signing_key"]["x"], keys["state_signing_key"]["y"],
            keys["clearance_signing_key"]["x"], keys["clearance_signing_key"]["y"], deployer]
    vault, block = deploy(deployer, code + "".join(word(a) for a in args), "ZkApiVault")
    print(json.dumps({
        "vault": vault, "poseidon": poseidon, "adapter": adapter, "deploy_block": block,
        "deployer": deployer, "treasury": treasury, "note_ttl_seconds": note_ttl,
        "challenge_period_seconds": challenge, "request_charge_cap": cap,
    }))


if __name__ == "__main__":
    main()
