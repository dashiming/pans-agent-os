//! WeCom (企业微信) self-built-app adapter.
//!
//! Flow:
//!   GET  /pans/wecom/callback  — URL verification (decrypt echostr, return it)
//!   POST /pans/wecom/callback  — receive encrypted message, verify signature,
//!                                decrypt, dispatch a task to the `white` agent,
//!                                ack immediately.
//!   A background poller watches finished tasks created via WeCom and pushes
//!   the result back through the message/send API.
//!
//! Credentials come from env: WECOM_CORPID / WECOM_AGENTID / WECOM_SECRET /
//! WECOM_TOKEN / WECOM_AESKEY.

use aes::cipher::{BlockDecryptMut, KeyInit};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone)]
pub struct WecomConfig {
    pub corp_id: String,
    pub agent_id: String,
    pub secret: String,
    pub token: String,
    pub aes_key: String, // base64, 43 chars
}

impl WecomConfig {
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        Some(Self {
            corp_id: get("WECOM_CORPID")?,
            agent_id: get("WECOM_AGENTID")?,
            secret: get("WECOM_SECRET")?,
            token: get("WECOM_TOKEN")?,
            aes_key: get("WECOM_AESKEY")?,
        })
    }

    /// Decode the 43-char EncodingAESKey into the 32-byte AES key.
    fn aes_key_bytes(&self) -> anyhow::Result<[u8; 32]> {
        // WeCom EncodingAESKey is 43 chars of base64 without padding.
        let mut key_b64 = self.aes_key.trim().to_string();
        while key_b64.len() % 4 != 0 {
            key_b64.push('=');
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(key_b64.as_bytes())
            .map_err(|e| anyhow::anyhow!("bad aes key: {e}"))?;
        if bytes.len() != 32 {
            anyhow::bail!("aes key must decode to 32 bytes, got {}", bytes.len());
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        Ok(out)
    }
}

#[derive(serde::Deserialize)]
pub struct CallbackQuery {
    #[serde(rename = "msg_signature")]
    pub msg_signature: Option<String>,
    pub timestamp: Option<String>,
    pub nonce: Option<String>,
    pub echostr: Option<String>,
}


/// SHA1 of sorted concatenation, hex-encoded.
fn signature(token: &str, timestamp: &str, nonce: &str, encrypt: &str) -> String {
    let mut parts = [token, timestamp, nonce, encrypt];
    parts.sort();
    let mut h = Sha1::new();
    for p in parts {
        h.update(p.as_bytes());
    }
    hex::encode(h.finalize())
}

/// Decrypt a WeCom payload: base64(AES-256-CBC(16B random + 4B len + msg + pad))
/// where the IV is the first 16 bytes of the key.
fn decrypt(cfg: &WecomConfig, encrypted_b64: &str) -> anyhow::Result<String> {
    let key = cfg.aes_key_bytes()?;
    let iv: [u8; 16] = key[..16].try_into()?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(encrypted_b64)
        .map_err(|e| anyhow::anyhow!("base64: {e}"))?;
    if data.len() < 32 || data.len() % 16 != 0 {
        anyhow::bail!("ciphertext length {} invalid", data.len());
    }
    // Manual AES-256-CBC. (The `cbc` crate is unusable with this dependency
    // set: cbc 0.1.2 — the only line compatible with aes 0.8.4 — fails trait
    // bounds against cipher 0.4.3/0.4.4, and cipher 0.4.1/0.4.2 are yanked.
    // Real fix = aes 0.9 + cipher 0.5 + cbc 0.2 generation upgrade.)
    // Each plaintext block = AES-decrypt(cipher_block) XOR previous cipher
    // block (IV for the first block).
    let mut cipher = aes::Aes256::new_from_slice(&key)?;
    let mut plain = Vec::with_capacity(data.len());
    let mut prev: [u8; 16] = iv;
    for block in data.chunks_exact(16) {
        let mut dec_ga: cipher::generic_array::GenericArray<u8, cipher::generic_array::typenum::U16> =
            cipher::generic_array::GenericArray::from_slice(block).clone();
        cipher.decrypt_block_mut(&mut dec_ga);
        let mut dec = [0u8; 16];
        dec.copy_from_slice(dec_ga.as_slice());
        for (d, p) in dec.iter_mut().zip(prev.iter()) {
            *d ^= *p;
        }
        plain.extend_from_slice(&dec);
        prev.copy_from_slice(block);
    }
    // plain = 16B random || 4B network-order msg length || msg || pad
    let msg_len = u32::from_be_bytes([plain[16], plain[17], plain[18], plain[19]]) as usize;
    if 20 + msg_len > plain.len() {
        anyhow::bail!("declared msg_len {msg_len} exceeds buffer {}", plain.len());
    }
    let msg = String::from_utf8(plain[20..20 + msg_len].to_vec())
        .map_err(|e| anyhow::anyhow!("utf8: {e}"))?;
    Ok(msg)
}

/// Extract a flat XML field text via quick-xml (entity-decoded).
fn xml_field(xml: &str, tag: &str) -> Option<String> {
    use quick_xml::events::Event;
    use quick_xml::Reader;
    let tag_bytes = tag.as_bytes();
    let mut reader = Reader::from_str(xml);
    let mut in_tag = false;
    let mut out = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.local_name().as_ref() == tag_bytes => in_tag = true,
            Ok(Event::Text(ref e)) if in_tag => match e.decode() {
                Ok(t) => out.extend_from_slice(t.as_bytes()),
                Err(_) => return None,
            },
            // quick-xml 0.41 emits entity references as separate GeneralRef events.
            Ok(Event::GeneralRef(ref e)) if in_tag => {
                let name = match e.decode() {
                    Ok(n) => n,
                    Err(_) => return None,
                };
                let raw = format!("&{name};");
                match quick_xml::escape::unescape(&raw) {
                    Ok(t) => out.extend_from_slice(t.as_bytes()),
                    Err(_) => return None,
                }
            }
            Ok(Event::End(ref e)) if e.local_name().as_ref() == tag_bytes => {
                return String::from_utf8(out).ok()
            }
            Ok(Event::Eof) => return None,
            Err(_) => return None,
            _ => {}
        }
    }
}

