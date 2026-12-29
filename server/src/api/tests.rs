use super::{assets::file_response, boosts::trending_score, text::clean, *};
use crate::{
    chain::{constants::NATIVE, rpc::Rpc},
    config::Config,
    db::{Db, testing},
    types::Risk,
};
use serde_json::{Value, json};
use sqlx::PgPool;

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000; // a whole minute
const A: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Server {
    url: String,
    db: Db,
    tick: watch::Sender<Latest>,
    _okb: watch::Sender<f64>,
}

const CONTRACT: &str = "0xcccccccccccccccccccccccccccccccccccccccc";

/// The router on a real socket, after a tick at NOW.
async fn server(pool: PgPool) -> Server {
    server_with(pool, None).await
}

async fn server_with(pool: PgPool, boost_contract: Option<&str>) -> Server {
    server_on(Db::from(pool), boost_contract).await
}

async fn server_on(db: Db, boost_contract: Option<&str>) -> Server {
    let cfg = Config {
        rpc_urls: vec![],
        database_url: String::new(),
        okx: None,
        min_liq: 10_000.0,
        min_buyers: 40,
        min_sellers: 10,
        max_age_h: 6.0,
        backfill_blocks: 0,
        watch_liq: 1_000.0,
        listen: String::new(),
        boost_contract: boost_contract.map(str::to_string),
    };
    let treasury = boost_contract.map(|_| "0xsafe".to_string());
    let (okb, okb_usd) = watch::channel(50.0);
    let (tick, latest) = watch::channel(Some((100, NOW)));
    let ctx = Ctx { cfg: Arc::new(cfg), db: db.clone(), rpc: Rpc::new(vec!["http://unused".into()]), okb_usd };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(ctx, latest, Arc::default(), treasury)).await });
    Server { url, db, tick, _okb: okb }
}

impl Server {
    async fn get(&self, path: &str) -> reqwest::Response {
        reqwest::get(format!("{}{path}", self.url)).await.unwrap()
    }
    async fn json(&self, path: &str) -> Value {
        let res = self.get(path).await;
        assert_eq!(res.status(), 200, "{path}");
        res.json().await.unwrap()
    }
    async fn exec(&self, sql: &str) {
        testing::exec(&self.db, sql).await
    }
    async fn token(&self, address: &str, symbol: &str, first_liq_at: i64) {
        sqlx::query(
            "INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at) VALUES ($1, $2, $2, 18, '1', $3)",
        )
        .bind(address)
        .bind(symbol)
        .bind(first_liq_at)
        .execute(&mut *self.db.conn().await.unwrap())
        .await
        .unwrap();
    }
    async fn stats(&self, address: &str, price: f64, liquidity: f64) {
        self.exec(&format!(
            "INSERT INTO stats VALUES ('{address}', 0, 'main{address}', 'uni_v3', {price}, 5000, {liquidity}, 700, 9, 5, 4, 3, false)"
        ))
        .await;
    }
    async fn swap(&self, pool: &str, address: &str, at: i64, log_index: i64, price: f64) {
        self.exec(&format!(
            "INSERT INTO swaps VALUES ('tx{pool}{at}', {log_index}, {at}, {at}, '{pool}', '{address}', true, 10, {price}, NULL, NULL, NULL)"
        ))
        .await;
    }
    /// Pays `usd` at `at`, for 24 h.
    async fn boost(&self, token: &str, at: i64, usd: i64) {
        let (boosts, ends_at) = if usd >= 10 { (usd, (at + DAY).to_string()) } else { (0, "NULL".into()) };
        self.exec(&format!(
            "INSERT INTO boosts VALUES ((SELECT 'b' || COUNT(*) FROM boosts), 0, {at}, {at}, '{token}', '0xpayer',
               '500000000000000000', {usd}, {boosts}, {ends_at})"
        ))
        .await;
    }
    /// `wallets` buyers in the last hour, $10 each.
    async fn traders(&self, address: &str, wallets: i64) {
        let at = NOW - 60;
        self.exec(&format!(
            "INSERT INTO swaps SELECT '{address}', 1000 + n, 1, {at}, 'main{address}', '{address}', true, 10, 1, 'w' || n, NULL, NULL
             FROM generate_series(0, {wallets} - 1) n"
        ))
        .await;
    }
    fn next_tick(&self) {
        self.tick.send_modify(|t| *t = t.map(|(b, n)| (b + 1, n)));
    }
    async fn flag(&self, address: &str, at: i64, peak: f64, price_24h: Option<f64>) {
        let (price_24h, final_at) =
            price_24h.map_or(("NULL".into(), "NULL".into()), |p| (p.to_string(), (at + DAY).to_string()));
        self.exec(&format!(
            "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price, price_24h, final_at)
             VALUES ('{address}', {at}, 2.0, 4000, 20000, 41, 11, {peak}, {price_24h}, {final_at})"
        ))
        .await;
    }
}

