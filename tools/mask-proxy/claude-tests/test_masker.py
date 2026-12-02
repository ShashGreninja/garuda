"""Unit tests for masker.py: what is masked, redacted and restored. Throwaway values only.

    cd tools/mask-proxy/claude-tests && uv run --project ../claude pytest -q
"""

from __future__ import annotations

import json
import os
import re
import time

import pytest

from testdata import ADDR, KEY, SEED, TX, sse

pytestmark = pytest.mark.unit

# ---- requests ---------------------------------------------------------------


def test_masks_wallet_values_and_restores_them(m):
    text = f"pay Rahul Sharma 0.01 to {ADDR}, tx {TX}, mail rahul@example.com, ens vitalik.eth, call +44 20 7946 0958"
    masked, secrets, n = m.mask_text(text)
    for real in (ADDR, TX, "Rahul Sharma", "rahul@example.com", "vitalik.eth", "+44 20 7946 0958"):
        assert real not in masked
    assert secrets == [] and n == 6
    assert m.table.restore(masked) == text


def test_same_value_same_token_any_case_and_across_restarts(m, tmp_path):
    from masker import Masker, Table, Words

    a, _, _ = m.mask_text(f"to {ADDR}")
    b, _, _ = m.mask_text(f"to {ADDR.lower()}")
    assert a == b
    again = Masker(table=Table(tmp_path / "table.json"), words=Words(tmp_path / "words.txt"), ner=False)
    assert again.mask_text(f"to {ADDR}")[0] == a


def test_tokens_do_not_look_like_addresses(m):
    masked, _, _ = m.mask_text(f"to {ADDR}")
    assert "0x" not in masked and masked.startswith("to <ETH_ADDRESS_")


def test_leaves_timestamps_ports_and_code_alone(m):
    text = "ts 1700000000, port 4000, read_repo_eth, file pay.json, Pipeline, Git"
    assert m.mask_text(text)[0] == text


def test_amounts_in_typed_text_mask_the_number_and_keep_the_unit(m):
    masked, _, _ = m.mask_text("pay 0.05 ETH, then 3 ether and 20 gwei; 1,000 wei too", typed=True)
    assert "0.05" not in masked and " 3 " not in masked and "20" not in masked and "1,000" not in masked
    assert masked.startswith("pay <AMOUNT_") and masked.count("<AMOUNT_") == 4
    assert " ETH" in masked and " ether" in masked and " gwei" in masked and " wei" in masked
    assert m.table.restore(masked) == "pay 0.05 ETH, then 3 ether and 20 gwei; 1,000 wei too"


@pytest.mark.parametrize("text", ["5 eth", "5 Eth", "x 5 ETH", "5 bitcoine", "5 bitcoin", "0.3 BTC", "2 bitcoins",
                                  "100 sats", "50 usdc", "12ETH", "1,500 usdt", "3 satoshis"])
def test_crypto_amounts_any_case_plural_or_typo(m, text):
    masked, _, n = m.mask_text(text, typed=True)
    number = re.search(r"[\d.,]*\d", text).group(0)
    assert n == 1 and number not in masked.replace("<AMOUNT_", "<"), masked


@pytest.mark.parametrize("text", ["5 apples", "port 4000", "3 ethernet cables", "2 solutions", "4 daily runs",
                                  "10 ethics classes", "7 bitcoinvestors"])
def test_numbers_without_a_crypto_unit_stay(m, text):
    assert m.mask_text(text, typed=True)[0] == text


def test_numbers_without_an_eth_unit_are_left_alone(m):
    text = "block 1700000000, 5 apples, port 4000, v1.2 eth_call, 0x5eth"
    assert m.mask_text(text, typed=True)[0] == text


def test_amounts_only_in_what_you_type_not_in_context(m):
    body = {
        "system": "the weekly cap is 10 eth",
        "messages": [
            {"role": "user", "content": [
                {"type": "text", "text": "<system-reminder>\nCLAUDE.md: test with 0.01 eth\n</system-reminder>"},
                {"type": "text", "text": "pay huzaim 5 eth"},
            ]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "mcp__wallet__balance", "input": {"amount": "7 eth"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "balance 42 eth"}]},
        ],
    }
    m.mask_request(body)
    assert "10 eth" in body["system"][0]["text"]
    assert "0.01 eth" in body["messages"][0]["content"][0]["text"]
    assert "5 eth" not in body["messages"][0]["content"][1]["text"]
    assert body["messages"][1]["content"][0]["input"] == {"amount": "7 eth"}
    assert body["messages"][2]["content"][0]["content"] == "balance 42 eth"


def test_amount_placeholder_restores_to_a_bare_number_in_a_tool_call(m):
    masked, _, _ = m.mask_text("pay 0.25 eth", typed=True)
    token = masked.split()[1]
    reply = {"type": "message", "content": [{"type": "tool_use", "id": "x", "name": "Write",
                                             "input": {"content": json.dumps({"script": f"pay(to, {token})"})}}]}
    m.restore_message(reply)
    assert json.loads(reply["content"][0]["input"]["content"])["script"] == "pay(to, 0.25)"