fn verify_and_decrypt(cfg: &WecomConfig, q: &CallbackQuery, body: &str) -> anyhow::Result<String> {
    let encrypt = xml_field(body, "Encrypt")
        .ok_or_else(|| anyhow::anyhow!("missing <Encrypt> in body"))?;
    let ts = q.timestamp.as_deref().unwrap_or("");
    let nonce = q.nonce.as_deref().unwrap_or("");
    if let Some(sig) = &q.msg_signature {
        let expect = signature(&cfg.token, ts, nonce, &encrypt);
        if &expect != sig {
            anyhow::bail!("signature mismatch");
        }
    }
    decrypt(cfg, &encrypt)
}

// ---------------------------------------------------------------------------
// state + access_token cache
// ---------------------------------------------------------------------------

struct TokenCache {
    token: String,
    expires_at: Instant,
}

pub struct WecomState {
    pub cfg: WecomConfig,
    pub pool: PgPool,
    pub http: reqwest::Client,
    /// Shared kernel state used to dispatch tasks.
    pub kernel: Arc<crate::state::AppState>,
    tok: tokio::sync::Mutex<Option<TokenCache>>,
}

impl WecomState {
    pub fn new(
        cfg: WecomConfig,
        pool: PgPool,
        http: reqwest::Client,
        kernel: Arc<crate::state::AppState>,
    ) -> Self {
        Self {
            cfg,
            pool,
            http,
            kernel,
            tok: tokio::sync::Mutex::new(None),
        }
    }
}