#[sqlx::test]
async fn token_rows(pool: PgPool) {
    let s = server(pool).await;
    let main = format!("main{A}");
    s.token(A, "AAA", NOW - 7200).await;
    s.stats(A, 4.0, 20_000.0).await;
    s.flag(A, NOW - 100, 6.0, None).await;
    s.exec(&format!("UPDATE tokens SET risk = '{{\"honeypot\":false,\"top10_pct\":33.5}}' WHERE address = '{A}'"))
        .await;
    s.swap(&main, A, NOW - 3601, 0, 1.0).await;
    s.swap(&main, A, NOW - 301, 0, 9.0).await;
    s.swap(&main, A, NOW - 301, 1, 2.0).await; // later in the same second
    s.swap("other", A, NOW - 300, 0, 777.0).await;
    s.swap(&main, A, NOW - 10, 0, 4.0).await;
    s.token(B, "BBB", NOW - 60).await;
    s.stats(B, 1.0, 500.0).await;
    s.token("0xold", "OLD", NOW - DAY - 1).await;
    s.stats("0xold", 1.0, 500.0).await;
    s.token("0xnostats", "NOS", NOW - 5).await;

    let v = s.json("/api/tokens").await;
    assert_eq!((&v["now"], &v["block"], &v["okb_usd"]), (&json!(NOW), &json!(100), &json!(50.0)));
    assert!(v["lag_secs"].is_i64());
    assert_eq!(v["limits"], json!({ "min_liq": 10000.0, "min_buyers": 40, "min_sellers": 10, "max_age_h": 6.0 }));
    let rows = v["tokens"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["symbol"].as_str().unwrap()).collect::<Vec<_>>(), ["BBB", "AAA"]);
    let mut risk = serde_json::to_value(Risk::default()).unwrap();
    risk["honeypot"] = json!(false);
    risk["top10_pct"] = json!(33.5);
    assert_eq!(
        rows[1],
        json!({
            "address": A, "symbol": "AAA", "name": "AAA", "dex": "Uniswap V3", "first_liq_at": NOW - 7200,
            "status": "watching", "imported": false, "price_usd": 4.0, "mcap_usd": 5000.0, "liquidity_usd": 20000.0, "volume_usd": 700.0,
            "swaps": 9, "buyers": 4, "sellers": 3, "wallets_complete": false,
            "stats_at": 0, "archived": false, "logo": null, "website": null, "twitter": null, "telegram": null, "buys": 5, "quote_symbol": null, "change_6h": 300.0, "change_24h": 300.0, "change_5m": 100.0, "change_1h": 300.0, "spark": [1.0, 2.0, 4.0], "risk": risk,
            "flag": { "at": NOW - 100, "price_usd": 2.0, "mcap_usd": 4000.0, "peak_x": 3.0, "now_x": 2.0, "x_24h": null },
            "boosts": 0, "boost_ends_at": null, "volume_1h": 40.0, "wallets_1h": 0, "trending_rank": null,
        })
    );
    for key in ["change_5m", "change_1h", "risk", "flag"] {
        assert_eq!(rows[0][key], Value::Null, "{key}");
    }
    assert_eq!(rows[0]["spark"], json!([]));
}

