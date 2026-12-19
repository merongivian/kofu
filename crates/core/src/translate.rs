//! Machine translation of subtitle lines, for second subtitles when no real
//! ones exist in the wanted language.
//!
//! Google Translate's free web endpoint (the one its web page and Chrome's
//! page translation use) needs no key; it's unofficial, so it may rate-limit
//! or change. DeepL's official API (the user's own key) is used when Google
//! fails. Lines go in batches, one per row, and come back in order; results
//! are cached on disk so an episode is only ever translated once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::sync::Mutex;

/// Characters per Google request (it accepts more; smaller fails less).
const GOOGLE_BATCH_CHARS: usize = 4000;
/// Google's free no-key endpoints, tried in order. They limit requests
/// separately, so when one says "too many requests" the next usually
/// answers. Google's web page endpoint comes first, then Chrome's page
/// translation endpoint on Google's translate hosts. The `/translate_a/t`
/// address and `client=dict-chrome-ex` are the ones that answered when
/// `/single?client=gtx` was rate-limited (checked 2026-12-19).
const GOOGLE_ENDPOINTS: [&str; 8] = [
    "https://translate.googleapis.com/translate_a/single?client=gtx&dt=t",
    "https://clients5.google.com/translate_a/t?client=dict-chrome-ex",
    "https://translate.googleapis.com/translate_a/t?client=gtx",
    "https://translate.google.com/translate_a/t?client=gtx",
    "https://clients1.google.com/translate_a/t?client=dict-chrome-ex",
    "https://clients2.google.com/translate_a/t?client=dict-chrome-ex",
    "https://clients3.google.com/translate_a/t?client=dict-chrome-ex",
    "https://clients4.google.com/translate_a/t?client=dict-chrome-ex",
];
/// Texts per DeepL request (its limit is 50).
const DEEPL_BATCH: usize = 50;

pub struct Translator {
    dir: PathBuf,
    /// Target language → (Japanese line → translation), loaded on first use.
    caches: Mutex<HashMap<String, HashMap<String, String>>>,
    client: reqwest::Client,
}

