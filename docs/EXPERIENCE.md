# 运维经验（EXPERIENCE）

记录 Pans Agent OS 在部署、调度和宿主 Agent 运行中踩过的坑：现象、定位方式、根因、验证过的修法，以及能复用的规则。新条目按时间倒序追加。

---

## 2027-01 — 上下文压缩死循环把 agent 回合拖成 10–20 分钟

### 现象

- 经 Hermes 适配器分发的任务长时间不返回；网关日志出现
  `response ready: ... time=1621.8s api_calls=39`（另有 `754.1s`、`1329.2s`、`1508.8s`）。
- 聊天端表现为一直转圈、新消息被排队：`Demoting busy_input_mode 'interrupt' to 'queue'`。
- 错误日志反复出现
  `Preflight compression made insufficient progress: ~80,547 -> ~79,016 request tokens; skipping additional passes`。
- 压缩 telemetry 里 `messages_before == messages_after`（64→64、55→55、41→41、32→32），
  `tokens_reclaimed` 只有 101–2,903。

### 定位

1. `~/.hermes/logs/agent.log` 搜 `context compression started/done` 与
   `compression attempt telemetry`（JSON 里有 `effective_threshold`、`protected_tail_tokens`、
   `tokens_before/after/reclaimed`、`aux_call_duration_ms`、`aux_model`）。
2. 按天聚合（Spark，2027-01-02）：33 次压缩，**合计 397 分钟**，中位 678s，最长 1329s，
   32/33 超过 300s；17/33 回收 <4096 tokens；6/33 消息数零减少。
   `protected_tail_tokens` 15,975–86,373（中位 24,726）。
3. 看 `~/.hermes/config.yaml`：
   - `compression.threshold_tokens: 64000`，而模型 `context_length` 262144；
   - `auxiliary.compression` 只配了 `timeout: 900` / `no_progress_timeout: 300`，
     `provider` 缺省 → `auto` → 继承主模型 `qwen4-35b-a3b`（DGX Spark 本机 sglang `127.0.0.1:8082`）。
4. 主模型是 reasoning 模型，实测单流约 23 tok/s；摘要调用未关闭思考，带长 reasoning 生成。

### 根因（两层叠加）

1. **触发阈值低于压缩后的不可再压下限。** 压缩后保留下来的内容最少为：
   系统提示 + 工具定义 ≈ 21K tokens、上一条压缩摘要 ≈ 8–10K、受保护的尾部
   （`protect_last_n: 20`，观测 16K–86K）。合计约 55–65K，正好卡在 64,000 触发线附近——
   日志里压缩后 `rough_tokens` 为 63,436 / 63,767，下一条消息就重新越线。
   于是**每轮都触发压缩、压完马上再压**，压缩本身变成无效操作。
2. **压缩摘要走 `provider: auto` 落到同一个本地 reasoning 模型。**
   摘要请求没有关闭思考，在 23 tok/s 的本地模型上一次要 5–22 分钟，整个回合被同步阻塞。
   注意这不是“主对话和压缩抢同一块 GPU”：压缩进行时主模型并没有在生成，
   慢的原因是 reasoning 模型生成一段很长的摘要本身。

### 修复（Spark，`hermes config set`）

```bash
hermes config set compression.threshold_tokens 131072       # 262144 的一半，高于 ~65K 的压缩下限
hermes config set auxiliary.compression.reasoning_effort none
sudo systemctl restart hermes-agent-svc
```

说明：

- `reasoning_effort` 取 `none` 时，custom provider 会发顶层 `reasoning_effort: "none"`，
  sglang 接受并跳过思考。不要用 `extra_body.reasoning_effort` 手工塞：
  `hermes config set` 会把裸 `none` 解析成 YAML null，字符串要用 `auxiliary.compression.reasoning_effort`
  这个默认类型为字符串的键。
- 改完 `config.yaml` 要重启网关服务，已经在跑的 session 才会用上新阈值。

### 验证

- 用 `hermes --run-module` 探针调用 `_build_call_kwargs(provider="custom", model="qwen4-35b-a3b",
  base_url="http://127.0.0.1:8082/v1", task="compression",
  extra_body=_get_task_extra_body("compression"))`，返回里有顶层 `reasoning_effort: "none"`。
- 走真实 `call_llm(task="compression", ...)` 做一次摘要调用：**3.26 秒**，
  `usage.completion_tokens_details.reasoning_tokens == 0`（修复前同路径 5–22 分钟）。
- sglang 直测对比：默认请求 `reasoning_tokens: 151`，带 `reasoning_effort: "none"` 为 0。

### 可复用的规则

- 压缩阈值（`compression.threshold_tokens`）必须明显高于“系统提示 + 摘要 + 受保护尾部”的下限；
  换大窗口模型时，别把旧模型时代留下的绝对阈值原样带过来。
- 本地 reasoning 模型做辅助任务（压缩摘要、标题、分类）时，必须显式关闭思考
  （`auxiliary.<task>.reasoning_effort: none`）；否则省下的 API 费用会变成分钟级阻塞。
- Hermes 适配器侧出现长回合，先在 Hermes 日志里按 `time=` 和 `compression attempt telemetry` 聚合，
  不要先怀疑内核或模型服务。