#[sqlx::test]
async fn boosts_add_up_and_expire_one_by_one(pool: PgPool) {
    let s = server_with(pool, Some(CONTRACT)).await;
    s.token(A, "AAA", NOW - 60).await;
    s.stats(A, 1.0, 1_000.0).await;
    s.boost(A, NOW - DAY, 500).await; // ends right now
    s.boost(A, NOW - 100, 10).await;
    s.boost(A, NOW - 50, 60).await;
    s.boost(A, NOW - 10, 9).await;
    s.boost(B, NOW, 200).await;
    let boosts = async || {
        let feed = s.json("/api/tokens").await["tokens"][0].clone();
        let page = s.json(&format!("/api/tokens/{A}")).await;
        assert_eq!((&feed["boosts"], &feed["boost_ends_at"]), (&page["boosts"], &page["boost_ends_at"]));
        (feed["boosts"].as_i64().unwrap(), feed["boost_ends_at"].as_i64())
    };
    assert_eq!(boosts().await, (70, Some(NOW - 50 + DAY)));

    for (hide, show) in [
        ("UPDATE stats SET liquidity_usd = 999", "UPDATE stats SET liquidity_usd = 1000"),
        ("UPDATE tokens SET status = 'blocked'", "UPDATE tokens SET status = 'flagged'"),
        ("UPDATE tokens SET risk = '{\"honeypot\":true}'", "UPDATE tokens SET risk = '{\"honeypot\":false}'"),
        ("UPDATE tokens SET risk = '{\"cannot_buy\":true}'", "UPDATE tokens SET risk = NULL"),
        ("UPDATE tokens SET risk = '{\"cannot_sell_all\":true}'", "UPDATE tokens SET risk = '{\"mintable\":true}'"),
    ] {
        s.exec(hide).await;
        s.next_tick();
        assert_eq!(boosts().await, (0, None), "{hide}");
        s.exec(show).await;
        s.next_tick();
        assert_eq!(boosts().await.0, 70, "{show}");
    }
    s.exec(&format!("UPDATE tokens SET first_liq_at = {}", NOW - DAY - 1)).await;
    let v = s.json(&format!("/api/tokens/{A}")).await;
    assert_eq!((&v["archived"], &v["boosts"]), (&json!(true), &json!(0)));
}

#[sqlx::test]
async fn boosts_page(pool: PgPool) {
    let s = server_with(pool, Some(CONTRACT)).await;
    let v = s.json("/api/boosts").await;
    assert_eq!(
        v,
        json!({
            "enabled": true, "contract": CONTRACT, "treasury": "0xsafe", "chain_id": 196, "okb_usd": 50.0, "usd_per_boost": 1,
            "packs": [{ "boosts": 10, "usd": 10, "hours": 12 }, { "boosts": 50, "usd": 50, "hours": 24 }, { "boosts": 200, "usd": 200, "hours": 24 }],
            "golden_from": 200, "total_usd": 0.0, "total_okb": 0.0, "count": 0, "recent": [],
        })
    );
    s.token(A, "A\u{202e}AA", NOW - 60).await;
    for i in 0..20 {
        s.boost(A, NOW - 100 + i, 10).await;
    }
    s.boost(B, NOW - 50, 25).await;
    s.boost(A, NOW - 40, 3).await;
    assert_eq!(s.json("/api/boosts").await["count"], 0, "cached until the next tick");
    s.next_tick();
    let v = s.json("/api/boosts").await;
    assert_eq!((&v["count"], &v["total_usd"], &v["total_okb"]), (&json!(22), &json!(228.0), &json!(11.0)));
    let recent = v["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 20);
    assert_eq!(
        recent[0],
        json!({ "token": B, "symbol": null, "logo": null, "payer": "0xpayer", "usd": 25.0, "boosts": 25, "at": NOW - 50, "ends_at": NOW - 50 + DAY, "tx": "b20" })
    );
    assert_eq!((&recent[1]["symbol"], &recent[1]["tx"]), (&json!("AAA"), &json!("b19")));

    // b0 is number 21: gone from the list, still found by itself. In capitals too, as some wallets write a hash.
    assert!(recent.iter().all(|x| x["tx"] != "b0"));
    assert_eq!(s.json("/api/boosts/B0").await, json!([{ "token": A, "boosts": 10, "active": true }]));
    // b21 bought nothing. b0 ends at the same second as the clock, then before it, while others go on.
    assert_eq!(s.json("/api/boosts/b21").await, json!([{ "token": A, "boosts": 0, "active": false }]));
    for (ends, active) in [(NOW + 1, true), (NOW, false), (NOW - 1, false)] {
        s.exec(&format!("UPDATE boosts SET ends_at = {ends} WHERE tx = 'b0'")).await;
        assert_eq!(s.json("/api/boosts/b0").await, json!([{ "token": A, "boosts": 10, "active": active }]), "{ends}");
    }
    assert_eq!(s.json("/api/boosts/b99").await, json!([]));
}

/// Whatever is still in the table from when the feature was on.
#[sqlx::test]
async fn no_boosts_without_a_contract(pool: PgPool) {
    let s = server(pool).await;
    s.token(A, "AAA", NOW - 60).await;
    s.stats(A, 1.0, 5_000.0).await;
    s.boost(A, NOW, 200).await;
    assert_eq!(s.json("/api/boosts").await, json!({ "enabled": false }));
    assert_eq!(s.json("/api/boosts/b0").await, json!([]));
    assert_eq!(s.json("/api/tokens").await["tokens"][0]["boosts"], 0);
    assert_eq!(s.json(&format!("/api/tokens/{A}")).await["boost_ends_at"], Value::Null);
}

#[test]
fn trending_score_formula() {
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} {b}");
    let plain = (1001f64).ln() * 3.0;
    close(trending_score(1000.0, 9, 0), plain);
    close(trending_score(1000.0, 9, 10), plain * 1.1);
    close(trending_score(1000.0, 9, 50), plain * 1.5);
    close(trending_score(1000.0, 9, 200), plain * 3.0);
    close(trending_score(1000.0, 9, 5000), plain * 3.0);
    close(trending_score(0.0, 9, 200), 0.0);
}

