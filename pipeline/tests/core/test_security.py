import logging

import pytest
from mnemonic import Mnemonic

from pipeline.core.errors import PipelineError
from pipeline.core.security import secrets
from pipeline.core.security.logging import RedactingFilter
from pipeline.core.security.vault import CloudMasker, Vault

pytestmark = pytest.mark.unit
ADDR = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"   # valid EIP-55
ADDR2 = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"  # valid EIP-55

M = Mnemonic("english")

SECRETS = {
    "hex key": "my key is 0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318",
    "hex key no prefix": "4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318",
    "xprv": "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi",
    "bip39 test vector": "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
    "bip39 generated 24": M.generate(256),
    "bip39 generated 12 in a sentence": "hey can you restore " + M.generate(128) + " thanks",
    "bip39 with one typo": "legal winner thank year wave sausage worth useful legal winner thank yeer",
    "openrouter key": "use sk-or-v1-" + "0123456789abcdef" * 4,
    "openai key": "sk-proj-AbCdEf1234567890GhIjKlMnOpQrStUv",
    "github token": "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789",
    "aws key": "AKIAIOSFODNN7EXAMPLE",
    "jwt": "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.abcdefghijklmnop",
    "keystore json": '{"address":"abc","crypto":{"ciphertext":"aa","kdf":"scrypt"}}',
    "password": "my keystore password is hunter22",
    "pem": "-----BEGIN EC PRIVATE KEY-----\nMHcCAQEE...",
}

CLEAN = [
    "pay 2 eth to alice",
    f"send 0.5 eth to {ADDR}",
    "what is gas and why do I pay it?",
    "please send some money to my friend because they need help with the rent today and also tomorrow okay",
    "hello there, can you explain how the approval screen works in this wallet before I try anything",
    "pay bob 1000000000 wei from savings",
    "the quick brown fox jumps over the lazy dog again and again until the end of time",
    "transfer twenty gwei to alice, and tell me what happens next with the policy engine please",
    f"is {ADDR2} a valid address?",
]


@pytest.mark.parametrize("name", SECRETS)
def test_secrets_are_detected(name):
    assert secrets.scan(SECRETS[name]) is not None, name


@pytest.mark.parametrize("text", CLEAN)
def test_normal_text_passes(text):
    assert secrets.scan(text) is None


def test_finding_carries_only_the_kind():
    f = secrets.scan(SECRETS["hex key"])
    assert "4c0883" not in repr(f)


def test_vault_masks_and_reuses_tokens():
    v = Vault()
    masked = v.mask(f"send to {ADDR} and again {ADDR.lower()} and {ADDR2}")
    assert masked == "send to <ADDR_1> and again <ADDR_1> and <ADDR_2>"
    assert v.get("<ADDR_1>").address == ADDR
    assert v.get("<ADDR_1>").had_checksum
    assert v.unmask(masked).count(ADDR) == 2


def test_vault_lowercase_address_has_no_checksum_flag():
    v = Vault()
    v.mask(f"pay {ADDR2.lower()}")
    assert v.get("<ADDR_1>").had_checksum is False
    assert v.get("<ADDR_1>").address == ADDR2


def test_vault_rejects_bad_checksum():
    bad = ADDR[:-1] + ("D" if ADDR[-1] != "D" else "E")
    with pytest.raises(PipelineError) as e:
        Vault().mask(f"pay {bad}")
    assert e.value.code == "E_BAD_CHECKSUM"


@pytest.mark.parametrize("text", ["pay 0x1234567890", "pay 0x" + "a" * 39, "pay 0x" + "b" * 41])
def test_vault_rejects_malformed_addresses(text):
    with pytest.raises(PipelineError) as e:
        Vault().mask(text)
    assert e.value.code == "E_BAD_ADDRESS"


def test_cloud_masker_hides_names_and_pii_but_not_amounts():
    m = CloudMasker(wallet_names=["savings"], payee_names=["alice", "bob"])
    out = m.mask("pay Alice 1000000000 wei from savings; mail a@b.com or call +91 98765 43210, not bobby")
    assert "alice" not in out.lower() and "savings" not in out and "a@b.com" not in out and "98765" not in out
    assert "1000000000" in out and "bobby" in out
    assert m.unmask_obj({"payee": "<PAYEE_1>", "list": ["<WALLET_1>"]}) == {"payee": "alice", "list": ["savings"]}


def test_cloud_masker_tokenises_addresses_for_readers():
    m = CloudMasker(mask_addresses=True)
    out = m.mask(f"Wallet: {ADDR}")
    assert ADDR not in out and "<CADDR_1>" in out
    assert m.unmask_obj({"address": "<CADDR_1>"}) == {"address": ADDR}


def test_log_filter_redacts_secrets_and_addresses():
    rec = logging.LogRecord("pipeline", logging.INFO, __file__, 1, "got %s and %s", (SECRETS["hex key"], ADDR), None)
    RedactingFilter().filter(rec)
    msg = rec.getMessage()
    assert "4c0883" not in msg and ADDR not in msg


@pytest.mark.regression("pipeline D84")
def test_traces_and_logs_hide_model_keys_keyed_urls_and_tracebacks():
    # Security audit M4 (pentest DR-LOG-1, -2, -3).
    import logging as std_logging

    from pipeline.core.security import logging as safe_logging
    from pipeline.devtools.flowtrace.plain import plain

    out = plain({"config": {"remote": {"openrouter": {"key": "sk-or-v1-" + "a" * 40, "url": "https://openrouter.ai/api/v1"}}},
                 "text": "/rpc add https://eth-sepolia.g.alchemy.com/v2/ABCDEFGHIJKLMNOPQRSTUV now",
                 "tx": "0x" + "ab" * 32})
    flat = repr(out)
    assert "sk-or-v1" not in flat and "ABCDEFGHIJKLMNOPQRSTUV" not in flat, flat
    assert "eth-sepolia.g.alchemy.com" in flat, "the host stays readable"
    assert "ab" * 32 in flat, "hashes stay readable in traces"

    record = std_logging.LogRecord("pipeline", std_logging.ERROR, __file__, 1, "failed", None, None)
    try:
        raise RuntimeError("calling https://u:p@rpc.example/v2/SECRETSECRETSECRET1234")
    except RuntimeError:
        import sys
        record.exc_info = sys.exc_info()
    safe_logging.RedactingFilter().filter(record)
    assert record.exc_info is None and "RuntimeError" in record.msg
    assert "SECRETSECRET" not in record.msg and "u:p@" not in record.msg, record.msg


@pytest.mark.regression("pipeline D84")
def test_cloud_masker_hides_ens_names_and_tags_and_maps_them_back():
    # Security audit M7 (pentest DR-PRIV-1).
    m = CloudMasker(payee_names=["alice"], tag_names=["rent"])
    text = m.mask("pay alice 1 eth for rent and 0.1 to bob.vitalik.eth, mail me at x@y.com")
    for leaked in ("alice", "rent", "vitalik", "x@y.com"):
        assert leaked not in text, text
    assert "<ENS_1>" in text and "<TAG_1>" in text
    assert m.unmask_obj({"payees": ["<ENS_1>"], "tag": "<TAG_1>"}) == {"payees": ["bob.vitalik.eth"], "tag": "rent"}
