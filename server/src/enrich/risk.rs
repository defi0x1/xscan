//! Honeypot, tax and holder data from GoPlus and OKX.
use crate::{Ctx, config::Okx, types::Risk};
use anyhow::{Result, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};
use chrono::{SecondsFormat, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use sqlx::types::Json;
use std::{sync::LazyLock, time::Duration};

const RECHECK_SECS: i64 = 600;

static HTTP: LazyLock<reqwest::Client> =
    LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(5)).build().expect("http client"));

/// Fresh risk on top of what is already stored, and whether every source replied ("unknown token" is a reply).
/// GoPlus plus OKX (when configured), in parallel, 5 s at most. Missing data stays None.
pub async fn check(ctx: &Ctx, token: &str) -> (Risk, bool) {
    let new = fetch(ctx, token).await;
    let old = stored(ctx, token).await.unwrap_or_default();
    let answered = new.answered;
    (new.over(old).unwrap_or_default(), answered)
}

async fn stored(ctx: &Ctx, token: &str) -> Result<Option<Risk>> {
    let risk: Option<Option<Json<Risk>>> = sqlx::query_scalar("SELECT risk FROM tokens WHERE address = $1")
        .bind(token)
        .fetch_optional(&mut *ctx.db.conn().await?)
        .await?;
    Ok(risk.flatten().map(|r| r.0))
}

struct Fetched {
    /// None when no source knows the token.
    risk: Option<Risk>,
    /// Every configured source had data.
    complete: bool,
    /// No source failed.
    answered: bool,
}

impl Fetched {
    /// A source that gave nothing leaves what was known from it.
    fn over(self, old: Option<Risk>) -> Option<Risk> {
        if self.complete { self.risk } else { merge(self.risk, old) }
    }
}

/// Keep tokens.risk fresh for tokens with liquidity >= watch_liq.
pub async fn run(ctx: Ctx) -> Result<()> {
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if let Some((token, old)) = next_token(&ctx, Utc::now().timestamp()).await? {
            let mut new = fetch(&ctx, &token).await;
            if ctx.cfg.okx.is_none()
                && let Some(risk) = &mut new.risk
            {
                risk.top10_pct = top10(&token).await.or(old.as_ref().and_then(|o| o.top10_pct));
                risk.top10_approx = risk.top10_pct.is_some();
            }
            save(&ctx, &token, old, new, Utc::now().timestamp()).await?;
        }
    }
}

/// The token to check now, with the risk already known.
async fn next_token(ctx: &Ctx, now: i64) -> Result<Option<(String, Option<Risk>)>> {
    let row: Option<(String, Option<Json<Risk>>)> = sqlx::query_as(
        "SELECT t.address, t.risk FROM tokens t JOIN stats s ON s.token = t.address
         WHERE s.liquidity_usd >= $1 AND (t.first_liq_at >= $2 OR t.viewed_at IS NOT NULL) AND (t.risk_at IS NULL OR t.risk_at < $3)
         ORDER BY t.risk_at NULLS FIRST LIMIT 1",
    )
    .bind(ctx.cfg.watch_liq)
    .bind(now - 24 * 3600)
    .bind(now - RECHECK_SECS)
    .fetch_optional(&mut *ctx.db.conn().await?)
    .await?;
    Ok(row.map(|(token, risk)| (token, risk.map(|r| r.0))))
}

/// risk_at moves even when both failed,
/// or one token the sources cannot answer would block all others.
async fn save(ctx: &Ctx, token: &str, old: Option<Risk>, new: Fetched, now: i64) -> Result<()> {
    sqlx::query("UPDATE tokens SET risk = COALESCE($2, risk), risk_at = $3 WHERE address = $1")
        .bind(token)
        .bind(new.over(old).map(Json))
        .bind(now)
        .execute(&mut *ctx.db.conn().await?)
        .await?;
    Ok(())
}