fn address(i: i64) -> String {
    format!("0x{i:040}")
}

/// (address, rank) in the order of the feed.
async fn ranks(s: &Server) -> Vec<(String, Option<u64>)> {
    let v = s.json("/api/tokens").await;
    let row = |r: &Value| (r["address"].as_str().unwrap().to_string(), r["trending_rank"].as_u64());
    v["tokens"].as_array().unwrap().iter().map(row).collect()
}

/// Tokens 1 to 14, the oldest first, each with more traders than the one before it.
async fn market(pool: PgPool, boost_contract: Option<&str>) -> Server {
    let s = server_with(pool, boost_contract).await;
    for i in 1..=14 {
        s.token(&address(i), "T", NOW - 1000 + i).await;
        s.stats(&address(i), 1.0, 5_000.0).await;
        s.traders(&address(i), 5 + i).await;
    }
    s
}

#[sqlx::test]
async fn boosted_tokens_follow_after_the_top_10(pool: PgPool) {
    let first = market(pool, None).await;
    // The same data, seen by a server with the contract.
    let second = server_on(first.db.clone(), Some(CONTRACT)).await;
    for (contract, s) in [(None, first), (Some(CONTRACT), second)] {
        let rank = |i: i64| (15 - i <= 10).then_some(15 - i as u64);
        let plain: Vec<_> = (1..=14).rev().map(|i| (address(i), rank(i))).collect();
        assert_eq!(ranks(&s).await, plain);
        if contract.is_none() {
            continue;
        }
        // Not enough for the top 10, for either of them.
        s.boost(&address(1), NOW, 10).await;
        s.boost(&address(2), NOW, 10).await;
        s.next_tick();
        let after = ranks(&s).await;
        assert_eq!(after[..12], plain[..12]);
        assert_eq!(after[12..], [(address(2), Some(11)), (address(1), Some(12))]);
        // Triples the score: first place, and the last of the ten drops out.
        s.boost(&address(3), NOW, 200).await;
        s.next_tick();
        let after = ranks(&s).await;
        assert!(after.iter().map(|r| &r.0).eq(plain.iter().map(|r| &r.0)), "same order in the feed");
        let of = |i: i64| after[14 - i as usize].1;
        assert_eq!((of(3), of(14), of(6), of(5)), (Some(1), Some(2), Some(10), None));
        assert_eq!((of(2), of(1)), (Some(11), Some(12)));
    }
}

#[sqlx::test]
async fn who_may_be_in_the_trending_bar(pool: PgPool) {
    let s = market(pool, Some(CONTRACT)).await;
    let top = address(14);
    s.boost(&top, NOW, 200).await;
    let rank = async || {
        s.next_tick();
        ranks(&s).await.into_iter().find(|r| r.0 == top).unwrap().1
    };
    assert_eq!(rank().await, Some(1));
    for (hide, show) in [
        (
            "UPDATE stats SET liquidity_usd = 999 WHERE token = ?1",
            "UPDATE stats SET liquidity_usd = 1000 WHERE token = ?1",
        ),
        (
            "UPDATE tokens SET status = 'blocked' WHERE address = ?1",
            "UPDATE tokens SET status = 'watching' WHERE address = ?1",
        ),
        (
            "UPDATE tokens SET risk = '{\"honeypot\":true}' WHERE address = ?1",
            "UPDATE tokens SET risk = NULL WHERE address = ?1",
        ),
        // Four known wallets; the others have not been looked up.
        (
            "UPDATE swaps SET wallet = NULL WHERE token = ?1 AND log_index > 1003",
            "UPDATE swaps SET wallet = log_index WHERE token = ?1",
        ),
        ("UPDATE swaps SET at = at - 3540 WHERE token = ?1", "UPDATE swaps SET at = at + 1 WHERE token = ?1"),
    ] {
        s.exec(&hide.replace("?1", &format!("'{top}'"))).await;
        assert_eq!(rank().await, None, "{hide}");
        s.exec(&show.replace("?1", &format!("'{top}'"))).await;
        assert_eq!(rank().await, Some(1), "{show}");
    }
    let v = s.json("/api/tokens").await;
    assert_eq!((&v["tokens"][0]["volume_1h"], &v["tokens"][0]["wallets_1h"]), (&json!(190.0), &json!(19)));
    assert_eq!(s.json(&format!("/api/tokens/{top}")).await["trending_rank"], Value::Null);
}

