//! Reorg rollback: delete everything above the fork block and rebuild the affected rollups.

use std::collections::BTreeSet;

use super::write::{Rollups, Writer};
use crate::db::{meta_set, num, Conn};
use crate::util::day_of;

impl Writer {
    /// Undo all blocks > `fork`. Rollup rows touched by those blocks are rebuilt from the
    /// remaining base rows with the same code ingest uses.
    pub fn rollback(&mut self, fork: u64) -> anyhow::Result<()> {
        let f = fork as i64;
        self.conn.tx(|c| rollback_in(c, f))?;
        self.ids.clear();
        Ok(())
    }
}

fn collect(c: &mut Conn, sql: &str, f: i64) -> anyhow::Result<BTreeSet<i64>> {
    Ok(c.query(sql, &[&f])?.iter().map(|r| r.get::<_, i64>(0)).collect())
}

fn rollback_in(c: &mut Conn, f: i64) -> anyhow::Result<()> {
    let days = collect(c, "SELECT DISTINCT ts / 86400 FROM blocks WHERE number > $1", f)?;
    let pairs: BTreeSet<(i64, i64)> = c
        .query(
            "SELECT DISTINCT from_id, to_id FROM transactions WHERE block > $1 AND to_id IS NOT NULL AND status = 1",
            &[&f],
        )?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let tokens = collect(c, "SELECT DISTINCT token_id FROM token_transfers WHERE block > $1", f)?;
    let created = collect(c, "SELECT created_id FROM transactions WHERE block > $1 AND created_id IS NOT NULL", f)?;
    // every address with an appearance above the fork
    let mut touched = collect(
        c,
        "SELECT from_id FROM transactions WHERE block > $1
         UNION SELECT to_id FROM transactions WHERE block > $1 AND to_id IS NOT NULL
         UNION SELECT created_id FROM transactions WHERE block > $1 AND created_id IS NOT NULL
         UNION SELECT from_id FROM token_transfers WHERE block > $1
         UNION SELECT to_id FROM token_transfers WHERE block > $1
         UNION SELECT token_id FROM token_transfers WHERE block > $1",
        f,
    )?;
    touched.extend(created.iter().copied());

    let touched: Vec<i64> = touched.into_iter().collect();
    c.execute("DELETE FROM appearances WHERE address_id = ANY($1) AND block > $2", &[&touched, &f])?;
    c.execute("DELETE FROM transactions WHERE block > $1", &[&f])?;
    c.execute("DELETE FROM token_transfers WHERE block > $1", &[&f])?;
    c.execute("DELETE FROM withdrawals WHERE block > $1", &[&f])?;
    c.execute("DELETE FROM blocks WHERE number > $1", &[&f])?;
    c.execute("DELETE FROM tokens WHERE first_block > $1", &[&f])?;
    c.execute("DELETE FROM addresses WHERE first_block > $1", &[&f])?;

    let tokens: Vec<i64> = tokens.into_iter().collect();
    c.execute(
        "UPDATE tokens t SET transfer_count = (SELECT COUNT(*) FROM token_transfers x WHERE x.token_id = t.token_id)
         WHERE t.token_id = ANY($1)",
        &[&tokens],
    )?;
    let created: Vec<i64> = created.into_iter().collect();
    c.execute(
        "UPDATE addresses a SET is_contract = EXISTS(SELECT 1 FROM transactions t WHERE t.created_id = a.id)
         WHERE a.id = ANY($1)",
        &[&created],
    )?;
    for (from, to) in &pairs {
        c.execute("DELETE FROM pairs WHERE from_id = $1 AND to_id = $2", &[from, to])?;
        c.execute(
            "INSERT INTO pairs (from_id, to_id, tx_count, wei_total, first_block, last_block)
             SELECT from_id, to_id, COUNT(*), SUM(value), MIN(block), MAX(block)
             FROM transactions WHERE from_id = $1 AND to_id = $2 AND status = 1
             GROUP BY from_id, to_id",
            &[from, to],
        )?;
    }

    for day in &days {
        c.execute("DELETE FROM address_daily WHERE day = $1", &[day])?;
        c.execute("DELETE FROM network_daily WHERE day = $1", &[day])?;
        rebuild_day(c, *day)?;
    }

    let last: Option<i64> = c.query_one("SELECT MAX(number) FROM blocks", &[])?.get(0);
    match last {
        Some(last) => meta_set(c, "last_block", &last.to_string())?,
        None => {
            c.execute("DELETE FROM meta WHERE k = 'last_block'", &[])?;
        }
    }
    Ok(())
}

/// Recompute address_daily and network_daily for one UTC day from base rows.
pub fn rebuild_day(c: &mut Conn, day: i64) -> anyhow::Result<()> {
    let r = c.query_one(
        "SELECT MIN(number), MAX(number) FROM blocks WHERE ts >= $1 AND ts < $2",
        &[&(day * 86_400), &((day + 1) * 86_400)],
    )?;
    let (Some(lo), Some(hi)) = (r.get::<_, Option<i64>>(0), r.get::<_, Option<i64>>(1)) else { return Ok(()) };
    let mut roll = Rollups::default();

    for r in c.query("SELECT ts, gas_used, base_fee FROM blocks WHERE number BETWEEN $1 AND $2", &[&lo, &hi])? {
        let base_fee: Option<i64> = r.get(2);
        roll.add_block(day_of(r.get(0)), r.get::<_, i64>(1) as u64, base_fee.map(|b| b as u128));
    }
    for r in c.query(
        "SELECT t.block, b.ts, t.from_id, t.to_id, t.created_id, t.value::text, t.fee::text, t.status
         FROM transactions t JOIN blocks b ON b.number = t.block
         WHERE t.block BETWEEN $1 AND $2",
        &[&lo, &hi],
    )? {
        roll.add_tx(
            day_of(r.get(1)),
            r.get(0),
            r.get(2),
            r.get(3),
            r.get::<_, Option<i64>>(4).is_some(),
            num(r.get(5))?,
            num(r.get(6))?,
            r.get::<_, i64>(7) == 1,
        );
    }
    for r in c.query(
        "SELECT b.ts, tt.from_id, tt.to_id FROM token_transfers tt JOIN blocks b ON b.number = tt.block
         WHERE tt.block BETWEEN $1 AND $2",
        &[&lo, &hi],
    )? {
        roll.add_transfer(day_of(r.get(0)), r.get(1), r.get(2));
    }
    for r in c.query(
        "SELECT b.ts, w.address_id, w.amount_gwei FROM withdrawals w JOIN blocks b ON b.number = w.block
         WHERE w.block BETWEEN $1 AND $2",
        &[&lo, &hi],
    )? {
        roll.add_withdrawal(day_of(r.get(0)), r.get(1), r.get::<_, i64>(2) as u64);
    }
    let new_addresses: i64 =
        c.query_one("SELECT COUNT(*) FROM addresses WHERE first_block BETWEEN $1 AND $2", &[&lo, &hi])?.get(0);
    roll.net(day).new_addresses = new_addresses;
    roll.apply(c, false)?;
    Ok(())
}