async fn fetch(ctx: &Ctx, token: &str) -> Fetched {
    let okx = async {
        match &ctx.cfg.okx {
            Some(keys) => Some(okx(keys, token).await),
            None => None,
        }
    };
    let (goplus, okx) = tokio::join!(goplus(token), okx);
    let answered = goplus.is_ok() && !matches!(okx, Some(Err(_)));
    let complete = matches!(goplus, Ok(Some(_))) && matches!(okx, None | Some(Ok(Some(_))));
    let ok = |source: &str, r: Result<Option<Risk>>| {
        r.inspect_err(|e| tracing::warn!(token, "{source}: {e:#}")).ok().flatten()
    };
    Fetched { risk: merge(ok("GoPlus", goplus), okx.and_then(|r| ok("OKX", r))), complete, answered }
}

/// `a` wins, `b` fills the gaps. Honeypot is true if either says so.
fn merge(a: Option<Risk>, b: Option<Risk>) -> Option<Risk> {
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        (a, b) => return a.or(b),
    };
    Some(Risk {
        honeypot: if b.honeypot == Some(true) { b.honeypot } else { a.honeypot.or(b.honeypot) },
        cannot_buy: a.cannot_buy.or(b.cannot_buy),
        cannot_sell_all: a.cannot_sell_all.or(b.cannot_sell_all),
        mintable: a.mintable.or(b.mintable),
        verified: a.verified.or(b.verified),
        buy_tax_pct: a.buy_tax_pct.or(b.buy_tax_pct),
        sell_tax_pct: a.sell_tax_pct.or(b.sell_tax_pct),
        top10_pct: a.top10_pct.or(b.top10_pct),
        top10_approx: if a.top10_pct.is_some() { a.top10_approx } else { b.top10_approx },
        dev_pct: a.dev_pct.or(b.dev_pct),
        dev_rug_count: a.dev_rug_count.or(b.dev_rug_count),
        rwa: a.rwa.or(b.rwa),
    })
}

/// Stand-in until there is an OKX key. The keyless limit is about 5 calls a minute, so a miss is normal.
async fn top10(token: &str) -> Option<f64> {
    let url = format!("https://api.geckoterminal.com/api/v2/networks/x-layer/tokens/{token}/info");
    let body: Value = HTTP.get(url).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    number(&body["data"]["attributes"]["holders"]["distribution_percentage"]["top_10"])
}

async fn goplus(token: &str) -> Result<Option<Risk>> {
    let url = format!("https://api.gopluslabs.io/api/v1/token_security/196?contract_addresses={token}");
    let body: Value = HTTP.get(url).send().await?.error_for_status()?.json().await?;
    parse_goplus(&body, token)
}

