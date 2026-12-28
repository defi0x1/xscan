use crate::{constants::TOPICS, types::RawLog};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

const BATCH_MAX: usize = 10;
/// In any one second, every batch item counted. X Layer allows 100 per IP.
const CALLS_PER_SEC: u32 = 50;
/// Part of the above that imports may use, so that the live feed never waits for them.
const IMPORT_CALLS_PER_SEC: u32 = 15;
const ATTEMPTS: u32 = 6;
/// Doubles after each attempt.
const BACKOFF: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 500 });

/// When the calls of the last second went out, and how many.
type Recent = Mutex<VecDeque<(Instant, u32)>>;

/// The second field is a limit of its own on top of the shared one, see for_imports.
#[derive(Clone)]
pub struct Rpc(Arc<Inner>, Option<Arc<Recent>>);

struct Inner {
    http: reqwest::Client,
    urls: Vec<String>,
    current: AtomicUsize,
    recent: Recent,
}

#[derive(Debug, Clone, PartialEq)]
enum Reply {
    Value(Value),
    /// The contract failed: a final answer, not worth a retry.
    Reverted(String),
}

impl Rpc {
    pub fn new(urls: Vec<String>) -> Rpc {
        assert!(!urls.is_empty(), "at least one RPC url is required");
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("http client");
        let inner = Inner {
            http,
            urls,
            current: AtomicUsize::new(0),
            recent: Mutex::default(),
        };
        Rpc(Arc::new(inner), None)
    }

    /// The same endpoints and overall limit, but at most IMPORT_CALLS_PER_SEC through this handle and its clones.
    pub fn for_imports(&self) -> Rpc {
        Rpc(self.0.clone(), Some(Arc::default()))
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        match self
            .request(&[(method.to_string(), params)])
            .await?
            .remove(0)
        {
            Reply::Value(v) => Ok(v),
            Reply::Reverted(e) => bail!("{method}: {e}"),
        }
    }

    /// Results in input order. An item is None when that call returned null or reverted. Splits into batches of 10.
    pub async fn batch(&self, calls: Vec<(String, Value)>) -> Result<Vec<Option<Value>>> {
        let mut out = Vec::with_capacity(calls.len());
        for chunk in calls.chunks(BATCH_MAX) {
            out.extend(self.request(chunk).await?.into_iter().map(|r| match r {
                Reply::Value(Value::Null) | Reply::Reverted(_) => None,
                Reply::Value(v) => Some(v),
            }));
        }
        Ok(out)
    }

    pub async fn block_number(&self) -> Result<u64> {
        hex_u64(&self.call("eth_blockNumber", json!([])).await?)
    }

    pub async fn block_timestamp(&self, block: u64) -> Result<i64> {
        let b = self
            .call(
                "eth_getBlockByNumber",
                json!([format!("{block:#x}"), false]),
            )
            .await?;
        Ok(hex_u64(&b["timestamp"]).with_context(|| format!("block {block}"))? as i64)
    }

    /// Inclusive range, at most 100 blocks.
    pub async fn logs(&self, from: u64, to: u64, topics: &[&str]) -> Result<Vec<RawLog>> {
        let filter = json!([{ "fromBlock": format!("{from:#x}"), "toBlock": format!("{to:#x}"), "topics": [topics] }]);
        parse_logs(&self.call("eth_getLogs", filter).await?)
    }

    /// The same for some contracts only, one result per range.
    pub async fn logs_of(&self, addresses: &[String], ranges: &[(u64, u64)]) -> Result<Vec<Vec<RawLog>>> {
        let calls = ranges
            .iter()
            .map(|(from, to)| {
                let filter = json!([{ "address": addresses, "fromBlock": format!("{from:#x}"), "toBlock": format!("{to:#x}"), "topics": [TOPICS] }]);
                ("eth_getLogs".to_string(), filter)
            })
            .collect();
        self.batch(calls).await?.iter().map(|v| parse_logs(v.as_ref().context("eth_getLogs: no answer")?)).collect()
    }

    /// eth_call at latest. None when it reverts or returns empty data.
    pub async fn eth_call(&self, to: &str, data: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let params =
            json!([{ "to": to, "data": alloy_primitives::hex::encode_prefixed(data) }, "latest"]);
        let Some(v) = self
            .batch(vec![("eth_call".into(), params)])
            .await?
            .remove(0)
        else {
            return Ok(None);
        };
        let bytes = hex_bytes(&v)?;
        Ok((!bytes.is_empty()).then_some(bytes))
    }

    /// tx.from for each hash, lowercase, in input order.
    pub async fn senders(&self, txs: &[String]) -> Result<Vec<Option<String>>> {
        let calls = txs
            .iter()
            .map(|t| ("eth_getTransactionByHash".to_string(), json!([t])))
            .collect();
        let found = self.batch(calls).await?;
        Ok(found
            .into_iter()
            .map(|t| Some(t?["from"].as_str()?.to_lowercase()))
            .collect())
    }