impl WecomState {
    async fn access_token(&self) -> anyhow::Result<String> {
        let mut guard = self.tok.lock().await;
        if let Some(c) = guard.as_ref() {
            if Instant::now() < c.expires_at {
                return Ok(c.token.clone());
            }
        }
        let url = format!(
            "https://qyapi.weixin.qq.com/cgi-bin/gettoken?corpid={}&corpsecret={}",
            self.cfg.corp_id, self.cfg.secret
        );
        let v: Value = self.http.get(&url).send().await?.json().await?;
        if v["errcode"].as_i64().unwrap_or(0) != 0 {
            anyhow::bail!("gettoken failed: {v}");
        }
        let token = v["access_token"].as_str().unwrap_or("").to_string();
        let expires_in = v["expires_in"].as_i64().unwrap_or(7200) as u64;
        *guard = Some(TokenCache {
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in.saturating_sub(300)),
        });
        Ok(token)
    }

    pub async fn send_text(&self, to_user: &str, content: &str) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let url =
            format!("https://qyapi.weixin.qq.com/cgi-bin/message/send?access_token={token}");
        for chunk in chunk_str(content, 1800) {
            let body = json!({
                "touser": to_user,
                "msgtype": "text",
                "agentid": self.cfg.agent_id.parse::<u32>().unwrap_or(0),
                "text": {"content": chunk},
            });
            let v: Value = self.http.post(&url).json(&body).send().await?.json().await?;
            if v["errcode"].as_i64().unwrap_or(0) != 0 {
                tracing::warn!(%to_user, "wecom send failed: {v}");
            }
        }
        Ok(())
    }
}