/// All a boost may change in the API are the boost fields and the trending rank.
#[sqlx::test]
async fn boosts_change_no_list_and_no_record(pool: PgPool) {
    let s = market(pool, Some(CONTRACT)).await;
    s.flag(&address(4), NOW - 100, 6.0, None).await;
    s.flag(&address(9), NOW - 200, 6.0, None).await;
    let read = async || {
        let mut feed = s.json("/api/tokens").await;
        for row in feed["tokens"].as_array_mut().unwrap() {
            for key in ["boosts", "boost_ends_at", "trending_rank"] {
                row.as_object_mut().unwrap().remove(key).unwrap();
            }
        }
        feed["lag_secs"] = Value::Null; // wall clock
        feed["block"] = Value::Null;
        (feed, s.json("/api/record").await)
    };
    let before = read().await;
    for i in [1, 4, 7] {
        s.boost(&address(i), NOW, 1000).await;
    }
    s.next_tick();
    assert_eq!(s.json("/api/tokens").await["tokens"][13]["boosts"], 1000);
    assert_eq!(read().await, before);
}

#[sqlx::test]
async fn body_is_shared_until_the_next_tick(pool: PgPool) {
    let s = server(pool).await;
    assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
    s.token(A, "AAA", NOW - 60).await;
    s.stats(A, 1.0, 500.0).await;
    assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
    s.tick.send_replace(Some((105, NOW + 5)));
    assert_eq!(s.json("/api/tokens").await["tokens"][0]["address"], A);
}

#[sqlx::test]
async fn before_the_first_tick(pool: PgPool) {
    let s = server(pool).await;
    s.tick.send_replace(None);
    let v = s.json("/api/tokens").await;
    assert_eq!((&v["block"], &v["lag_secs"]), (&Value::Null, &Value::Null));
}

#[sqlx::test]
async fn spark_keeps_the_last_30_traded_minutes(pool: PgPool) {
    let s = server(pool).await;
    s.token(A, "AAA", NOW - 7200).await;
    s.stats(A, 1.0, 5_000.0).await;
    for i in 0..40 {
        s.swap(&format!("main{A}"), A, NOW - 120 * (40 - i), 0, i as f64).await;
    }
    let expected: Vec<f64> = (10..40).map(f64::from).collect();
    assert_eq!(s.json("/api/tokens").await["tokens"][0]["spark"], json!(expected));
}

#[sqlx::test]
async fn hostile_text(pool: PgPool) {
    assert_eq!(clean("  A\u{202e}B\n\u{200b}C\u{2066}\u{0}\t灯笼 🚀 "), "ABC灯笼 🚀");
    assert_eq!(clean(&"灯".repeat(40)), "灯".repeat(32));
    let s = server(pool).await;
    s.token(A, "\u{200b}\u{202e}\n", NOW - 60).await;
    s.stats(A, 1.0, 500.0).await;
    s.flag(A, NOW, 2.0, None).await;
    s.token(B, "<img src=x>\u{202e}", NOW - 70).await;
    s.stats(B, 1.0, 500.0).await;
    let v = s.json("/api/tokens").await;
    assert_eq!(v["tokens"][0]["symbol"], "0xaaaaaaaa");
    assert_eq!(v["tokens"][1]["name"], "<img src=x>");
    assert_eq!(s.json("/api/record").await["items"][0]["name"], "0xaaaaaaaa");
}

#[sqlx::test]
async fn token_detail(pool: PgPool) {
    let s = server(pool).await;
    s.token(A, "AAA", NOW - 7200).await;
    s.exec(&format!("INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block) VALUES ('p1', '{A}', '{NATIVE}', true, 'potato_v2', 1)")).await;
    let v = s.json(&format!("/api/tokens/{}", A.to_uppercase().replace("0X", "0x"))).await;
    for key in ["dex", "price_usd", "swaps", "wallets_complete", "change_5m", "flag"] {
        assert!(v.as_object().unwrap().contains_key(key) && v[key].is_null(), "{key}");
    }
    assert_eq!(v["pools"], json!([{ "id": "p1", "dex": "PotatoSwap", "quote_symbol": "OKB" }]));
    for i in 0..60 {
        s.swap("p1", A, NOW - 60 + i, 0, 1.0).await;
    }
    let v = s.json(&format!("/api/tokens/{A}")).await;
    assert_eq!(v["address"], A);
    assert_eq!(v["trades"].as_array().unwrap().len(), 50);
    let tx = format!("txp1{}", NOW - 1);
    assert_eq!(
        v["trades"][0],
        json!({ "at": NOW - 1, "is_buy": true, "usd": 10.0, "price_usd": 1.0, "wallet": null, "tx": tx })
    );
}