    /// At most BATCH_MAX calls. Items that failed for any reason but the contract itself are retried.
    async fn request(&self, calls: &[(String, Value)]) -> Result<Vec<Reply>> {
        let mut out: Vec<Option<Reply>> = vec![None; calls.len()];
        let mut last_error = anyhow!("no reply");
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(BACKOFF * 2u32.pow(attempt - 1)).await;
            }
            let pending: Vec<usize> = (0..calls.len()).filter(|&i| out[i].is_none()).collect();
            let endpoint = self.0.current.load(Ordering::Relaxed);
            self.wait_slot(pending.len() as u32).await;
            match self.post(&self.0.urls[endpoint], calls, &pending).await {
                Ok(body) => {
                    if let Some(e) = collect(&body, &pending, &mut out) {
                        last_error = e;
                    }
                }
                Err(e) => last_error = e,
            }
            if out.iter().all(Option::is_some) {
                return Ok(out.into_iter().flatten().collect());
            }
            tracing::debug!(endpoint, attempt, "rpc: {last_error:#}");
            // Compare first, so that tasks failing together switch once, not back and forth.
            let next = (endpoint + 1) % self.0.urls.len();
            let _ = self.0.current.compare_exchange(
                endpoint,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        Err(last_error.context(format!(
            "rpc {} failed after {ATTEMPTS} attempts",
            calls[0].0
        )))
    }

    async fn wait_slot(&self, calls: u32) {
        if let Some(own) = &self.1 {
            wait_slot(own, calls, IMPORT_CALLS_PER_SEC).await;
        }
        wait_slot(&self.0.recent, calls, CALLS_PER_SEC).await;
    }

    async fn post(&self, url: &str, calls: &[(String, Value)], pending: &[usize]) -> Result<Value> {
        let body: Vec<Value> = pending
            .iter()
            .map(|&i| json!({ "jsonrpc": "2.0", "id": i, "method": calls[i].0, "params": calls[i].1 }))
            .collect();
        // without_url: a private endpoint may have its key in the URL.
        let res = self
            .0
            .http
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|e| e.without_url())?;
        let status = res.status();
        let bytes = res.bytes().await.map_err(|e| e.without_url())?;
        // Errors come with HTTP 400 and a JSON body, so the body is read whatever the status.
        serde_json::from_slice(&bytes).with_context(|| format!("HTTP {status}, body is not JSON"))
    }
}

async fn wait_slot(recent: &Recent, calls: u32, limit: u32) {
    // Held while sleeping: callers go out in the order they came.
    let mut recent = recent.lock().await;
    while recent.iter().map(|(_, n)| n).sum::<u32>() + calls > limit {
        let Some((oldest, _)) = recent.pop_front() else { break };
        tokio::time::sleep_until(oldest + Duration::from_secs(1)).await;
    }
    recent.push_back((Instant::now(), calls));
}

/// A call for `batch`: eth_call as of `block`.
pub fn call_at(to: &str, data: &str, block: u64) -> (String, Value) {
    ("eth_call".to_string(), json!([{ "to": to, "data": data }, format!("{block:#x}")]))
}

/// Stores the final answers in `out`; returns the last error among the others.
fn collect(body: &Value, pending: &[usize], out: &mut [Option<Reply>]) -> Option<anyhow::Error> {
    let Some(items) = body.as_array() else {
        return Some(anyhow!("whole batch refused: {}", body["error"]));
    };
    let mut error = None;
    for item in items {
        let Some(i) = item["id"]
            .as_u64()
            .map(|i| i as usize)
            .filter(|i| pending.contains(i))
        else {
            continue;
        };
        if let Some(e) = item.get("error").filter(|e| !e.is_null()) {
            if contract_failed(e) {
                out[i] = Some(Reply::Reverted(e.to_string()));
            } else {
                error = Some(anyhow!("{e}"));
            }
        } else if let Some(v) = item.get("result") {
            out[i] = Some(Reply::Value(v.clone()));
        }
    }
    error
}

/// Besides reverts, X Layer reports bad opcodes and endless loops as -32003. Those are the
/// contract's doing too: retrying them would let one hostile token block the caller forever.
fn contract_failed(error: &Value) -> bool {
    let message = error["message"].as_str().unwrap_or("");
    error["code"] == 3
        || message.contains("execution reverted")
        || message.starts_with("EVM error")
        || message.starts_with("out of gas")
}

fn hex_u64(v: &Value) -> Result<u64> {
    let s = v
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .with_context(|| format!("expected a hex number, got {v}"))?;
    Ok(u64::from_str_radix(s, 16)?)
}

fn hex_bytes(v: &Value) -> Result<Vec<u8>> {
    Ok(alloy_primitives::hex::decode(
        v.as_str().context("expected hex data")?,
    )?)
}

fn parse_logs(v: &Value) -> Result<Vec<RawLog>> {
    v.as_array().context("eth_getLogs: not an array")?.iter().map(parse_log).collect()
}

