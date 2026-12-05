"""Exercise the installed UI and native messaging using a local, scripted Planner."""

from contextlib import contextmanager, ExitStack
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import socket
import subprocess
import sys
from threading import Thread
import time

import pytest
from playwright.sync_api import expect, sync_playwright

pytestmark = [pytest.mark.e2e, pytest.mark.block("FE-EXT", "FE-BRIDGE", "PL-SERVE", "PE-SIGN")]

ROOT = Path(__file__).resolve().parents[3]
URL = "http://127.0.0.1:8545"
ALICE = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
PASSWORD = "chromium-test-wallet"
POLICY_PASSWORD = "chromium-test-policy"
EXTENSION_ID = "efbnkdiacejkfegcmcagkbiaeofljflh"
PAYMENT = 10**16


def run(*args, timeout=60, **options):
    result = subprocess.run(args, capture_output=True, text=True, timeout=timeout, **options)
    assert result.returncode == 0, result.stderr
    return result.stdout.strip()


def cast(*args):
    return run("cast", *args, "--rpc-url", URL)


@contextmanager
def process(*args, **options):
    streams = dict(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    streams.update(options)
    with subprocess.Popen(args, **streams) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def await_service(child, ready):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        assert child.poll() is None, "fixture process exited before it was ready"
        if ready():
            return
        time.sleep(0.05)
    pytest.fail("fixture process did not become ready")


def can_connect(address, family):
    with socket.socket(family) as peer:
        return peer.connect_ex(address) == 0


def set_policy_password(engine, store):
    command = shlex.join([str(engine), "--store", str(store), "password", "set"])
    with process("script", "-qec", command, "/dev/null", stdin=subprocess.PIPE,
                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
        for prompt in (b"New policy password", b"Repeat it"):
            deadline = time.monotonic() + 8
            received = b""
            while prompt not in received:
                remaining = max(0, deadline - time.monotonic())
                assert select.select([child.stdout], [], [], remaining)[0], "policy prompt timed out"
                chunk = os.read(child.stdout.fileno(), 4096)
                assert chunk, "policy password setup terminated before reading the password"
                received += chunk
            child.stdin.write(POLICY_PASSWORD.encode() + b"\n")
            child.stdin.flush()
        assert child.wait(timeout=10) == 0, "policy password setup failed"


def seed_wallet(path, keystore):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(15)
        client.connect(str(path))
        with client.makefile("r") as reader:
            def send(message):
                send.number += 1
                client.sendall((json.dumps(dict(message, id=f"seed{send.number}")) + "\n").encode())

            send.number = 0
            send({"type": "hello", "version": 2})
            assert json.loads(reader.readline())["type"] == "ready"
            requests = [
                {"intent": "wallet", "action": "add", "name": "savings"},
                {"intent": "directory", "changes": [{
                    "change": "payee_add", "name": "alice", "address": ALICE,
                    "tx_cap": "0.05", "weekly_cap": "0.1", "usdc_tx_cap": "50",
                    "usdc_weekly_cap": "100", "usdt_tx_cap": "50", "usdt_weekly_cap": "100",
                }]},
            ]
            answers = {
                "confirm": {"kind": "yes"},
                "password": {"kind": "secret", "secret": POLICY_PASSWORD},
                "keystore_file": {"kind": "keystore", "keystore": keystore},
                "keystore_password": {"kind": "secret", "secret": PASSWORD},
            }
            for request in requests:
                send({"type": "submit", "request": dict(request, requested_at=int(time.time()))})
                while True:
                    message = json.loads(reader.readline())
                    if message["type"] == "done":
                        assert message["ok"], message
                        break
                    assert message["type"] == "prompt", message
                    send({"type": "answer", "re": message["id"],
                          "answer": answers[message["prompt"]["kind"]]})


@contextmanager
def scripted_planner():
    calls = []

    class Planner(BaseHTTPRequestHandler):
        def do_POST(self):
            calls.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            content = json.dumps({
                "kind": "program", "reply": "Review the payment.",
                "script": 'pay(payees=["alice"], amounts=["0.01"])', "schemas": None,
            })
            body = json.dumps({
                "id": "chromium-test", "object": "chat.completion", "model": "scripted",
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": content}}],
            }).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    with HTTPServer(("127.0.0.1", 0), Planner) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1", calls
        finally:
            server.shutdown()
            thread.join()


def browser_fixture(tmp_path, host, engine_socket, model_url):
    config = tmp_path / "config"
    models = config / "wallet-extension"
    models.mkdir(parents=True)
    (models / "models.json").write_text(json.dumps({
        "planner": {"provider": "custom", "model": "scripted", "url": model_url},
        "extractor": None,
    }))
    manifests = tmp_path / "profile" / "NativeMessagingHosts"
    manifests.mkdir(parents=True)
    (manifests / "com.ef.wallet.json").write_text(json.dumps({
        "name": "com.ef.wallet", "description": "Test wallet", "path": str(host),
        "type": "stdio", "allowed_origins": [f"chrome-extension://{EXTENSION_ID}/"],
    }))
    return dict(os.environ, HOME=str(tmp_path), XDG_CONFIG_HOME=str(config),
                PLAYWRIGHT_BROWSERS_PATH=os.environ.get("PLAYWRIGHT_BROWSERS_PATH",
                                                        str(Path.home() / ".cache/ms-playwright")),
                XDG_STATE_HOME=str(tmp_path / "state"), WALLET_SOCKET=str(engine_socket),
                EF_PIPELINE_DIR=str(ROOT), EF_OTEL="0")


@pytest.mark.skipif(sys.platform != "linux", reason="requires Linux Chromium native-host registration")
def test_chromium_approves_only_the_payment_the_user_accepts(tmp_path):
    for tool in ("cargo", "anvil", "cast", "script"):
        if not shutil.which(tool):
            pytest.skip(f"{tool} is required for Chromium wallet E2E")
    assert not can_connect(("127.0.0.1", 8545), socket.AF_INET), "Anvil port 8545 must be free"

    policy = ROOT / "policy-engine"
    builds = [
        (policy, "policy-engine", "-p", "policy-engine"),
        (policy / "bridge", "wallet-host"),
    ]
    engine, host = [
        next(Path(record["executable"]) for line in run(
            "cargo", "build", "--locked", "--message-format=json", "--bin", binary,
            *args, cwd=workspace, timeout=300,
        ).splitlines() if (record := json.loads(line)).get("executable"))
        for workspace, binary, *args in builds
    ]
    store = tmp_path / "store.json"
    socket_path = tmp_path / "engine.sock"
    extension = ROOT / "extension"
    with ExitStack() as stack:
        playwright = stack.enter_context(sync_playwright())
        anvil = stack.enter_context(process("anvil", "--port", "8545", "--silent"))
        await_service(anvil, lambda: can_connect(("127.0.0.1", 8545), socket.AF_INET))
        # Keep the generated keystore's private response out of test output.
        mine = tmp_path / "mine"
        mine.mkdir()
        created = subprocess.run(
            ["cast", "wallet", "new", str(mine), "--unsafe-password", PASSWORD],
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, check=True, timeout=10,
        )
        match = re.search(r"Address:\s+(0x[0-9a-fA-F]{40})", created.stderr)
        assert match, "Foundry did not report the new keystore address"
        payer = match[1]
        keystore = json.loads(next(mine.iterdir()).read_text())
        cast("rpc", "anvil_setBalance", payer, hex(10**18))
        set_policy_password(engine, store)
        daemon_env = dict(os.environ, HOME=str(tmp_path), XDG_CONFIG_HOME=str(tmp_path / "config"),
                          XDG_STATE_HOME=str(tmp_path / "state"), EF_OTEL="0")
        daemon = stack.enter_context(process(
            engine, "--store", store, "--db", tmp_path / "history.db",
            "daemon", "--network", "anvil", "--socket", socket_path, env=daemon_env,
        ))
        await_service(daemon, lambda: can_connect(str(socket_path), socket.AF_UNIX))
        seed_wallet(socket_path, keystore)
        model_url, calls = stack.enter_context(scripted_planner())
        context = playwright.chromium.launch_persistent_context(
            tmp_path / "profile", channel="chromium", headless=True,
            args=[f"--disable-extensions-except={extension}", f"--load-extension={extension}"],
            env=browser_fixture(tmp_path, host, socket_path, model_url),
        )
        stack.callback(context.close)
        worker = next(iter(context.service_workers), None) or context.wait_for_event("serviceworker")
        assert worker.url == f"chrome-extension://{EXTENSION_ID}/background.js"
        # The fixture already configures the wallet, network and model.
        worker.evaluate("""() => chrome.storage.local.set({
            extension_prefs: {setup: 'done', wallet: 'savings'}
        })""")
        panel = context.new_page()
        panel.goto(f"chrome-extension://{EXTENSION_ID}/panel.html")
        send = panel.get_by_role("button", name="Send", exact=True)
        expect(panel.get_by_text("Connected", exact=True)).to_be_visible(timeout=15000)
        initial_balance = int(cast("balance", ALICE))
        initial_nonce = int(cast("nonce", payer))
        for approve in (False, True):
            expect(send).to_be_enabled(timeout=15000)
            panel.get_by_role("textbox", name="Message").fill("Send 0.01 ETH to Alice")
            with context.expect_page(timeout=15000) as opened:
                send.click()
            popup = opened.value
            popup.wait_for_url(f"chrome-extension://{EXTENSION_ID}/approve.html")
            sign = popup.get_by_role("button", name="Approve and sign")
            expect(sign).to_be_visible()
            assert int(cast("nonce", payer)) == initial_nonce
            assert int(cast("balance", ALICE)) == initial_balance
            if approve:
                popup.locator('input[type="password"]').fill(PASSWORD)
                sign.click()
            else:
                popup.get_by_role("button", name="Decline", exact=True).click()
            expect(panel.locator(".chip-s").get_by_text("Done" if approve else "Declined",
                                                       exact=True)).to_be_visible(timeout=15000)
            assert int(cast("nonce", payer)) == initial_nonce + approve
            assert int(cast("balance", ALICE)) == initial_balance + PAYMENT * approve
        assert len(calls) == 2
