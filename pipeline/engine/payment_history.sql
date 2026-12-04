WITH payment AS (
    SELECT requests.run_id, requests.received_at
    FROM requests
    WHERE requests.intent = 'pay'
      AND EXISTS (
          SELECT 1 FROM transactions
          WHERE transactions.run_id = requests.run_id AND transactions.chain_id = @chain@
      )
    ORDER BY requests.received_at DESC, requests.rowid DESC
    LIMIT 1 OFFSET @offset@
)
SELECT payment.received_at, t.payer_wallet_name, t.payee_address, t.payee_name,
       t.amount_atomic, t.token_symbol, t.token_decimals, t.status, t.chain_id
FROM payment JOIN transactions t ON t.run_id = payment.run_id
ORDER BY t.created_at, t.tx_id