#[sqlx::test]
async fn candles_from_the_main_pool(pool: PgPool) {
    let s = server(pool).await;
    s.token(A, "AAA", NOW - 7200).await;
    s.token(B, "BBB", NOW - 7200).await;
    s.stats(A, 1.0, 5_000.0).await;
    let main = format!("main{A}");
    for (at, log_index, price) in [(0, 0, 5.0), (0, 1, 3.0), (30, 0, 8.0), (59, 0, 6.0), (60, 0, 7.0), (300, 0, 2.0)] {
        s.swap(&main, A, NOW + at, log_index, price).await;
    }
    s.swap("other", A, NOW + 1, 0, 999.0).await;
    let v = s.json(&format!("/api/tokens/{A}/candles?tf=60")).await;
    let candle = |time, open, high, low, close, volume| json!({ "time": NOW + time, "open": open, "high": high, "low": low, "close": close, "volume": volume });
    let last = candle(300, 2.0, 2.0, 2.0, 2.0, 10.0);
    assert_eq!(v, json!([candle(0, 5.0, 8.0, 3.0, 6.0, 40.0), candle(60, 7.0, 7.0, 7.0, 7.0, 10.0), last]));
    let v = s.json(&format!("/api/tokens/{A}/candles?tf=300")).await;
    assert_eq!(v, json!([candle(0, 5.0, 8.0, 3.0, 7.0, 50.0), last]));
    assert_eq!(s.json(&format!("/api/tokens/{B}/candles?tf=900")).await, json!([]));
}

#[sqlx::test]
async fn archived_tokens_show_no_live_changes(pool: PgPool) {
    let s = server(pool).await;
    for (address, flagged) in [(A, false), (B, true)] {
        s.token(address, "T", NOW - 3 * DAY).await;
        s.stats(address, 4.0, 20_000.0).await;
        s.swap(&format!("main{address}"), address, NOW - 400, 0, 4.0).await;
        s.swap(&format!("main{address}"), address, NOW - 5, 0, 8.0).await;
        if flagged {
            s.flag(address, NOW - 2 * DAY, 6.0, Some(5.0)).await;
        }
        let v = s.json(&format!("/api/tokens/{address}")).await;
        assert_eq!((&v["archived"], &v["price_usd"], &v["change_5m"]), (&json!(true), &json!(4.0), &Value::Null));
        assert_eq!(v["stats_at"], json!(0));
    }
    assert_eq!(s.json(&format!("/api/tokens/{B}")).await["flag"]["x_24h"], json!(2.5));
    // An open flag is still followed, however old the token is.
    const C: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
    s.token(C, "C", NOW - DAY - 100).await;
    s.stats(C, 4.0, 20_000.0).await;
    s.flag(C, NOW - 100, 6.0, None).await;
    assert_eq!(s.json(&format!("/api/tokens/{C}")).await["archived"], json!(false));
}

/// A at price 8, imported and looked at just now, with trades at these ages.
async fn imported(pool: PgPool, ages: &[(i64, f64)]) -> Server {
    let s = server(pool).await;
    s.token(A, "AAA", 0).await;
    s.exec(&format!("UPDATE tokens SET status = 'imported', viewed_at = {}", wall_clock())).await;
    s.stats(A, 8.0, 20_000.0).await;
    for (age, price) in ages {
        s.swap(&format!("main{A}"), A, NOW - age, 0, *price).await;
    }
    s
}

#[sqlx::test]
async fn imported_tokens_are_only_on_their_own_page(pool: PgPool) {
    let s = imported(pool, &[(10, 8.0)]).await;
    assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
    assert_eq!(s.json("/api/record").await["items"], json!([]));
    let v = s.json(&format!("/api/tokens/{A}")).await;
    assert_eq!((&v["imported"], &v["archived"], &v["price_usd"]), (&json!(true), &json!(false), &json!(8.0)));
    for key in ["first_liq_at", "buyers", "sellers", "wallets_complete", "flag"] {
        assert!(v.as_object().unwrap().contains_key(key) && v[key].is_null(), "{key}");
    }
}