/// None when GoPlus does not know the token.
fn parse_goplus(body: &Value, token: &str) -> Result<Option<Risk>> {
    ensure!(body["code"] == 1, "code {}: {}", body["code"], body["message"]);
    let Some(t) = body["result"].get(token) else { return Ok(None) };
    let flag = |k: &str| match t[k].as_str() {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    let percent = |k: &str| number(&t[k]).map(|x| x * 100.0);
    Ok(Some(Risk {
        honeypot: flag("is_honeypot"),
        cannot_buy: flag("cannot_buy"),
        cannot_sell_all: flag("cannot_sell_all"),
        mintable: flag("is_mintable"),
        verified: flag("is_open_source"),
        buy_tax_pct: percent("buy_tax"),
        sell_tax_pct: percent("sell_tax"),
        ..Risk::default()
    }))
}

async fn okx(keys: &Okx, token: &str) -> Result<Option<Risk>> {
    let path = format!("/api/v6/dex/market/token/advanced-info?chainIndex=196&tokenContractAddress={token}");
    let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let body: Value = HTTP
        .get(format!("https://web3.okx.com{path}"))
        .header("OK-ACCESS-KEY", &keys.key)
        .header("OK-ACCESS-PASSPHRASE", &keys.passphrase)
        .header("OK-ACCESS-SIGN", sign(&keys.secret, &timestamp, &path))
        .header("OK-ACCESS-TIMESTAMP", timestamp)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    parse_okx(&body)
}

fn sign(secret: &str, timestamp: &str, path: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(format!("{timestamp}GET{path}").as_bytes());
    BASE64_STANDARD.encode(mac.finalize().into_bytes())
}

/// None when OKX does not know the token.
fn parse_okx(body: &Value) -> Result<Option<Risk>> {
    ensure!(body["code"] == "0", "code {}: {}", body["code"], body["msg"]);
    let Some(d) = body["data"].as_object() else { return Ok(None) };
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let tags: Option<Vec<&str>> = get("tokenTags").as_array().map(|a| a.iter().filter_map(Value::as_str).collect());
    let stock = !get("stockProfile").is_null();
    let rwa_tag = tags.as_ref().map(|t| t.iter().any(|t| t.starts_with("rwa")));
    Ok(Some(Risk {
        // No honeypot tag is not a statement that the token is safe.
        honeypot: tags.is_some_and(|t| t.contains(&"honeypot")).then_some(true),
        top10_pct: number(get("top10HoldPercent")),
        dev_pct: number(get("devHoldingPercent")),
        dev_rug_count: get("devRugPullTokenCount").as_str().and_then(|s| s.parse().ok()),
        rwa: if stock { Some(true) } else { rwa_tag },
        ..Risk::default()
    }))
}

fn number(v: &Value) -> Option<f64> {
    v.as_str()?.parse().ok().filter(|x: &f64| x.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn got(risk: Option<Risk>, complete: bool) -> Fetched {
        Fetched { risk, complete, answered: complete }
    }

    #[test]
    fn a_failed_source_keeps_a_known_honeypot() {
        let known = Risk { honeypot: Some(true), ..Risk::default() };
        assert!(got(None, false).over(Some(known.clone())).unwrap().blocks_flag());
        let okx_only = Risk { top10_pct: Some(12.0), ..Risk::default() };
        assert!(got(Some(okx_only), false).over(Some(known)).unwrap().blocks_flag());
    }
    use crate::{
        chain::rpc::Rpc,
        config::Config,
        db::{Db, testing::exec},
    };
    use serde_json::json;
    use sqlx::PgPool;
    use std::sync::Arc;

    fn ctx(pool: PgPool) -> Ctx {
        let mut cfg = Config::from_env().unwrap();
        cfg.okx = None;
        cfg.watch_liq = 1_000.0;
        let okb_usd = tokio::sync::watch::channel(50.0).1;
        Ctx { cfg: Arc::new(cfg), db: Db::from(pool), rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]), okb_usd }
    }

    #[test]
    fn goplus_empty_missing_and_set() {
        let body = json!({ "code": 1, "message": "OK", "result": { "0xa": {
            "is_honeypot": "1", "cannot_buy": "", "is_mintable": "0", "is_open_source": "1", "buy_tax": "", "sell_tax": "0.05"
        } } });
        let r = parse_goplus(&body, "0xa").unwrap().unwrap();
        assert_eq!((r.honeypot, r.cannot_buy, r.cannot_sell_all), (Some(true), None, None));
        assert_eq!((r.mintable, r.verified), (Some(false), Some(true)));
        assert_eq!((r.buy_tax_pct, r.sell_tax_pct), (None, Some(5.0)));
        assert!(r.blocks_flag());
        assert_eq!(parse_goplus(&body, "0xb").unwrap(), None);
        assert_eq!(parse_goplus(&json!({ "code": 1, "result": null }), "0xa").unwrap(), None);
        assert!(parse_goplus(&json!({ "code": 4029, "message": "too many requests" }), "0xa").is_err());
    }

    #[test]
    fn okx_empty_missing_and_set() {
        let parse = |data: Value| parse_okx(&json!({ "code": "0", "data": data, "msg": "" })).unwrap().unwrap();
        let r = parse(json!({ "top10HoldPercent": "92.3947", "devHoldingPercent": "", "devRugPullTokenCount": "3",
            "tokenTags": ["honeypot"], "stockProfile": null }));
        assert_eq!((r.top10_pct, r.dev_pct, r.dev_rug_count), (Some(92.3947), None, Some(3)));
        assert_eq!((r.honeypot, r.rwa), (Some(true), Some(false)));
        let r = parse(json!({ "devRugPullTokenCount": "" }));
        assert_eq!((r.dev_rug_count, r.honeypot, r.rwa), (None, None, None));
        assert_eq!(parse(json!({ "tokenTags": ["dexBoost", "rwaOndo"] })).rwa, Some(true));
        assert_eq!(parse(json!({ "tokenTags": [], "stockProfile": { "stockCode": "MU" } })).rwa, Some(true));
        assert!(parse_okx(&json!({ "code": "50111", "msg": "Invalid OK-ACCESS-KEY" })).is_err());
    }

    #[test]
    fn honeypot_if_either_says_so() {
        let risk = |honeypot| Some(Risk { honeypot, ..Risk::default() });
        let both = |a, b| merge(risk(a), risk(b)).unwrap().honeypot;
        assert_eq!(both(Some(false), Some(true)), Some(true));
        assert_eq!(both(Some(true), None), Some(true));
        assert_eq!(both(Some(false), None), Some(false));
        assert_eq!(both(None, None), None);
    }

    /// Expected value: printf '%s' '<timestamp>GET<path>' | openssl dgst -sha256 -hmac test-secret -binary | base64
    #[test]
    fn okx_signature_matches_openssl() {
        let path = "/api/v6/dex/market/token/advanced-info?chainIndex=196&tokenContractAddress=0xabc";
        assert_eq!(
            sign("test-secret", "2026-12-28T10:20:30.123Z", path),
            "5UOZljTh17uABP0kzWkWcAi0fG/cqq/ELnhq6yugP8o="
        );
    }

    #[sqlx::test]
    async fn picks_and_saves(pool: PgPool) {
        let ctx = ctx(pool);
        let now = 1_000_000;
        for (token, liq, first, risk_at) in [
            ("fresh", 5e3, now - 50, Some(now - 599)),
            ("oldest", 5e3, now - 50, Some(now - 900)),
            ("older", 5e3, now - 50, Some(now - 700)),
            ("new", 1e3, now - 50, None),
            ("poor", 999.0, now - 50, None),
            ("aged", 5e3, now - 90_000, None),
        ] {
            let risk_at = risk_at.map_or("NULL".into(), |at| at.to_string());
            exec(
                &ctx.db,
                &format!(
                    "INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at, risk_at)
                     VALUES ('{token}', '', '', 18, '1', {first}, {risk_at});
                     INSERT INTO stats VALUES ('{token}', 0, '', '', 1, 1, {liq}, 0, 0, 0, 0, 0, true)"
                ),
            )
            .await;
        }
        let known = Risk { honeypot: Some(true), top10_pct: Some(40.0), ..Risk::default() };
        let partial = Risk { honeypot: Some(false), mintable: Some(true), ..Risk::default() };
        for token in ["new", "oldest", "older"] {
            let (picked, old) = next_token(&ctx, now).await.unwrap().unwrap();
            assert_eq!(picked, token);
            assert!(old.is_none());
            save(&ctx, token, old, got(Some(known.clone()), true), now).await.unwrap();
        }
        assert!(next_token(&ctx, now).await.unwrap().is_none());

        save(&ctx, "new", Some(known.clone()), got(None, false), now).await.unwrap();
        let risk = stored(&ctx, "new").await.unwrap().unwrap();
        assert_eq!((risk.honeypot, risk.top10_pct), (Some(true), Some(40.0)));
        save(&ctx, "new", Some(known), got(Some(partial.clone()), false), now).await.unwrap();
        let risk = stored(&ctx, "new").await.unwrap().unwrap();
        assert_eq!((risk.honeypot, risk.top10_pct, risk.mintable), (Some(true), Some(40.0), Some(true)));
        save(&ctx, "new", None, got(Some(partial), true), now).await.unwrap();
        let risk = stored(&ctx, "new").await.unwrap().unwrap();
        assert_eq!((risk.honeypot, risk.top10_pct), (Some(false), None));
    }

    /// Live: WOKB.
    #[tokio::test]
    #[ignore = "asks the real GoPlus API, which limits requests"]
    async fn goplus_live() {
        let r = goplus(crate::chain::constants::WOKB).await.unwrap();
        let r = r.expect("GoPlus knows this token");
        assert_eq!((r.honeypot, r.verified), (Some(false), Some(true)));
    }
}
