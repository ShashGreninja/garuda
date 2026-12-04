#!/usr/bin/env python3
"""Write the anvil deployment file the test client reads (ZKAPI_ANVIL_MANIFEST).

Shaped like zkapi-clientd/internal/zkapi/deployments/sepolia.json, for the
local deployment. Written atomically with mode 0600 (the test client refuses
anything group- or world-readable).

usage: write_manifest.py DEPLOY_JSON SIGNING_KEYS_JSON SETUP_DIR OUTPUT
"""
import hashlib
import json
import os
import sys
import tempfile
import time

HOST = "http://127.0.0.1"
SETUP_FILES = {
    "request_proving_key_sha256": "request.pk",
    "request_verifying_key_sha256": "request.vk",
    "withdrawal_proving_key_sha256": "withdrawal.pk",
    "withdrawal_verifying_key_sha256": "withdrawal.vk",
}


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main():
    if len(sys.argv) != 5:
        raise SystemExit(__doc__)
    deploy_path, keys_path, setup_dir, output = sys.argv[1:]
    with open(deploy_path) as f:
        d = json.load(f)
    with open(keys_path) as f:
        keys = json.load(f)
    env = os.environ
    server = f"{HOST}:{env.get('SERVER_PORT', '43000')}"
    indexer = f"{HOST}:{env.get('INDEXER_PORT', '43001')}"
    provider = f"{HOST}:{env.get('PROVIDER_PORT', '43180')}"
    manifest = {
        "deployment_id": f"zkapi-native-eth-anvil-{int(time.time())}",
        "network": "anvil",
        "chain_id": 31337,
        # The client and walletd read the ETH/USD feed through rpc_url, and the
        # mock feed exists only in the feed proxy (which forwards all other calls
        # to anvil), so clients use the proxy as their chain RPC.
        "rpc_url": f"{HOST}:{env.get('FEED_PORT', '43181')}",
        "protocol_version": 2,
        "contract_address": d["vault"],
        "billing_asset": "native_eth",
        "billing_unit": "gwei",
        "billing_token_address": None,
        "native_asset_wei_per_unit": "1000000000",
        "native_price_feed_address": env["FEED_ADDRESS"],
        "native_price_feed_decimals": int(env["FEED_DECIMALS"]),
        "native_price_max_age_seconds": int(env["FEED_MAX_AGE"]),
        "demo_mint_enabled": False,
        "proof_adapter_address": d["adapter"],
        "poseidon_library_address": d["poseidon"],
        "treasury_address": d["treasury"],
        "deploy_block": d["deploy_block"],
        "protocol_server_url": server,
        "indexer_url": indexer,
        "config_url": f"{server}/config.json",
        "request_charge_cap": d["request_charge_cap"],
        "note_ttl_seconds": d["note_ttl_seconds"],
        "challenge_period_seconds": d["challenge_period_seconds"],
        "auth_scheme": "state-anchor",
        "provider": "native_leases",
        "upstreams": ["openrouter"],
        "proof_backend": "groth16_bn254",
        "proof_setup": {
            "repository_path": "protocol/setup/v2",
            "circuit_id": "zkapi-v2-note-bound-v1",
            **{field: sha256(os.path.join(setup_dir, name)) for field, name in SETUP_FILES.items()},
        },
        "clearance_signing_key": keys["clearance_signing_key"],
        "state_signing_key": keys["state_signing_key"],
        "privacy_mode": {
            "ephemeral_key_source": "openrouter",
            "issuer_url": provider,
            "verifier_url": "https://anvil-no-verifier.invalid",
            "openrouter_inference_base": f"{provider}/v1",
            "lease_ttl_seconds": int(env.get("LEASE_TTL", "300")),
        },
        "models": [],
        "limitations": [
            "Local anvil test deployment from ~/final_product/zkapi_test: fake ETH, mock provider and price feed.",
        ],
    }
    directory = os.path.dirname(os.path.abspath(output))
    fd, tmp = tempfile.mkstemp(dir=directory, prefix=".anvil-deployment-")
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump(manifest, f, indent=2)
            f.write("\n")
        os.replace(tmp, output)
    except BaseException:
        os.unlink(tmp)
        raise
    print(manifest["deployment_id"])


if __name__ == "__main__":
    main()
