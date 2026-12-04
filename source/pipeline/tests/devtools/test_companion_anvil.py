import contextlib
import json
import shlex
import shutil
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest


pytestmark = pytest.mark.integration
UNIT = Path(__file__).resolve().parents[3] / "policy-engine/scripts/ef-wallet-anvil.service"


def rpc(url, method, *params):
    data = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
    request = urllib.request.Request(url, data.encode(), {"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=1) as response:
        return json.load(response)["result"]


@contextlib.contextmanager
def start_node(command, url):
    with subprocess.Popen(command, stdout=subprocess.DEVNULL) as process:
        try:
            for _ in range(50):
                assert process.poll() is None, "Anvil exited before its RPC was ready"
                try:
                    chain_id = rpc(url, "eth_chainId")
                    break
                except (urllib.error.URLError, TimeoutError):
                    time.sleep(0.1)
            else:
                pytest.fail("Anvil RPC did not become ready")
            assert int(chain_id, 16) == 31337
            yield
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    pytest.fail("Anvil did not shut down cleanly")


@pytest.mark.skipif(shutil.which("anvil") is None, reason="Foundry Anvil is not installed")
def test_companion_node_serves_the_pinned_chain_and_preserves_balances(tmp_path):
    """Use the shipped service's Anvil arguments on an isolated port and state file."""
    unit_command = next(line for line in UNIT.read_text().splitlines() if line.startswith("ExecStart="))
    command = shlex.split(unit_command.removeprefix("ExecStart="))
    assert command[command.index("--host") + 1] == "127.0.0.1"
    assert command[command.index("--port") + 1] == "8545"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    command[0] = "anvil"
    command[command.index("--port") + 1] = str(port)
    command[command.index("--state") + 1] = str(tmp_path / "chain.json")
    url = f"http://127.0.0.1:{port}"
    address = "0x" + "11" * 20

    with start_node(command, url):
        assert rpc(url, "eth_accounts") == []
        rpc(url, "anvil_setBalance", address, "0x1234")
    with start_node(command, url):
        assert int(rpc(url, "eth_getBalance", address, "latest"), 16) == 0x1234