pub(crate) fn parse_log(v: &Value) -> Result<RawLog> {
    let text = |v: &Value| {
        v.as_str()
            .map(str::to_lowercase)
            .context("log field missing")
    };
    let topics = v["topics"].as_array().context("log without topics")?;
    ensure!(!topics.is_empty(), "log without topics");
    Ok(RawLog {
        address: text(&v["address"])?,
        topics: topics.iter().map(text).collect::<Result<_>>()?,
        data: hex_bytes(&v["data"])?,
        block: hex_u64(&v["blockNumber"])?,
        log_index: hex_u64(&v["logIndex"])?,
        tx: text(&v["transactionHash"])?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers one request per entry, in order, then stops. Returns the url and the request bodies.
    async fn server(replies: Vec<(u16, Value)>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(vec![]));
        let log = seen.clone();
        tokio::spawn(async move {
            for (status, reply) in replies {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![];
                let body = loop {
                    let mut part = [0; 4096];
                    let n = s.read(&mut part).await.unwrap();
                    buf.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some((_, b)) = text.split_once("\r\n\r\n")
                        && let Ok(v) = serde_json::from_str(b)
                    {
                        break v;
                    }
                };
                log.lock().await.push(body);
                let text = reply.to_string();
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    text.len()
                );
                s.write_all((head + &text).as_bytes()).await.unwrap();
            }
        });
        (url, seen)
    }

    fn calls(n: usize) -> Vec<(String, Value)> {
        (0..n).map(|i| ("m".to_string(), json!([i]))).collect()
    }

    #[tokio::test]
    async fn retries_only_rate_limited_items() {
        let limited = json!({ "code": -32016, "message": "over rate limit" });
        let (url, seen) = server(vec![
            (
                200,
                json!([
                    { "id": 3, "result": null },
                    { "id": 1, "error": limited },
                    { "id": 0, "result": "a" },
                    { "id": 2, "error": { "code": 3, "message": "execution reverted" } },
                ]),
            ),
            (200, json!([{ "id": 1, "result": "b" }])),
        ])
        .await;
        let got = Rpc::new(vec![url]).batch(calls(4)).await.unwrap();
        assert_eq!(got, vec![Some(json!("a")), Some(json!("b")), None, None]);
        let seen = seen.lock().await;
        assert_eq!(seen[1].as_array().unwrap().len(), 1);
        assert_eq!(seen[1][0]["params"], json!([1]));
    }

    #[tokio::test]
    async fn switches_endpoint_when_the_whole_reply_fails() {
        let (bad, _) = server(vec![(
            429,
            json!({ "error": { "code": -32016, "message": "over rate limit" } }),
        )])
        .await;
        let (good, _) = server(vec![(200, json!([{ "id": 0, "result": "0x10" }]))]).await;
        assert_eq!(Rpc::new(vec![bad, good]).block_number().await.unwrap(), 16);
    }

    #[tokio::test]
    async fn gives_up_with_an_error() {
        let rpc = Rpc::new(vec!["http://127.0.0.1:1".into()]);
        let e = rpc.senders(&["0x1".into()]).await.unwrap_err();
        assert!(format!("{e:#}").contains("6 attempts"), "{e:#}");
    }

    #[tokio::test]
    async fn limiter_holds_in_every_second() {
        let rpc = Rpc::new(vec!["http://unused".into()]);
        let mut sent = vec![];
        for n in [10u32, 9, 10, 1, 10, 10, 10, 9, 10, 10, 10] {
            rpc.wait_slot(n).await;
            sent.push((Instant::now(), n));
        }
        for (start, _) in &sent {
            let end = *start + Duration::from_millis(990);
            let calls: u32 = sent.iter().filter(|(at, _)| at >= start && *at < end).map(|(_, n)| n).sum();
            assert!(calls <= CALLS_PER_SEC, "{calls} calls in a second");
        }
        assert!(sent[10].0 - sent[0].0 < Duration::from_millis(2500));
    }

    #[tokio::test(start_paused = true)]
    async fn imports_get_only_their_share() {
        let rpc = Rpc::new(vec!["http://unused".into()]);
        let (imports, start) = (rpc.for_imports(), Instant::now());
        for _ in 0..9 {
            imports.wait_slot(5).await;
        }
        assert_eq!(start.elapsed().as_secs(), 2);
        // The rest of the shared limit is still free.
        rpc.wait_slot(CALLS_PER_SEC - IMPORT_CALLS_PER_SEC).await;
        assert_eq!(start.elapsed().as_secs(), 2);
    }

    #[test]
    fn hostile_contract_failures_are_final() {
        for (code, message) in [
            (3, "execution reverted"),
            (-32003, "EVM error: InvalidFEOpcode"),
            (-32003, "out of gas: gas required exceeds: 50000000"),
        ] {
            assert!(contract_failed(
                &json!({ "code": code, "message": message })
            ));
        }
        for (code, message) in [
            (-32016, "over rate limit"),
            (-32019, "block is out of range"),
        ] {
            assert!(!contract_failed(
                &json!({ "code": code, "message": message })
            ));
        }
    }
}