impl Translator {
    pub fn new(cache_dir: PathBuf) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Kotoba subtitle translation)")
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self { dir: cache_dir, caches: Mutex::new(HashMap::new()), client }
    }

    /// Translate Japanese `lines` into `google_target` (e.g. "en"), using
    /// DeepL if Google fails: `deepl_key` is the user's key, `deepl_target`
    /// DeepL's name for the language (None when DeepL doesn't offer it).
    /// Returns one translation per line, and which service translated
    /// (None when everything came from the cache).
    pub async fn translate(
        &self,
        lines: &[String],
        google_target: &str,
        deepl_key: Option<&str>,
        deepl_target: Option<&str>,
    ) -> Result<(Vec<String>, Option<&'static str>)> {
        let mut caches = self.caches.lock().await;
        let cache = match caches.entry(google_target.to_string()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                std::fs::read(self.cache_file(google_target))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default(),
            ),
        };

        let mut missing: Vec<String> = Vec::new();
        for line in lines {
            if !cache.contains_key(line) && !missing.contains(line) && !line.trim().is_empty() {
                missing.push(line.clone());
            }
        }
        let mut service = None;
        if !missing.is_empty() {
            let (translated, by) = self.translate_fresh(&missing, google_target, deepl_key, deepl_target).await?;
            service = Some(by);
            for (line, text) in missing.into_iter().zip(translated) {
                cache.insert(line, text);
            }
            let _ = std::fs::create_dir_all(&self.dir);
            if let Ok(bytes) = serde_json::to_vec(&*cache) {
                let _ = std::fs::write(self.cache_file(google_target), bytes);
            }
        }
        Ok((lines.iter().map(|line| cache.get(line).cloned().unwrap_or_default()).collect(), service))
    }

    fn cache_file(&self, target: &str) -> PathBuf {
        let safe: String = target.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        self.dir.join(format!("translations-{safe}.json"))
    }

    async fn google(&self, lines: &[String], target: &str) -> Result<Vec<String>> {
        let mut out = Vec::with_capacity(lines.len());
        let mut start = 0;
        while start < lines.len() {
            let mut end = start;
            let mut size = 0;
            while end < lines.len() && (end == start || size + lines[end].len() < GOOGLE_BATCH_CHARS) {
                size += lines[end].len() + 1;
                end += 1;
            }
            out.extend(self.google_batch(&lines[start..end], target).await?);
            start = end;
        }
        Ok(out)
    }

    /// One request, trying each endpoint in turn; if the rows don't come back
    /// one per line, split and retry.
    fn google_batch<'a>(
        &'a self,
        lines: &'a [String],
        target: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<Vec<String>>> {
        Box::pin(async move {
            let mut failures: Vec<String> = Vec::new();
            for endpoint in GOOGLE_ENDPOINTS {
                let response = match self
                    .client
                    .post(endpoint)
                    .query(&[("sl", "ja"), ("tl", target)])
                    .form(&[("q", lines.join("\n"))])
                    .send()
                    .await
                {
                    Ok(response) => response,
                    Err(err) => {
                        failures.push(format!("could not contact Google Translate ({err})"));
                        continue;
                    }
                };
                if response.status().as_u16() != 200 {
                    failures.push(match response.status().as_u16() {
                        429 => "Google Translate is rate-limiting requests".to_string(),
                        code => format!("Google Translate answered {code}"),
                    });
                    continue;
                }
                let body: Value = match response.json().await {
                    Ok(body) => body,
                    Err(err) => {
                        failures.push(format!("reading Google Translate's answer failed ({err})"));
                        continue;
                    }
                };
                let text = match google_text(&body) {
                    Ok(text) => text,
                    Err(err) => {
                        failures.push(format!("{err:#}"));
                        continue;
                    }
                };
                let rows: Vec<String> = text.split('\n').map(|row| row.trim().to_string()).collect();
                if rows.len() == lines.len() {
                    return Ok(rows);
                }
                if lines.len() == 1 {
                    return Ok(vec![rows.join(" ")]);
                }
                let (left, right) = lines.split_at(lines.len() / 2);
                let mut out = self.google_batch(left, target).await?;
                out.extend(self.google_batch(right, target).await?);
                return Ok(out);
            }
            if failures.windows(2).all(|pair| pair[0] == pair[1]) {
                failures.truncate(1);
            }
            bail!("{}", failures.join("; "))
        })
    }

    /// Check a DeepL key: its usage this month ("…rejected the API key…"
    /// when it's wrong).
    /// Translate `lines` now, nothing saved: Google first, DeepL (the user's
    /// key) when Google fails or limits requests. Returns one translation
    /// per line and which service did it.
    pub async fn translate_fresh(
        &self,
        lines: &[String],
        google_target: &str,
        deepl_key: Option<&str>,
        deepl_target: Option<&str>,
    ) -> Result<(Vec<String>, &'static str)> {
        match self.google(lines, google_target).await {
            Ok(done) => Ok((done, "Google Translate")),
            Err(google) => match (deepl_key, deepl_target) {
                (Some(key), Some(target)) => match self.deepl(lines, key, target).await {
                    Ok(done) => Ok((done, "DeepL")),
                    Err(deepl) => bail!("Google Translate ({google:#}) and DeepL ({deepl:#}) both failed"),
                },
                (Some(_), None) => {
                    bail!("Google Translate isn't working ({google:#}), and DeepL doesn't offer this language")
                }
                (None, _) => {
                    bail!("Google Translate isn't working ({google:#}). Add a DeepL key in Settings to use DeepL instead")
                }
            },
        }
    }

    pub async fn check_deepl_key(&self, key: &str) -> Result<String> {
        let host = if key.trim().ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" };
        let response = self
            .client
            .get(format!("https://{host}/v2/usage"))
            .header("Authorization", format!("DeepL-Auth-Key {}", key.trim()))
            .send()
            .await
            .context("contacting DeepL")?;
        match response.status().as_u16() {
            200 => {}
            401 | 403 => bail!("DeepL rejected the API key"),
            429 => bail!("DeepL is rate-limiting requests"),
            code => bail!("DeepL answered {code}"),
        }
        let body: Value = response.json().await.context("reading DeepL's answer")?;
        let (used, limit) = (body["character_count"].as_u64(), body["character_limit"].as_u64());
        Ok(match (used, limit) {
            (Some(used), Some(limit)) if limit > 0 => {
                format!("Connected · {} of {} characters left this month", thousands(limit.saturating_sub(used)), thousands(limit))
            }
            _ => "Connected".to_string(),
        })
    }

    async fn deepl(&self, lines: &[String], key: &str, target: &str) -> Result<Vec<String>> {
        // Free-plan keys end in ":fx" and use their own host.
        let host = if key.trim().ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" };
        let mut out = Vec::with_capacity(lines.len());
        for batch in lines.chunks(DEEPL_BATCH) {
            let response = self
                .client
                .post(format!("https://{host}/v2/translate"))
                .header("Authorization", format!("DeepL-Auth-Key {}", key.trim()))
                .json(&json!({ "text": batch, "source_lang": "JA", "target_lang": target }))
                .send()
                .await
                .context("contacting DeepL")?;
            match response.status().as_u16() {
                200 => {}
                403 => bail!("DeepL rejected the API key"),
                456 => bail!("DeepL's monthly quota is used up"),
                429 => bail!("DeepL is rate-limiting requests"),
                code => bail!("DeepL answered {code}"),
            }
            let body: Value = response.json().await.context("reading DeepL's answer")?;
            let texts: Vec<String> = body["translations"]
                .as_array()
                .context("unexpected DeepL answer")?
                .iter()
                .map(|t| t["text"].as_str().unwrap_or_default().to_string())
                .collect();
            if texts.len() != batch.len() {
                bail!("DeepL returned {} lines for {}", texts.len(), batch.len());
            }
            out.extend(texts);
        }
        Ok(out)
    }
}

/// The translated text in Google's answers. Its web page's endpoint sends
/// `[[["text", ...], ...], ...]`; Chrome's endpoint sends `["text"]`.
fn google_text(body: &Value) -> Result<String> {
    if let Some(segments) = body.get(0).and_then(Value::as_array) {
        return Ok(segments.iter().filter_map(|segment| segment[0].as_str()).collect());
    }
    if let Some(parts) = body.as_array() {
        let texts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
        if !texts.is_empty() {
            return Ok(texts.join("\n"));
        }
    }
    bail!("unexpected Google Translate answer")
}

/// 500000 → "500,000".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}