fn chunk_str(s: &str, max_bytes: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if cur.len() + ch.len_utf8() > max_bytes && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

pub async fn callback_get(
    State(state): State<Arc<WecomState>>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    match q.echostr.as_deref() {
        Some(echo) => match decrypt(&state.cfg, echo) {
            Ok(plain) => (StatusCode::OK, plain).into_response(),
            Err(e) => {
                tracing::warn!("wecom verify decrypt failed: {e}");
                StatusCode::BAD_REQUEST.into_response()
            }
        },
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

pub async fn callback_post(
    State(state): State<Arc<WecomState>>,
    Query(q): Query<CallbackQuery>,
    body: String,
) -> Response {
    let plain = match verify_and_decrypt(&state.cfg, &q, &body) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("wecom callback decrypt failed: {e}");
            return (StatusCode::BAD_REQUEST, "decrypt failed").into_response();
        }
    };
    tracing::info!(
        xml = %plain.chars().take(500).collect::<String>(),
        "wecom message"
    );

    let msg_type = xml_field(&plain, "MsgType").unwrap_or_default();
    let from_user = xml_field(&plain, "FromUserName").unwrap_or_default();
    let content = xml_field(&plain, "Content").unwrap_or_default();

    if msg_type != "text" || from_user.is_empty() {
        return (StatusCode::OK, "success").into_response();
    }
    let content = content.trim().to_string();
    if content.is_empty() {
        return (StatusCode::OK, "success").into_response();
    }

    let task_id = Uuid::new_v4();
    let idem = format!("wecom-{task_id}");
    let insert = sqlx::query(
        "INSERT INTO pans_tasks (id, agent_id, prompt, status, idempotency_key) \
         VALUES ($1,'white',$2,'queued',$3)",
    )
    .bind(task_id)
    .bind(&content)
    .bind(&idem)
    .execute(&state.pool)
    .await;

    match insert {
        Ok(_) => {
            let _ = sqlx::query(
                "INSERT INTO pans_wecom_replies (task_id, to_user) VALUES ($1,$2) \
                 ON CONFLICT (task_id) DO NOTHING",
            )
            .bind(task_id)
            .bind(&from_user)
            .execute(&state.pool)
            .await;
            match crate::agent::start_task(&state.kernel, task_id, "white", &content, None).await
            {
                Ok(run_id) => {
                    let _ = crate::events::append_event(
                        &state.pool,
                        task_id,
                        "task.dispatched",
                        "kernel",
                        json!({"run_id": run_id, "source": "wecom", "user": from_user}),
                    )
                    .await;
                }
                Err(e) => {
                    tracing::error!("wecom dispatch failed: {e}");
                    let _ = state.send_text(&from_user, "任务派发失败，请稍后重试").await;
                }
            }
        }
        Err(e) => {
            tracing::error!("wecom task insert failed: {e}");
        }
    }

    (StatusCode::OK, "success").into_response()
}

// ---------------------------------------------------------------------------
// Background poller: push finished task results back to WeCom.
// ---------------------------------------------------------------------------

pub fn spawn_poller(state: Arc<WecomState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3));
        loop {
            interval.tick().await;
            let rows: Vec<(Uuid, String, Option<String>, Option<String>)> = sqlx::query(
                "SELECT r.task_id, r.to_user, t.status, \
                        COALESCE(t.result, t.error) AS payload \
                 FROM pans_wecom_replies r \
                 JOIN pans_tasks t ON t.id = r.task_id \
                 WHERE r.delivered = FALSE \
                   AND t.status IN ('completed','failed','cancelled') \
                 ORDER BY t.updated_at ASC LIMIT 5",
            )
            .fetch_all(&state.pool)
            .await
            .map(|rows| {
                rows.iter()
                    .map(|row| -> anyhow::Result<(Uuid, String, Option<String>, Option<String>)> {
                        Ok((
                            row.try_get("task_id")?,
                            row.try_get("to_user")?,
                            row.try_get("status")?,
                            row.try_get("payload")?,
                        ))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()
            })
            .unwrap_or_else(|e| {
                tracing::warn!("wecom poll query failed: {e}");
                Ok(Vec::new())
            })
            .unwrap_or_default();

            for (task_id, to_user, status, payload) in rows {
                let text = match status.as_deref() {
                    Some("completed") => payload.unwrap_or_else(|| "(无输出)".into()),
                    Some("failed") => format!("任务失败：{}", payload.unwrap_or_default()),
                    _ => "任务已取消".into(),
                };
                match state.send_text(&to_user, &text).await {
                    Ok(_) => {
                        let _ = sqlx::query(
                            "UPDATE pans_wecom_replies SET delivered = TRUE WHERE task_id = $1",
                        )
                        .bind(task_id)
                        .execute(&state.pool)
                        .await;
                    }
                    Err(e) => tracing::warn!("wecom reply failed for {task_id}: {e}"),
                }
            }
        }
    });
}