@pytest.mark.parametrize("stream", [True, False])
def test_amounts_stay_masked_when_claude_code_sends_the_reply_back(m, stream):
    turn1 = {"messages": [{"role": "user", "content": "pay huzaim 5 eth"}]}
    m.mask_request(turn1)
    amount = [t for t, v in m.tokens_in(turn1["messages"][0]["content"]) if v == "5"][0]
    up_text = f"Paying {amount} eth now."
    up_input = {"content": json.dumps({"script": f"pay(to, {amount})"})}
    if stream:
        r = m.stream_restorer()
        r.feed(sse("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}))
        r.feed(sse("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": up_text}}))
        r.feed(sse("content_block_stop", {"type": "content_block_stop", "index": 0}))
        r.feed(sse("content_block_start", {"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t", "name": "Write", "input": {}}}))
        r.feed(sse("content_block_delta", {"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": json.dumps(up_input)}}))
        r.feed(sse("content_block_stop", {"type": "content_block_stop", "index": 1}))
        r.finish()
        m.remember_stream(r.blocks())
        got_text, got_input = "Paying 5 eth now.", json.loads(r.blocks()[1]["delivered"])
    else:
        reply = {"type": "message", "content": [{"type": "text", "text": up_text},
                                               {"type": "tool_use", "id": "t", "name": "Write", "input": dict(up_input)}]}
        m.restore_message(reply)
        got_text, got_input = reply["content"][0]["text"], reply["content"][1]["input"]
    assert got_text == "Paying 5 eth now." and "pay(to, 5)" in got_input["content"]

    # turn 2: Claude Code sends that reply back as history
    turn2 = {"messages": [
        {"role": "user", "content": "pay huzaim 5 eth"},
        {"role": "assistant", "content": [{"type": "text", "text": got_text},
                                          {"type": "tool_use", "id": "t", "name": "Write", "input": got_input}]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "written"}]},
    ]}
    m.mask_request(turn2)
    assistant = turn2["messages"][1]["content"]
    assert assistant[0]["text"] == up_text
    assert assistant[1]["input"] == up_input
    assert m.leaks(json.dumps(turn2["messages"])) == []


def test_amounts_in_claude_text_are_masked_even_without_memory(m):
    body = {"messages": [{"role": "assistant", "content": [{"type": "text", "text": "You have 5 eth left"}]}]}
    m.mask_request(body)
    assert "5 eth" not in body["messages"][0]["content"][0]["text"]


def test_leak_check_for_amounts_ignores_bare_numbers_and_context(m):
    masked, _, _ = m.mask_text("pay 3 eth", typed=True)
    token = masked.split()[1]
    assert m.leaks(f"{masked} line 3, <system-reminder>cap 3 eth</system-reminder>") == []
    assert m.leaks("oops pay 3 eth") == [token]


def test_redacts_labelled_private_key_for_good(m):
    for text in (f"PRIVATE_KEY=0x{KEY}", f"my private key is {KEY}", f"ETH_KEY: 0x{KEY}"):
        masked, secrets, _ = m.mask_text(text)
        assert KEY not in masked and "[REDACTED_PRIVATE_KEY]" in masked and secrets == ["private key"]
        assert KEY not in m.table.restore(masked)  # nothing to restore it from
    assert KEY not in json.dumps(m.table.token_to_real)


def test_redacts_api_tokens(m):
    fake = "A1b2C3d4E5f6G7h8I9j0K1l2"
    for text in (f"GH=ghp_{fake}", f"key sk-{fake}", f"Authorization: Bearer {fake}", "AKIAABCDEFGHIJKLMNOP"):
        masked, secrets, _ = m.mask_text(text)
        assert fake not in masked and "AKIAABCD" not in masked and "[REDACTED_API_TOKEN]" in masked, text
        assert secrets == ["API token"]
    assert m.mask_text("task-runner sk-short")[0] == "task-runner sk-short"


def test_redacts_seed_phrase(m):
    for text in (SEED, "1. " + SEED.replace(" ", "\n2. "), json.dumps(SEED.split())):
        masked, secrets, _ = m.mask_text(text)
        assert "abandon" not in masked and secrets == ["seed phrase"], text


def test_eleven_bip39_words_are_not_a_seed(m):
    text = " ".join(SEED.split()[:11])
    assert m.mask_text(text)[0] == text


def test_words_file_is_reread_when_it_changes(m, tmp_path):
    assert m.mask_text("hello Priya")[0] == "hello Priya"
    time.sleep(0.01)
    (tmp_path / "words.txt").write_text("Priya\n")
    os.utime(tmp_path / "words.txt", (time.time() + 5, time.time() + 5))
    assert "Priya" not in m.mask_text("hello Priya")[0]


