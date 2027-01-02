// Memories v2 — mining: extract preferences / habits / key info from ingested
// conversation chunks. LLM path uses the first healthy model endpoint; falls back to
// per-agent keyword-frequency stats when no endpoint is reachable.
use crate::state::AppState;
use serde_json::json;

/// Cosine similarity above which a mined memory is treated as a duplicate.
const DEDUP_SIM: f32 = 0.9;

const STOP: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "have", "from", "been", "was", "are", "not", "you",
    "your", "can", "will", "one", "all", "our", "out", "about", "into", "then", "them", "their",
    "what", "when", "how", "why", "也", "的", "了", "是", "我", "你", "他", "它", "都", "在", "有",
    "和", "就", "不", "人", "都", "一", "上", "也", "等", "这", "那",
];

/// Background loop: mine new conversation chunks every 5 minutes.
pub async fn run_mine(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(300));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match mine_once(&state).await {
            Ok(n) if n > 0 => tracing::info!("memory mine: {n} mined memories"),
            Ok(_) => {}
            Err(e) => tracing::warn!("memory mine failed: {e:#}"),
        }
    }
}

/// Mine un-mined conversation chunks since the last watermark. Returns inserted count.
pub async fn mine_once(state: &AppState) -> anyhow::Result<usize> {
    let wm: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value->>'last_created_at' FROM pans_mine_state WHERE key = 'conversation'",
    )
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    let wm = wm.unwrap_or_else(|| "1970-01-01".to_string());
    let rows: Vec<(uuid::Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT id, content, source_agent_id FROM pans_memories \
         WHERE source_task_id IS NOT NULL AND mined = false AND created_at > $1::timestamptz \
         ORDER BY created_at LIMIT 200",
    )
    .bind(&wm)
    .fetch_all(&state.pool)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let max_created: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(created_at)::text FROM pans_memories WHERE source_task_id IS NOT NULL",
    )
    .fetch_one(&state.pool)
    .await?;
    let max_created = max_created.unwrap_or_else(|| wm.clone());
    // Group chunk texts per agent.
    let mut by_agent: Vec<(String, Vec<String>, Vec<uuid::Uuid>)> = Vec::new();
    for (id, content, agent) in rows {
        let agent = agent.unwrap_or_else(|| "unknown".to_string());
        match by_agent.iter_mut().find(|(a, _, _)| *a == agent) {
            Some((_, texts, ids)) => {
                texts.push(content);
                ids.push(id);
            }
            None => by_agent.push((agent, vec![content], vec![id])),
        }
    }
    let mut inserted = 0;
    for (agent, texts, ids) in by_agent {
        let mut corpus = texts.join("\n\n");
        if corpus.chars().count() > 12000 {
            corpus = corpus.chars().take(12000).collect();
        }
        let mut items = llm_mine(state, &corpus).await.unwrap_or_default();
        if items.is_empty() {
            items = heuristic_mine(&corpus);
        }
        let sources: Vec<serde_json::Value> = ids.iter().map(|i| json!(i.to_string())).collect();
        for it in items {
            let mtype = it.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let content = it.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if !matches!(
                mtype,
                "preference" | "habit" | "key_info" | "decision" | "constraint" | "fact"
            ) || content.trim().is_empty()
            {
                continue;
            }
            // --- dedup: exact match, then embedding cosine similarity > 0.9 ---
            let dup: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_memories WHERE mined = true AND content = $1")
                .bind(content)
                .fetch_one(&state.pool)
                .await?;
            if dup > 0 {
                continue;
            }
            if let Some(vec) = crate::api::embed_text(content).await {
                let vec_val = pgvector::Vector::from(vec);
                let near: Option<(uuid::Uuid, f32)> = sqlx::query_as(
                    "SELECT id, 1 - (embedding <=> $1::vector) AS sim FROM pans_memories \
                     WHERE embedding IS NOT NULL AND mined = true ORDER BY embedding <=> $1::vector LIMIT 1",
                )
                .bind(&vec_val)
                .fetch_optional(&state.pool)
                .await?;
                if let Some((_near_id, sim)) = near {
                    if sim >= DEDUP_SIM {
                        tracing::debug!("mine: skip dup ({sim:.2}) {content}");
                        continue;
                    }
                }
            }
            let entities: Vec<String> = it
                .get("entities")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| s.len() >= 2 && s.chars().count() <= 32)
                        .collect()
                })
                .unwrap_or_default();
            let confidence = it.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.6);
            let metadata = json!({
                "mined": true, "agent": agent, "sources": sources,
                "mined_at": chrono_now(), "confidence": confidence, "entities": entities,
            });
            let (id, _embedded) =
                crate::ingest::insert_memory_src(state, content, mtype, &metadata, None, Some(&agent), None, 0, true).await?;
            // --- entity linking: connect this memory to existing memories sharing an entity ---
            for ent in &entities {
                let related: Vec<(uuid::Uuid,)> = sqlx::query_as(
                    "SELECT id FROM pans_memories \
                     WHERE id <> $1 AND metadata->'entities' ? $2 LIMIT 5",
                )
                .bind(id)
                .bind(ent)
                .fetch_all(&state.pool)
                .await?;
                for (rid,) in related {
                    let _ = sqlx::query(
                        "INSERT INTO pans_memory_links (id, src_id, dst_id, relation, weight) \
                         VALUES (gen_random_uuid(), $1, $2, 'entity', 0.7) \
                         ON CONFLICT (src_id, dst_id, relation) DO NOTHING",
                    )
                    .bind(id)
                    .bind(rid)
                    .execute(&state.pool)
                    .await;
                }
            }
            inserted += 1;
        }
    }
    sqlx::query(
        "INSERT INTO pans_mine_state (key, value, updated_at) VALUES ('conversation', jsonb_build_object('last_created_at', $1::timestamptz), now()) \
         ON CONFLICT (key) DO UPDATE SET value = jsonb_build_object('last_created_at', $1::timestamptz), updated_at = now()",
    )
    .bind(&max_created)
    .execute(&state.pool)
    .await?;
    Ok(inserted)
}

