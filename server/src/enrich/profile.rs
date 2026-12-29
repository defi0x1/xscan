//! Token logos and links, from the two launchpads that publish them: VECT (public API) and Flap (IPFS).
use crate::Ctx;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use image::{ImageFormat, ImageReader, Limits};
use reqwest::{StatusCode, Url};
use serde_json::Value;
use std::{io::Cursor, sync::LazyLock, time::Duration};

const RETRY_SECS: i64 = 1800;
const MAX_DOWNLOAD: usize = 6 << 20;
const LOGO_PX: u32 = 96;
/// The image URL is chosen by whoever made the token, so the server only ever fetches from these.
const HOSTS: [&str; 3] = ["vect.fun", "cdn.vect.fun", "flap.mypinata.cloud"];
const FLAP_IPFS: &str = "https://flap.mypinata.cloud/ipfs/";
/// metaURI()
const META_URI: &str = "metaURI()";

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        // A redirect would lead around HOSTS.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
});

#[derive(Debug, Default, PartialEq)]
struct Profile {
    image: Option<String>,
    website: Option<String>,
    twitter: Option<String>,
    telegram: Option<String>,
}

pub async fn run(ctx: Ctx) -> Result<()> {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let now = Utc::now().timestamp();
        let Some(token) = next_token(&ctx, now).await? else { continue };
        let (profile, logo) = match fetch(&ctx, &token).await {
            Ok(found) => found,
            Err(e) => {
                tracing::debug!(token, "profile: {e:#}");
                (Profile::default(), None)
            }
        };
        sqlx::query(
            "INSERT INTO profiles AS p (token, at, logo, website, twitter, telegram) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (token) DO UPDATE SET at = EXCLUDED.at, logo = COALESCE(EXCLUDED.logo, p.logo),
               website = COALESCE(EXCLUDED.website, p.website), twitter = COALESCE(EXCLUDED.twitter, p.twitter),
               telegram = COALESCE(EXCLUDED.telegram, p.telegram)",
        )
        .bind(&token)
        .bind(now)
        .bind(logo)
        .bind(profile.website)
        .bind(profile.twitter)
        .bind(profile.telegram)
        .execute(&mut *ctx.db.conn().await?)
        .await?;
    }
}

/// Most liquid first. Tokens without a logo are asked again, as launchpads can be slow or down.
async fn next_token(ctx: &Ctx, now: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token LEFT JOIN profiles p ON p.token = s.token
         WHERE (t.first_liq_at >= $1 OR t.viewed_at IS NOT NULL) AND s.liquidity_usd >= $2
           AND (p.at IS NULL OR (p.logo IS NULL AND p.at < $3))
         ORDER BY p.at IS NOT NULL, s.liquidity_usd DESC LIMIT 1",
    )
    .bind(now - 24 * 3600)
    .bind(ctx.cfg.watch_liq / 2.0)
    .bind(now - RETRY_SECS)
    .fetch_optional(&mut *ctx.db.conn().await?)
    .await?)
}

async fn fetch(ctx: &Ctx, token: &str) -> Result<(Profile, Option<Vec<u8>>)> {
    let profile = match vect(token).await? {
        Some(p) => p,
        None => flap(ctx, token).await?.unwrap_or_default(),
    };
    let logo = match &profile.image {
        // The links are still worth keeping when the picture is broken.
        Some(url) => download(url).await.inspect_err(|e| tracing::debug!(token, "logo: {e:#}")).ok(),
        None => None,
    };
    Ok((profile, logo))
}

async fn vect(token: &str) -> Result<Option<Profile>> {
    let res = HTTP.get(format!("https://vect.fun/api/v1/curve/tokens/{token}")).send().await?;
    if res.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let v: Value = res.error_for_status()?.json().await?;
    Ok(Some(parse(&v, |image| Some(image.to_string()))))
}

async fn flap(ctx: &Ctx, token: &str) -> Result<Option<Profile>> {
    let selector = alloy_primitives::keccak256(META_URI)[..4].to_vec();
    let Some(answer) = ctx.rpc.eth_call(token, selector).await? else { return Ok(None) };
    let Ok(uri) = <alloy_sol_types::sol_data::String as alloy_sol_types::SolType>::abi_decode(&answer) else {
        return Ok(None);
    };
    let Some(url) = ipfs(&uri) else { return Ok(None) };
    let v: Value = HTTP.get(url).send().await?.error_for_status()?.json().await?;
    Ok(Some(parse(&v, ipfs)))
}

/// Gateway URL of a bare content id. Anything else is refused.
fn ipfs(cid: &str) -> Option<String> {
    let valid = (40..=80).contains(&cid.len()) && cid.bytes().all(|b| b.is_ascii_alphanumeric());
    valid.then(|| format!("{FLAP_IPFS}{cid}"))
}

fn parse(v: &Value, image: impl Fn(&str) -> Option<String>) -> Profile {
    let link = |key: &str| {
        let url = Url::parse(v[key].as_str()?.trim()).ok()?;
        (matches!(url.scheme(), "http" | "https") && url.as_str().len() <= 300).then(|| url.to_string())
    };
    Profile {
        image: v["image"].as_str().and_then(image),
        website: link("website"),
        twitter: link("twitter"),
        telegram: link("telegram"),
    }
}

async fn download(url: &str) -> Result<Vec<u8>> {
    let url = Url::parse(url)?;
    let allowed = url.scheme() == "https" && url.host_str().is_some_and(|h| HOSTS.contains(&h));
    ensure!(allowed, "image host is not allowed");
    let mut res = HTTP.get(url).send().await?.error_for_status()?;
    let mut bytes = vec![];
    while let Some(chunk) = res.chunk().await? {
        bytes.extend_from_slice(&chunk);
        ensure!(bytes.len() <= MAX_DOWNLOAD, "image is too large");
    }
    tokio::task::spawn_blocking(move || shrink(&bytes)).await?
}

/// Decoding and encoding again also drops anything hidden in the file.
fn shrink(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(4096), Some(4096), Some(64 << 20));
    reader.limits(limits);
    let mut png = vec![];
    reader
        .decode()
        .context("not an image")?
        .thumbnail(LOGO_PX, LOGO_PX)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_web_links_and_content_ids() {
        let cid = "bafkreidweqxwubvudisuc623hodxc6uipticupfrna2eqsdytrtuurt5yu";
        let v = json!({ "image": cid, "website": "javascript:alert(1)", "twitter": "https://x.com/a", "telegram": "" });
        let p = parse(&v, ipfs);
        assert_eq!(p.image, Some(format!("{FLAP_IPFS}{cid}")));
        assert_eq!((p.website, p.twitter.as_deref(), p.telegram), (None, Some("https://x.com/a"), None));
        for bad in ["", "../../etc", "https://evil.example/a.png", "bafk?x=1"] {
            assert_eq!(ipfs(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn other_hosts_are_never_fetched() {
        for url in
            ["http://vect.fun/a.png", "https://127.0.0.1/a", "https://vect.fun.evil.example/a", "file:///etc/hosts"]
        {
            assert!(download(url).await.unwrap_err().to_string().contains("not allowed"), "{url}");
        }
    }

    #[test]
    fn logos_become_small_pngs() {
        let mut jpeg = vec![];
        image::RgbImage::new(400, 200).write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg).unwrap();
        let png = image::load_from_memory_with_format(&shrink(&jpeg).unwrap(), ImageFormat::Png).unwrap();
        assert_eq!((png.width(), png.height()), (96, 48));
        assert!(shrink(b"<svg onload=alert(1)>").is_err());
    }
}
