"""The replay lookup reads whole wallet payment runs from the history tables."""
import sqlite3

import pytest

from pipeline.engine.client import Done
from pipeline.engine.payment_history import load_payment

pytestmark = pytest.mark.unit


@pytest.mark.regression("pipeline D138")
def test_history_orders_payment_runs_and_keeps_rows_with_different_outcomes():
    class Engine:
        def __init__(self):
            self.db = sqlite3.connect(":memory:")
            self.db.executescript("""
                CREATE TABLE requests (run_id TEXT PRIMARY KEY, received_at INTEGER, intent TEXT);
                CREATE TABLE transactions (
                    tx_id TEXT, run_id TEXT, chain_id INTEGER, created_at INTEGER,
                    payer_wallet_name TEXT, payee_address TEXT, payee_name TEXT, amount_atomic TEXT,
                    token_symbol TEXT, token_decimals INTEGER, status TEXT
                );
                INSERT INTO requests VALUES ('older', 100, 'pay'), ('latest', 200, 'pay'),
                    ('other-chain', 300, 'pay'), ('recurring', 400, 'recurring');
            """)
            for n, (run_id, chain, status) in enumerate([
                ("older", 31337, "confirmed"), ("latest", 31337, "pending"), ("latest", 31337, "reverted"),
                ("other-chain", 11155111, "confirmed"), ("recurring", 31337, "confirmed"),
            ], 1):
                self.db.execute("INSERT INTO transactions VALUES (?, ?, ?, ?, 'savings', ?, NULL, '1', NULL, NULL, ?)",
                                (str(n), run_id, chain, n, "0x" + str(n) * 40, status))

        def connect(self):
            return {"chain_id": 31337}

        def query(self, what, **fields):
            assert what == "sql"
            result = self.db.execute(fields["sql"])
            return Done(True, "ok", "", {"columns": [column[0] for column in result.description],
                                         "rows": [list(row) for row in result], "truncated": False})

    engine = Engine()
    try:
        latest = load_payment(engine, 1)
        older = load_payment(engine, 2)
    finally:
        engine.db.close()

    assert [(row.address, row.status) for row in latest.rows] == [
        ("0x" + "2" * 40, "pending"), ("0x" + "3" * 40, "reverted"),
    ]
    assert len(older.rows) == 1 and older.rows[0].address == "0x" + "1" * 40
