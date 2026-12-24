# Memories v2 — 自动摄取 · 挖掘 · 恢复 · 对话极限

用户指令（2026-12-23）：记忆功能不应是"注入/Agent 手动写"，而应该是：
1. 把联入本地的所有 Agent 的对话内容自动倒进向量库；
2. Agent OS 从记忆库提取关键词，发现偏好、关键信息、习惯；
3. Agent 上下文崩溃/超预算时能从向量库提取修复；
4. 反推每个 Agent 的对话极限。

现状：`pans_memories`（pgvector + FTS）只有 pull 式的 `memory_write`/`memory_search`（MCP + REST），对话内容不自动入库。所有 Agent（echo/hermes/pi/session）的对话都记录在 `pans_tasks`（prompt/result/error/session_id/agent_id）。

## 一、迁移 `migrations/0010_memories_v2.sql`（幂等，仿 0001 风格）

```sql
ALTER TABLE pans_memories
  ADD COLUMN IF NOT EXISTS source_task_id uuid REFERENCES pans_tasks(id) ON DELETE CASCADE,
  ADD COLUMN IF NOT EXISTS source_agent_id text,
  ADD COLUMN IF NOT EXISTS source_session_id text,
  ADD COLUMN IF NOT EXISTS chunk_idx int NOT NULL DEFAULT 0,
  ADD COLUMN IF NOT EXISTS mined boolean NOT NULL DEFAULT false;
CREATE UNIQUE INDEX IF NOT EXISTS pans_memories_src_uidx ON pans_memories(source_task_id, chunk_idx) WHERE source_task_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS pans_memories_session_idx ON pans_memories(source_session_id, created_at DESC) WHERE source_session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS pans_memories_type_idx ON pans_memories(memory_type);
CREATE TABLE IF NOT EXISTS pans_mine_state (key text PRIMARY KEY, value jsonb NOT NULL DEFAULT '{}'::jsonb, updated_at timestptz);  -- 注意拼写 timestamptz
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS recover_retry_count int NOT NULL DEFAULT 0;
```

（上面注释仅作提示，实际写 `timestamptz`。）

## 二、摄取 `ingest.rs`（新模块）

- `run_ingest(state)`：每 10s 一个后台循环（与现有后台循环同风格，main.rs spawn），启动时也跑一次（backfill 历史任务）。
- 查询：`status='completed'` 且 `NOT EXISTS (SELECT 1 FROM pans_memories m WHERE m.source_task_id = t.id)`，每批 ≤ 20 条（避免 embedding 风暴）。
- 每个任务一条 chunk：content = `Q: {prompt}\n\nA: {result 或 error}`，截断 6000 字符；`memory_type='conversation'`；写入时填 source_task_id/source_agent_id/source_session_id/chunk_idx=0；走现有 `insert_memory` 的 embedding 路径（配置了 embedding 服务就自动向量化，没配置就留 NULL，FTS 兜底）。
- `insert_memory` 需要扩展签名或新增变体以写入 source 列（保持旧调用兼容）。

## 三、挖掘 `mine.rs`（新模块）

- 后台每 5min 一次 + `POST /pans/api/memories/mine` 手动触发。
- 水位：`pans_mine_state` key=`conversation` 存 `{"last_id": <最大已挖掘 chunk 的 created_at 或 id>}`；只挖新增的 `conversation` chunk（`source_task_id IS NOT NULL`），按 `source_agent_id` 分组。
- **LLM 路径**：从 `pans_model_endpoints` 取第一个 `status='ok'` 且 models 非空的端点，`POST {base_url}/v1/chat/completions`（OpenAI 兼容），system prompt（中文）：从对话摘录提取用户偏好(preference)、习惯(habit)、关键信息(key_info)，输出 JSON 数组 `[{type, content, confidence}]`，content 中文一句话；temperature 0.2，max_tokens 800。宽松解析 JSON（截取首个 `[...]`）。
- **回退路径**（无端点或调用失败）：启发式关键词——对 chunk 文本分词（去中英文停用词），按 agent 统计词频，top 10 存成一条 `key_info`：`高频关键词: a(12), b(9), ...`。
- 挖掘结果写入 `pans_memories`：memory_type 取输出 type（白名单 preference/habit/key_info），`mined=true`，metadata=`{"sources":[task_id...], "mined_at": now}`；去重：与已有 mined 记忆内容完全相同则跳过。
- 只从 conversation chunk 挖，不挖 mined 记忆。