#[sqlx::test]
async fn changes_of_imported_tokens_need_their_history(pool: PgPool) {
    let s = imported(pool, &[(80_000, 1.0), (22_000, 2.0), (4_000, 4.0), (10, 8.0)]).await;
    let changes = async || {
        let v = s.json(&format!("/api/tokens/{A}")).await;
        ["change_5m", "change_1h", "change_6h", "change_24h"].map(|k| v[k].as_f64())
    };
    // `swap` uses the time as the block. Loaded back to 2 h ago, 5 h ago, 7 h ago; the older trade is from before a gap.
    s.exec(&format!("UPDATE tokens SET gap_from = {}, gap_to = {}", NOW - 70_000, NOW - 1_800)).await;
    assert_eq!(changes().await, [None; 4]);
    s.exec(&format!("UPDATE tokens SET gap_to = {}", NOW - 7_200)).await;
    assert_eq!(changes().await, [Some(100.0), Some(100.0), None, None]);
    s.exec(&format!("UPDATE tokens SET gap_to = {}", NOW - 25_000)).await;
    assert_eq!(changes().await, [Some(100.0), Some(100.0), Some(300.0), None]);
    // Complete: the oldest stored trade stands for 24 h ago.
    s.exec("UPDATE tokens SET gap_from = NULL, gap_to = NULL").await;
    assert_eq!(changes().await, [Some(100.0), Some(100.0), Some(300.0), Some(700.0)]);

    // All trades within the last hour: no "since the first trade" for the shorter periods.
    s.exec(&format!("DELETE FROM swaps WHERE at < {}", NOW - 3_000)).await;
    s.swap(&format!("main{A}"), A, NOW - 200, 0, 4.0).await;
    assert_eq!(changes().await, [None, None, None, Some(100.0)]);
}

#[sqlx::test]
async fn import_replies_always_have_a_state(pool: PgPool) {
    let s = imported(pool, &[(10, 8.0)]).await;
    let ask = async |post: bool, address: &str| {
        let url = format!("{}/api/import/{address}", s.url);
        let http = reqwest::Client::new();
        let res = if post { http.post(url) } else { http.get(url) }.send().await.unwrap();
        (res.status().as_u16(), res.json::<Value>().await.unwrap())
    };
    let state = |state: &str| json!({ "state": state, "progress": null });
    assert_eq!(ask(true, "0x12").await, (400, state("not_found")));
    assert_eq!(ask(false, "0x12").await, (400, state("not_found")));
    assert_eq!(ask(true, A).await, (200, state("ready")));
    // Reading never starts one.
    assert_eq!(ask(false, B).await, (404, state("busy")));
    assert_eq!(ask(false, B).await, (404, state("busy")));
    assert_eq!(ask(true, &B.to_uppercase().replace("0X", "0x")).await, (200, state("queued")));
    assert_eq!(ask(false, B).await, (200, state("queued")));

    // Opening the page of a token that is no longer followed starts the import of what is missing.
    s.exec("UPDATE tokens SET viewed_at = NULL, gap_from = 5").await;
    assert_eq!(s.json(&format!("/api/tokens/{A}")).await["archived"], json!(true));
    assert_eq!(ask(false, A).await, (200, state("queued")));
}

#[sqlx::test]
async fn record_numbers(pool: PgPool) {
    let s = server(pool).await;
    let next_tick = || s.tick.send_modify(|t| *t = t.map(|(b, n)| (b + 1, n + 1)));
    // The flag price is 2.0.
    s.token("t0", "T0", 0).await;
    s.stats("t0", 3.0, 999.0).await;
    s.flag("t0", NOW, 10.0, None).await;
    let v = s.json("/api/record").await;
    assert_eq!((&v["total"], &v["final_count"]), (&json!(1), &json!(0)));
    for key in ["reached_2x", "median_peak_x", "median_24h_x", "lost_90"] {
        assert_eq!(v[key], Value::Null, "{key}");
    }
    assert_eq!(
        v["items"][0],
        json!({ "address": "t0", "logo": null, "symbol": "T0", "name": "T0", "at": NOW, "mcap_usd": 4000.0, "peak_x": 5.0, "now_x": 0.0, "x_24h": null })
    );

    for (i, (peak, end)) in [(4.0, 0.2), (2.0, 0.0), (8.0, 6.0)].into_iter().enumerate() {
        let address = format!("t{}", i + 1);
        s.token(&address, &address, 0).await;
        s.flag(&address, NOW - DAY - i as i64, peak, Some(end)).await;
    }
    s.stats("t1", 3.0, 50_000.0).await; // left over from when it was followed
    next_tick();
    let v = s.json("/api/record").await;
    assert_eq!((&v["total"], &v["final_count"]), (&json!(4), &json!(3)));
    assert_eq!((&v["median_peak_x"], &v["median_24h_x"]), (&json!(2.0), &json!(0.1)));
    assert_eq!((&v["reached_2x"], &v["lost_90"]), (&json!(2.0 / 3.0), &json!(2.0 / 3.0)));
    assert_eq!((&v["items"][1]["address"], &v["items"][1]["now_x"]), (&json!("t1"), &Value::Null));

    s.token("t4", "t4", 0).await;
    s.flag("t4", NOW - 2 * DAY, 3.0, Some(1.0)).await;
    next_tick();
    let v = s.json("/api/record").await;
    assert_eq!((&v["median_peak_x"], &v["median_24h_x"]), (&json!(1.75), &json!(0.3)));
    assert_eq!((&v["reached_2x"], &v["lost_90"]), (&json!(0.5), &json!(0.5)));
}

