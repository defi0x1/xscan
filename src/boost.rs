//! Payments to the boost contract, contracts/src/XscanBoost.sol. See docs/boost.md.
use crate::{
    constants::{NATIVE, T_BOOSTED},
    events::Event,
    market,
    rpc::Rpc,
    types::RawLog,
};
use alloy_primitives::{Address, U256};
use anyhow::{Context, Result};
use rusqlite::{Transaction, params};

/// Boosts, which is also the price in dollars.
pub const PACKS: [i64; 3] = [10, 50, 200];
/// A payment that is up to 3% short of a pack still buys it: the OKB price may have moved between the page and the block.
const ENOUGH: f64 = 0.97;
/// treasury()
const TREASURY: [u8; 4] = [0x61, 0xd0, 0x27, 0xb3];

/// None for any other event, and for the same event from any other contract.
pub fn decode(log: &RawLog, contract: &str) -> Option<Event> {
    let [topic, token, payer] = &log.topics[..] else {
        return None;
    };
    if log.address != contract || topic != T_BOOSTED {
        return None;
    }
    let address = |t: &str| Some(format!("0x{}", t.get(26..)?));
    Some(Event::Boosted {
        token: address(token)?,
        payer: address(payer)?,
        amount: U256::try_from_be_slice(log.data.get(..32)?)?,
    })
}

/// Whole dollars paid at $1 a boost, or the pack just missed; 0 below the smallest pack.
fn boosts_for(usd: f64) -> i64 {
    let short_of = |pack: &i64| usd < *pack as f64 && usd >= *pack as f64 * ENOUGH;
    match PACKS.into_iter().find(short_of) {
        Some(pack) => pack,
        None if usd < PACKS[0] as f64 => 0,
        None => usd as i64,
    }
}

pub fn hours(boosts: i64) -> i64 {
    if boosts < 50 { 12 } else { 24 }
}

pub fn store(
    tx: &Transaction,
    log: &RawLog,
    at: i64,
    token: &str,
    payer: &str,
    amount: U256,
    okb_usd: f64,
) -> Result<()> {
    let price = market::quote_usd(NATIVE, okb_usd).context("no OKB price")?;
    let usd = f64::from(amount) / 1e18 * price;
    let boosts = boosts_for(usd);
    let ends_at = (boosts > 0).then(|| at + hours(boosts) * 3600);
    tx.prepare_cached(
        "INSERT OR IGNORE INTO boosts (tx, log_index, block, at, token, payer, amount, usd, boosts, ends_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        log.tx,
        log.log_index as i64,
        log.block as i64,
        at,
        token,
        payer,
        amount.to_string(),
        usd,
        boosts,
        ends_at
    ])?;
    tracing::info!(token, payer, usd, boosts, tx = log.tx, "boost paid");
    Ok(())
}

/// Where the contract sends the money. An error when there is no such contract.
pub async fn read_treasury(rpc: &Rpc, contract: &str) -> Result<String> {
    let data = rpc.eth_call(contract, TREASURY.to_vec()).await?;
    let word = data
        .filter(|d| d.len() == 32)
        .context("BOOST_CONTRACT is not an XscanBoost contract")?;
    Ok(format!("{:#x}", Address::from_slice(&word[12..])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{constants::T_V2_SWAP, db::Db, events, rpc::parse_log};

    const CONTRACT: &str = "0x5fbdb2315678afecb367f032d93f642f64180aa3";
    const TOKEN: &str = "0x1991a2de3bd4b07d4229345c62518054dfcceb3d";
    const PAYER: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
    const OKB: f64 = 50.0;

    /// A receipt log of the real contract on a local chain: 0.2 OKB.
    fn log() -> RawLog {
        parse_log(
            &serde_json::from_str(include_str!("../tests/fixtures/chain/boosted.json")).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn decodes_only_our_contract() {
        let log = log();
        let event = Event::Boosted {
            token: TOKEN.into(),
            payer: PAYER.into(),
            amount: U256::from(200_000_000_000_000_000u64),
        };
        assert_eq!(decode(&log, CONTRACT), Some(event));
        assert_eq!(
            decode(&log, TOKEN),
            None,
            "the same event from another contract"
        );
        assert_eq!(
            events::decode(&log),
            None,
            "nothing else in the app knows the event"
        );
        assert_eq!(
            decode(
                &RawLog {
                    data: vec![],
                    ..log.clone()
                },
                CONTRACT
            ),
            None
        );
        assert_eq!(
            decode(
                &RawLog {
                    topics: log.topics[..2].to_vec(),
                    ..log.clone()
                },
                CONTRACT
            ),
            None
        );
        let other = [
            T_V2_SWAP.to_string(),
            log.topics[1].clone(),
            log.topics[2].clone(),
        ];
        assert_eq!(
            decode(
                &RawLog {
                    topics: other.to_vec(),
                    ..log
                },
                CONTRACT
            ),
            None
        );
    }

    #[test]
    fn what_a_payment_is_worth() {
        for (usd, boosts) in [
            (0.0, 0),
            // Exact packs, also when the page rounded the OKB up.
            (10.0, 10),
            (50.0, 50),
            (50.00007, 50),
            (200.0, 200),
            // 2.9% and 3.1% short.
            (9.71, 10),
            (9.69, 0),
            (48.55, 50),
            (48.45, 48),
            (194.2, 200),
            (193.8, 193),
            // The price rose 2% after the page was read.
            (10.2, 10),
            (51.0, 51),
            (204.0, 204),
            // Between the packs.
            (11.99, 11),
            (60.0, 60),
            (1000.0, 1000),
        ] {
            assert_eq!(boosts_for(usd), boosts, "{usd}");
        }
        assert_eq!([10, 49, 50, 200].map(hours), [12, 12, 24, 24]);
    }

    /// (usd, boosts, ends_at, amount) of the only row.
    fn stored(amount: U256) -> (f64, i64, Option<i64>, String) {
        let db = Db::memory();
        db.with(|c| {
            let tx = c.transaction()?;
            // Twice: a log that is read again must not count again.
            store(&tx, &log(), 1000, TOKEN, PAYER, amount, OKB)?;
            store(&tx, &log(), 1000, TOKEN, PAYER, amount, OKB)?;
            tx.commit()?;
            assert_eq!(
                c.query_row("SELECT COUNT(*) FROM boosts", [], |r| r.get::<_, i64>(0))?,
                1
            );
            Ok(
                c.query_row("SELECT usd, boosts, ends_at, amount FROM boosts", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?,
            )
        })
        .unwrap()
    }

    #[test]
    fn stores_every_payment_once() {
        let okb = |x: f64| U256::from((x * 1e18) as u64);
        assert_eq!(
            stored(okb(0.2)),
            (
                10.0,
                10,
                Some(1000 + 12 * 3600),
                "200000000000000000".into()
            )
        );
        assert_eq!(
            stored(okb(1.0)),
            (
                50.0,
                50,
                Some(1000 + 24 * 3600),
                "1000000000000000000".into()
            )
        );
        assert_eq!(
            stored(okb(0.1)),
            (5.0, 0, None, "100000000000000000".into())
        );
        // More than exists: must not fail, or the collector would stop there for good.
        assert_eq!(stored(U256::MAX).1, i64::MAX);
    }

    #[test]
    fn no_price_is_not_a_free_boost() {
        let db = Db::memory();
        db.with(|c| {
            let tx = c.transaction()?;
            assert!(store(&tx, &log(), 1000, TOKEN, PAYER, U256::ONE, 0.0).is_err());
            Ok(())
        })
        .unwrap();
    }
}