## 四、恢复（上下文崩溃修复）

- 适配器失败路径（agent.rs 各 adapter 统一出口，或 complete/fail 处理处）：错误文本匹配（不区分大小写）`context (length|window|size)|too many tokens|prompt is too long|maximum context|token limit|exceeds[^.]*context|上下文` 时：
  - 若 `session_id` 非空且 `recover_retry_count = 0`：构建恢复摘要 = 该 session 最近 ≤12 条 conversation chunk（按时间正序，总量截断 8000 字符）+ 对该任务 prompt 的 top-3 语义记忆（`search_memories_value`）；
  - 以同 session_id、prompt 前缀 `[上下文超限自动恢复：以下为记忆库回捞的历史摘要]\n<digest>\n\n[继续原任务]\n` 重新入队一个新任务，`parent_task_id` = 失败任务，记事件 `memory.recovery_retry`，失败任务 `recover_retry_count=1`；
  - 尊重 MAX_ACTIVE_TASKS（走正常入队路径）。
- 新 MCP 工具 `memory_recall {query?, session_id?, agent_id?, limit?}`（Policy::Allow）：返回 `{digest, memories:[...]}`，digest 构建逻辑同上（session 最近 chunk 拼接 + 语义 top-k）。工具总数 10→11。
- 新 REST `GET /pans/api/memories/recall?session_id=&q=&limit=` 共用同一逻辑。

## 五、对话极限反推

- 扩展 `GET /pans/api/agent-context`：每个 agent 增加 `limits` 字段：
  - 按 session 聚合 pans_tasks：turns、chars(prompt+result)、tokens≈chars/4；
  - `avg_tokens_per_turn`、`peak_session_tokens`（观测峰值）；
  - `context_limit`（分配端点 context_length，否则 131072）；
  - `turns_to_limit = floor(context_limit * 0.8 / max(avg_tokens_per_turn,1))`；
  - `overflow_observed`：该 agent 有任务 error 匹配上下文正则 或 recover_retry_count>0；
  - `effective_limit`：overflow_observed 时 `min(context_limit, peak_session_tokens*1.25)`，否则 context_limit。
- `GET /pans/api/stats` 增加：`conversation_chunks`（source_task_id IS NOT NULL 计数）、`mined_memories`、`ingest_last_at`。

## 六、前端（记忆 tab，图表化规则不变）

- **摄取卡片**：每 agent 的 conversation chunk 数横条 + 总 chunk 数 + 最近摄取时间。
- **挖掘卡片**：preference/habit/key_info 计数 pills/bars + 最新挖掘记忆列表（virtual list，带来源 agent）+ 「立即挖掘」按钮（POST /memories/mine）。
- **对话极限卡片**：每 agent 横条：已用 tokens vs effective_limit，峰值刻度标记，`turns_to_limit` 标注；overflow_observed 的 agent 标红。
- 现有检索/写入/后端网格保留。`{#each}` 用唯一 key（agent id）。Svelte 5 runes 风格与现有一致。

## 七、验证（交回前必须在 Mac 跑通）

1. `cargo build` 通过；`cd frontend && npm run build` 通过。
2. **不要 kill/重启任何正在运行的 pans-agent-osd 进程**。运行时验证用临时实例：`PANS_AGENT_OS_BIND=127.0.0.1:8791` + 相同 DATABASE_URL/tokens 启动，验证完只 kill 这个临时实例。
3. 临时实例上：
   - 创建 2 个 echo 任务（同 session_id）→ 等 ≤12s → `pans_memories` 出现 conversation 行（source_task_id 非空）→ `/pans/api/memories/search?q=...` 能搜到。
   - `POST /pans/api/memories/mine` → 出现 mined 行（LLM 或回退路径其一）。
   - `GET /pans/api/memories/recall?session_id=<s>` 返回 digest。
   - `GET /pans/api/agent-context` 含 limits 字段。
   - 浏览器（127.0.0.1:8791）记忆 tab 渲染新卡片，window error 监听无错误。
4. 不 git commit / 不 push / 不动 Spark。改动留在工作树供 review。

## 约束

- 不碰 :8082；前端数据页全图表化（禁表格）；不改对话页。
- 迁移幂等；Rust 风格与现有一致（axum handler、sqlx、tokio::sync::Mutex 注意 future Send）。
- 完成后输出：改动文件清单 + 验证输出摘要。