#[sqlx::test]
async fn bad_requests(pool: PgPool) {
    let s = server(pool).await;
    s.token(A, "AAA", NOW).await;
    for (path, status) in [
        (format!("/api/tokens/{B}"), 404),
        (format!("/api/tokens/{B}/candles?tf=60"), 404),
        ("/api/nope".into(), 404),
        ("/api/tokens/0x12".into(), 400),
        (format!("/api/tokens/{}g", &A[..41]), 400),
        ("/api/tokens/nope/candles?tf=60".into(), 400),
        (format!("/api/tokens/{A}/candles"), 400),
        (format!("/api/tokens/{A}/candles?tf=61"), 400),
    ] {
        let res = s.get(&path).await;
        assert_eq!(res.status(), status, "{path}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string(), "{path}");
    }
}

#[tokio::test]
async fn static_files() {
    let dist = |path: &str| {
        let (body, content_type) = match path {
            "index.html" => ("<html>", "text/html"),
            "favicon.svg" => ("<svg>", "image/svg+xml"),
            "assets/index-abc.js" => ("js", "text/javascript"),
            _ => return None,
        };
        Some((body.as_bytes().into(), content_type.to_string()))
    };
    for (path, status, content_type, immutable) in [
        ("/", 200, "text/html", false),
        ("/index.html", 200, "text/html", false),
        ("/token/0x1", 200, "text/html", false),
        ("/favicon.svg", 200, "image/svg+xml", false),
        ("/assets/index-abc.js", 200, "text/javascript", true),
        ("/assets/index-old.js", 404, "application/json", false),
        ("/api/nope", 404, "application/json", false),
    ] {
        let res = file_response(path, dist);
        assert_eq!(res.status(), status, "{path}");
        assert_eq!(res.headers()["content-type"], content_type, "{path}");
        let cache = res.headers().get("cache-control").map(|v| v.to_str().unwrap());
        assert_eq!(cache, immutable.then_some("public, max-age=31536000, immutable"), "{path}");
    }

    let res = file_response("/", |_| None);
    assert_eq!(res.status(), 503);
    let body = axum::body::to_bytes(res.into_body(), 1000).await.unwrap();
    assert!(body.starts_with(b"The frontend has not been built"));
    assert_eq!(file_response("/assets/index-abc.js", |_| None).status(), 404);
}

/// Whatever the state of web/dist.
#[sqlx::test]
async fn common_headers(pool: PgPool) {
    let s = server(pool).await;
    for path in ["/", "/assets/missing.js", "/api/record", "/api/nope"] {
        let res = s.get(path).await;
        let header = |name: &str| res.headers()[name].to_str().unwrap();
        assert!(header("content-security-policy").starts_with("default-src 'self'"));
        assert!(!header("content-security-policy").contains("unsafe"));
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert_eq!(header("referrer-policy"), "no-referrer");
        assert_eq!(header("cache-control"), "no-cache", "{path}");
    }
}

#[sqlx::test]
async fn sse_ticks(pool: PgPool) {
    let s = server(pool).await;
    let mut res = s.get("/api/events").await;
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    s.tick.send_replace(Some((105, NOW + 5)));
    let chunk = String::from_utf8(res.chunk().await.unwrap().unwrap().to_vec()).unwrap();
    assert!(chunk.starts_with("event: tick\ndata: {"), "{chunk}");
    let data: Value = serde_json::from_str(chunk.split_once("data: ").unwrap().1.trim()).unwrap();
    assert_eq!((&data["block"], &data["now"]), (&json!(105), &json!(NOW + 5)));
    assert!(data["lag_secs"].is_i64());
}
