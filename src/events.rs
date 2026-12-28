use crate::{
    constants::*,
    types::{Dex, RawLog},
};
use alloy_primitives::{I256, U256};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    PoolCreated {
        pool: String,
        dex: Dex,
        token0: String,
        token1: String,
        sqrt_price: Option<U256>,
    },
    V4Modify {
        pool: String,
        tick_lower: i32,
        tick_upper: i32,
        delta: I256,
    },
    Sync {
        pool: String,
        reserve0: U256,
        reserve1: U256,
    },
    /// amount0/amount1 normalised to the pool's side: positive = paid INTO the pool, negative = taken out.
    Swap {
        pool: String,
        amount0: I256,
        amount1: I256,
        sqrt_price: Option<U256>,
    },
    /// A payment to our own contract. Only boost::decode makes it, never `decode`.
    Boosted {
        token: String,
        payer: String,
        amount: U256,
    },
}

/// None for unknown topics, malformed data, or a creation/V4 event from an untrusted address.
pub fn decode(log: &RawLog) -> Option<Event> {
    let topic = |i: usize| log.topics.get(i).filter(|t| t.len() == 66).cloned();
    let topic_address = |i: usize| topic(i).map(|t| format!("0x{}", &t[26..]));
    let word = |i: usize| log.data.get(i * 32..(i + 1) * 32).map(U256::from_be_slice);
    // The ABI sign-extends int24 and int128 to 32 bytes, so every signed word reads as int256.
    let signed = |i: usize| word(i).map(I256::from_raw);
    let tick = |i: usize| i32::try_from(signed(i)?).ok();
    let data_address = |i: usize| {
        log.data
            .get(i * 32 + 12..(i + 1) * 32)
            .map(alloy_primitives::hex::encode_prefixed)
    };
    let creator = trusted_creator(&log.address);
    let pool = log.address.clone();

    match log.topics.first()?.as_str() {
        T_V2_PAIR_CREATED => Some(Event::PoolCreated {
            dex: creator.filter(|d| matches!(d, Dex::UniV2 | Dex::PotatoV2))?,
            token0: topic_address(1)?,
            token1: topic_address(2)?,
            pool: data_address(0)?,
            sqrt_price: None,
        }),
        T_V3_POOL_CREATED => Some(Event::PoolCreated {
            dex: creator.filter(|d| *d == Dex::UniV3)?,
            token0: topic_address(1)?,
            token1: topic_address(2)?,
            pool: data_address(1)?,
            sqrt_price: None,
        }),
        T_V4_INITIALIZE => Some(Event::PoolCreated {
            dex: creator.filter(|d| *d == Dex::UniV4)?,
            pool: topic(1)?,
            token0: topic_address(2)?,
            token1: topic_address(3)?,
            sqrt_price: Some(word(3)?),
        }),
        T_V4_MODIFY if creator == Some(Dex::UniV4) => Some(Event::V4Modify {
            pool: topic(1)?,
            tick_lower: tick(0)?,
            tick_upper: tick(1)?,
            delta: signed(2)?,
        }),
        T_V4_SWAP if creator == Some(Dex::UniV4) => Some(Event::Swap {
            pool: topic(1)?,
            // Raw V4 amounts are the swapper's balance change, the opposite of V3.
            amount0: signed(0)?.checked_neg()?,
            amount1: signed(1)?.checked_neg()?,
            sqrt_price: Some(word(2)?),
        }),
        T_V3_SWAP => Some(Event::Swap {
            pool,
            amount0: signed(0)?,
            amount1: signed(1)?,
            sqrt_price: Some(word(2)?),
        }),
        T_V2_SYNC => Some(Event::Sync {
            pool,
            reserve0: word(0)?,
            reserve1: word(1)?,
        }),
        T_V2_SWAP => {
            let net = |i: usize| {
                I256::try_from(word(i)?)
                    .ok()?
                    .checked_sub(I256::try_from(word(i + 2)?).ok()?)
            };
            Some(Event::Swap {
                pool,
                amount0: net(0)?,
                amount1: net(1)?,
                sqrt_price: None,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::parse_log;
    use serde_json::Value;

    fn fixture() -> Vec<RawLog> {
        let v: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/chain/logs.json")).unwrap();
        v.iter().map(|l| parse_log(l).unwrap()).collect()
    }

    fn log(address: &str, topics: &[&str], words: &[U256]) -> RawLog {
        RawLog {
            address: address.into(),
            topics: topics.iter().map(|t| t.to_string()).collect(),
            data: words.iter().flat_map(|w| w.to_be_bytes::<32>()).collect(),
            block: 1,
            log_index: 0,
            tx: "0x1".into(),
        }
    }

    /// directions.json was built from the token Transfer events of each receipt, not from this decoder.
    #[test]
    fn real_swaps_have_the_right_direction() {
        // Pools of the fixture where the quote is token0.
        let quote_is_0 = [
            "0xcbb2eb0048b2d6247f419a4443c4d610c1e281101f3269962ecd09a47d034a08",
            "0x907005be09841d6a67772f9d52269c5aa7ca9444",
            "0xeeeb3c1f61dc3070c675c2670a3f2188a060012d",
        ];
        let expected: Vec<(String, u64, bool)> =
            serde_json::from_str(include_str!("../tests/fixtures/chain/directions.json")).unwrap();
        assert_eq!(expected.len(), 9);
        let logs = fixture();
        for (tx, index, is_buy) in expected {
            let l = logs
                .iter()
                .find(|l| l.tx == tx && l.log_index == index)
                .unwrap();
            let Some(Event::Swap {
                pool,
                amount0,
                amount1,
                ..
            }) = decode(l)
            else {
                panic!("{tx} is not a swap")
            };
            let (quote, token) = if quote_is_0.contains(&pool.as_str()) {
                (amount0, amount1)
            } else {
                (amount1, amount0)
            };
            assert_eq!(quote.is_positive(), is_buy, "{tx}");
            assert_eq!(token.is_negative(), is_buy, "{tx}");
        }
    }

    #[test]
    fn real_creations() {
        let made: Vec<_> = fixture()
            .iter()
            .filter_map(decode)
            .filter_map(|e| match e {
                Event::PoolCreated {
                    pool,
                    dex,
                    token0,
                    token1,
                    sqrt_price,
                } => Some((pool, (dex, token0, token1, sqrt_price.is_some()))),
                _ => None,
            })
            .collect();
        assert_eq!(made.len(), 4);
        let get = |id: &str| made.iter().find(|(p, _)| p == id).unwrap().1.clone();
        assert_eq!(
            get("0x940ea02316e4fe581611a32d3e06b45aee988b52"),
            (
                Dex::UniV3,
                "0xcc43e16065f0cb7b112e3901f6fcb54f2dc6b58d".into(),
                WOKB.into(),
                false
            )
        );
        assert_eq!(
            get("0xcbb2eb0048b2d6247f419a4443c4d610c1e281101f3269962ecd09a47d034a08"),
            (
                Dex::UniV4,
                NATIVE.into(),
                "0x1991a2de3bd4b07d4229345c62518054dfcceb3d".into(),
                true
            )
        );
        assert_eq!(
            made.iter()
                .filter(|(p, (d, ..))| *d == Dex::PotatoV2 && p.len() == 42)
                .count(),
            1
        );
    }

    #[test]
    fn negative_values_keep_their_sign() {
        let id = format!("0x{}", "ab".repeat(32));
        let neg = |x: u64| U256::ZERO.wrapping_sub(U256::from(x));
        let l = log(
            V4_POOL_MANAGER,
            &[T_V4_MODIFY, &id],
            &[neg(887200), neg(60), neg(5), U256::ZERO],
        );
        let want = Event::V4Modify {
            pool: id.clone(),
            tick_lower: -887200,
            tick_upper: -60,
            delta: I256::try_from(-5).unwrap(),
        };
        assert_eq!(decode(&l), Some(want));
        // Swapper pays 7 of currency0 and receives 9 of currency1.
        let l = log(
            V4_POOL_MANAGER,
            &[T_V4_SWAP, &id],
            &[neg(7), U256::from(9), U256::from(3)],
        );
        let Some(Event::Swap {
            amount0, amount1, ..
        }) = decode(&l)
        else {
            panic!()
        };
        assert_eq!(
            (amount0, amount1),
            (I256::try_from(7).unwrap(), I256::try_from(-9).unwrap())
        );
    }

    #[test]
    fn untrusted_or_malformed_logs_are_ignored() {
        for l in fixture() {
            let creation_or_v4 =
                l.address == V4_POOL_MANAGER || trusted_creator(&l.address).is_some();
            if creation_or_v4 {
                assert_eq!(
                    decode(&RawLog {
                        address: WOKB.into(),
                        ..l.clone()
                    }),
                    None
                );
            }
            assert_eq!(
                decode(&RawLog {
                    data: vec![],
                    ..l.clone()
                }),
                None
            );
        }
        assert_eq!(decode(&log(WOKB, &[], &[])), None);
        // A factory may not speak for another DEX.
        let t = format!("0x{}", "00".repeat(32));
        assert_eq!(
            decode(&log(
                UNI_V3_FACTORY,
                &[T_V2_PAIR_CREATED, &t, &t],
                &[U256::ONE, U256::ONE]
            )),
            None
        );
    }
}