/// LLM extraction via the first healthy endpoint; returns [] on any failure.
async fn llm_mine(state: &AppState, corpus: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let ep: Option<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT base_url, models FROM pans_model_endpoints \
         WHERE status IN ('ok','online') AND jsonb_array_length(models) > 0 ORDER BY base_url LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let Some((base_url, models)) = ep else { return Ok(Vec::new()) };
    let model = models
        .get(0)
        .and_then(|m| {
            m.get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| m.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
        })
        .unwrap_or_else(|| "default".to_string());
    let body = json!({
        "model": model,
        "temperature": 0.2,
        "max_tokens": 800,
        "messages": [
            {"role": "system", "content": "你是记忆挖掘器。从对话摘录中提取值得长期记忆的事实，分类为 preference(偏好)/habit(习惯)/decision(决策)/constraint(约束)/fact(事实)/key_info(关键信息)。只输出 JSON 数组，元素形 {\"type\":...,\"content\":...,\"confidence\":0-1,\"entities\":[\"实体名\"]}，content 用中文一句话，entities 是该事实涉及的主体(人/项目/系统/概念)，最多 3 个。没有就输出 []。"},
            {"role": "user", "content": corpus},
        ],
    });
    let resp = state
        .http
        .post(format!("{}/v1/chat/completions", base_url.trim_end_matches('/')))
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(Vec::new());
    }
    let v: serde_json::Value = resp.json().await?;
    let text = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let slice = match (text.find('['), text.rfind(']')) {
        (Some(s), Some(e)) if e > s => &text[s..=e],
        _ => return Ok(Vec::new()),
    };
    let parsed: serde_json::Value = serde_json::from_str(slice).unwrap_or(json!([]));
    Ok(parsed.as_array().cloned().unwrap_or_default())
}

/// Fallback: keyword-frequency "key_info" memory per agent corpus.
fn heuristic_mine(corpus: &str) -> Vec<serde_json::Value> {
    let mut counts: std::collections::HashMap<String, usize> = Default::default();
    let is_cjk = |c: char| matches!(c, '\u{4e00}'..='\u{9fff}');
    let chars: Vec<char> = corpus.chars().collect();
    // ASCII words
    let mut word = String::new();
    for &c in chars.iter() {
        if c.is_ascii_alphabetic() {
            word.push(c.to_ascii_lowercase());
        } else {
            if word.len() > 2 && !STOP.contains(&word.as_str()) {
                *counts.entry(word.clone()).or_default() += 1;
            }
            word.clear();
        }
    }
    // CJK bigrams (both chars CJK, no whitespace/punctuation)
    for w in chars.windows(2) {
        if is_cjk(w[0]) && is_cjk(w[1]) && !STOP.contains(&w[0].to_string().as_str()) {
            let s: String = w.iter().collect();
            *counts.entry(s).or_default() += 1;
        }
    }
    let mut top: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, v)| *v >= 3)
        .collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    top.truncate(8);
    if top.is_empty() {
        return Vec::new();
    }
    let line = top
        .iter()
        .map(|(k, v)| format!("{k}({v})"))
        .collect::<Vec<_>>()
        .join(", ");
    vec![json!({"type": "key_info", "content": format!("高频关键词: {line}"), "confidence": 0.5})]
}

fn chrono_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}