def test_request_walks_system_text_tool_use_and_tool_result_but_not_thinking(m):
    body = {
        "system": f"owner rahul@example.com",
        "tools": [{"name": "Bash", "description": f"example {ADDR}"}],
        "messages": [
            {"role": "user", "content": f"pay {ADDR}"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "think <ETH_ADDRESS_1>", "signature": "s"},
                {"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": f"cast balance {ADDR}"}},
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t", "content": [{"type": "text", "text": f"PRIVATE_KEY={KEY} Shashwat"}]},
            ]},
        ],
    }
    stats = m.mask_request(body)
    sent = json.dumps(body["system"]) + json.dumps(body["messages"])
    for real in (ADDR, "rahul@example.com", KEY, "Shashwat"):
        assert real not in sent
    assert body["messages"][1]["content"][0] == {"type": "thinking", "thinking": "think <ETH_ADDRESS_1>", "signature": "s"}
    assert body["tools"][0]["description"] == f"example {ADDR}"  # tool definitions are Anthropic's, untouched
    assert stats["secrets"] == ["private key"]
    assert body["system"][-1]["text"].startswith("Some values in this conversation")


def test_masking_twice_changes_nothing(m):
    body = {"messages": [{"role": "user", "content": f"pay {ADDR}"}]}
    m.mask_request(body)
    once = json.dumps(body["messages"])
    m.mask_request(body)
    assert json.dumps(body["messages"]) == once


# ---- replies ----------------------------------------------------------------


def test_restores_message_text_and_tool_input_not_thinking(m):
    token = m.mask_text(ADDR)[0]
    reply = {"type": "message", "content": [
        {"type": "thinking", "thinking": f"t {token}", "signature": "s"},
        {"type": "text", "text": f"sending to {token}"},
        {"type": "tool_use", "id": "x", "name": "Write", "input": {"content": json.dumps({"script": f"pay({token})"})}},
    ]}
    m.restore_message(reply)
    assert reply["content"][0]["thinking"] == f"t {token}"
    assert reply["content"][1]["text"] == f"sending to {ADDR}"
    assert ADDR in json.loads(reply["content"][2]["input"]["content"])["script"]


def test_unknown_token_is_left_as_is(m):
    assert m.table.restore("x <ETH_ADDRESS_999>") == "x <ETH_ADDRESS_999>"



@pytest.mark.parametrize("piece", [1, 7, 64])
def test_stream_restores_tokens_split_over_deltas_and_bytes(m, piece):
    token = m.mask_text(ADDR)[0]
    name = m.mask_text("Rahul Sharma")[0]
    text = f"pay {name} at {token} <- ok"
    partial = json.dumps({"content": json.dumps({"to": token, "who": name})})
    frames = [sse("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})]
    frames += [sse("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text[i:i + 2]}})
               for i in range(0, len(text), 2)]
    frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 0}))
    frames.append(sse("content_block_start", {"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t", "name": "Write", "input": {}}}))
    frames += [sse("content_block_delta", {"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": partial[i:i + 3]}})
               for i in range(0, len(partial), 3)]
    frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 1}))
    frames.append(sse("content_block_start", {"type": "content_block_start", "index": 2, "content_block": {"type": "thinking", "thinking": ""}}))
    frames.append(sse("content_block_delta", {"type": "content_block_delta", "index": 2, "delta": {"type": "thinking_delta", "thinking": token}}))
    frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 2}))
    raw = b"".join(frames)
    r = m.stream_restorer()
    out = b"".join(r.feed(raw[i:i + piece]) for i in range(0, len(raw), piece)) + r.finish()

    got: dict[int, str] = {}
    order = []
    for frame in out.decode().split("\n\n"):
        data = [line[5:] for line in frame.split("\n") if line.startswith("data:")]
        if not data:
            continue
        d = json.loads(data[0])
        order.append((d["type"], d.get("index")))
        if d["type"] == "content_block_delta":
            delta = d["delta"]
            got[d["index"]] = got.get(d["index"], "") + delta.get("text", delta.get("partial_json", delta.get("thinking", "")))
    assert got[0] == f"pay Rahul Sharma at {ADDR} <- ok"
    tool = json.loads(json.loads(got[1])["content"])
    assert tool == {"to": ADDR, "who": "Rahul Sharma"}
    assert got[2] == token  # thinking untouched
    # every delta of a block comes before its stop
    for index in (0, 1, 2):
        stop = order.index(("content_block_stop", index))
        assert all(i < stop for i, o in enumerate(order) if o == ("content_block_delta", index))


def test_json_escaped_brackets_are_restored(m):
    token = m.mask_text(ADDR)[0]
    escaped = token.replace("<", "\\u003c").replace(">", "\\u003e")
    assert m.table.restore(f'"{escaped}"', json_escaped=True) == f'"{ADDR}"'


def test_table_file_is_private(m, tmp_path):
    m.mask_text(ADDR)
    assert (tmp_path / "table.json").stat().st_mode & 0o077 == 0