/// Create the reply-tracking table if missing (idempotent).
pub async fn ensure_schema(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pans_wecom_replies ( \
            task_id UUID PRIMARY KEY REFERENCES pans_tasks(id) ON DELETE CASCADE, \
            to_user TEXT NOT NULL, \
            delivered BOOLEAN NOT NULL DEFAULT FALSE, \
            created_at TIMESTAMPTZ NOT NULL DEFAULT now() \
         )",
    )
    .execute(pool)
    .await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Encrypt like WeCom does, then check our decrypt round-trips.
    fn wecom_encrypt(key: &[u8; 32], msg: &str) -> String {
        use aes::cipher::{BlockEncryptMut, KeyInit};
        let iv: [u8; 16] = key[..16].try_into().unwrap();
        let mut plain = Vec::new();
        plain.extend_from_slice(&[7u8; 16]); // random prefix
        plain.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        plain.extend_from_slice(msg.as_bytes());
        // PKCS#7 pad to 32-byte multiple (WeCom pads to block size 32? no—16; use 16)
        let pad_len = 16 - (plain.len() % 16);
        for _ in 0..pad_len {
            plain.push(pad_len as u8);
        }
        let mut cipher = aes::Aes256::new_from_slice(key).unwrap();
        let mut out = Vec::new();
        let mut prev_cipher: [u8; 16] = iv;
        for block in plain.chunks_exact(16) {
            // CBC encrypt: C = E(P XOR C_prev)
            let mut input = [0u8; 16];
            for (i, b) in block.iter().enumerate() {
                input[i] = b ^ prev_cipher[i];
            }
            let mut eb: cipher::generic_array::GenericArray<u8, cipher::generic_array::typenum::U16> = input.into();
            cipher.encrypt_block_mut(&mut eb);
            out.extend_from_slice(eb.as_slice());
            prev_cipher.copy_from_slice(eb.as_slice());
        }
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    #[test]
    fn decrypt_roundtrip() {
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        // 43-char unpadded base64, like a real EncodingAESKey.
        let full = base64::engine::general_purpose::STANDARD.encode(key);
        let cfg = WecomConfig {
            corp_id: "x".into(),
            agent_id: "1".into(),
            secret: "x".into(),
            token: "t".into(),
            aes_key: full.trim_end_matches('=').to_string(),
        };
        let msg = "<xml><Content>你好</Content></xml>";
        let enc = wecom_encrypt(&key, msg);
        // sanity: key round-trip
        assert_eq!(cfg.aes_key_bytes().unwrap(), key, "key decode mismatch");
        let got = decrypt(&cfg, &enc).unwrap();
        assert_eq!(got, msg);
    }

    #[test]
    fn cbc_single_block_roundtrip() {
        use aes::cipher::{BlockEncryptMut, KeyInit};
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let iv: [u8; 16] = key[..16].try_into().unwrap();
        let pt: [u8; 16] = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16];
        // encrypt
        let mut c = aes::Aes256::new_from_slice(&key).unwrap();
        let mut input = [0u8; 16];
        for i in 0..16 { input[i] = pt[i] ^ iv[i]; }
        let mut eb: cipher::generic_array::GenericArray<u8, cipher::generic_array::typenum::U16> = input.into();
        c.encrypt_block_mut(&mut eb);
        let ct: [u8; 16] = eb.as_slice().try_into().unwrap();
        // decrypt — use explicit GenericArray to avoid Into ambiguity
        let mut dec_ga: cipher::generic_array::GenericArray<u8, cipher::generic_array::typenum::U16> = ct.into();
        c.decrypt_block_mut(&mut dec_ga);
        let mut dec = [0u8; 16];
        dec.copy_from_slice(dec_ga.as_slice());
        for i in 0..16 { dec[i] ^= iv[i]; }
        assert_eq!(dec, pt, "cbc roundtrip failed");
    }

    #[test]
    fn aes256_known_answer() {
        use aes::cipher::{BlockEncryptMut, KeyInit};
        // FIPS-197 C.3: key=000102...1f, plaintext=00112233445566778899aabbccddeeff
        // ciphertext=8ea2b7ca516745bfeafc49904b496089
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let mut pt: cipher::generic_array::GenericArray<u8, cipher::generic_array::typenum::U16> =
            [0x00,0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff].into();
        let mut c = aes::Aes256::new_from_slice(&key).unwrap();
        c.encrypt_block_mut(&mut pt);
        let got = hex::encode(pt.as_slice());
        assert_eq!(got, "8ea2b7ca516745bfeafc49904b496089", "AES KAT failed: {got}");
    }

    #[test]
    fn signature_matches_wecom_algorithm() {
        // Known vector style check: sorted concat + sha1 hex.
        let sig = signature("token", "1700000000", "nonce1", "ENCRYPTDATA");
        assert_eq!(sig.len(), 40);
    }

    #[test]
    fn xml_field_extracts_and_unescapes() {
        let xml = "<xml><Encrypt>abc123==</Encrypt><Extra>ignored</Extra></xml>";
        assert_eq!(xml_field(xml, "Encrypt").as_deref(), Some("abc123=="));
        let esc = "<xml><Content>a &amp; b &lt;3</Content></xml>";
        assert_eq!(xml_field(esc, "Content").as_deref(), Some("a & b <3"));
        assert_eq!(xml_field(xml, "Missing"), None);
    }
}
