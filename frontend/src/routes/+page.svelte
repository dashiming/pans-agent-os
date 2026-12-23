<script>
  import { onMount, onDestroy, tick } from 'svelte';

  let token = $state('pans-dev-api-token');
  let health = $state({ status: '…', db: false, hermes_configured: false });
  let agents = $state([]);
  let tab = $state('chat');

  // chat
  let sessionId = $state('');
  let chatTasks = $state([]);
  let chatInput = $state('');
  let chatAgent = $state('echo');
  let sending = $state(false);
  let messagesEl = $state(null);
  let chatInputEl = $state(null);
  let lastChatSig = '';

  // console
  let allTasks = $state([]);
  let selected = $state(null);
  let taskDetail = $state(null);
  let taskEvents = $state([]);
  let pendingApprovals = $state([]);
  let memQuery = $state('');
  let memResults = $state([]);
  let prompt = $state('hello from the console');
  let consoleAgent = $state('echo');
  let stats = $state(null);
  let artifacts = $state([]);
  let chatActivity = $state('');
  let newAgentId = $state('');
  let newAgentName = $state('');
  let newAgentKind = $state('echo');

  let timer = null;

  const uuid = () => (crypto.randomUUID ? crypto.randomUUID() : 'sess-' + Date.now() + '-' + Math.random().toString(16).slice(2));

  async function api(path, opts = {}) {
    const headers = { 'Content-Type': 'application/json', 'Authorization': 'Bearer ' + token.trim(), ...(opts.headers || {}) };
    const r = await fetch('/pans/api' + path, { ...opts, headers });
    const text = await r.text();
    let data;
    try { data = JSON.parse(text); } catch { data = text; }
    if (!r.ok) throw new Error(typeof data === 'string' ? data : (data.error || JSON.stringify(data)));
    return data;
  }

  async function loadHealth() {
    try {
      const r = await fetch('/pans/healthz');
      health = await r.json();
    } catch {
      health = { status: 'offline', db: false, hermes_configured: false };
    }
  }

  async function loadAgents() {
    try {
      agents = await api('/agents');
      const enabled = agents.filter((a) => a.enabled);
      if (!enabled.some((a) => a.id === chatAgent)) {
        chatAgent = localStorage.getItem('pans_agent_os_agent') || (enabled.some((a) => a.id === 'hermes') ? 'hermes' : (enabled[0]?.id || 'echo'));
      }
      if (!enabled.some((a) => a.id === consoleAgent)) consoleAgent = enabled[0]?.id || 'echo';
    } catch { /* token not set yet */ }
  }

  function fmtTime(iso) {
    try { return new Date(iso).toLocaleTimeString(); } catch { return ''; }
  }
  function nearBottom() {
    if (!messagesEl) return true;
    return messagesEl.scrollHeight - messagesEl.scrollTop - messagesEl.clientHeight < 200;
  }
  async function scrollToBottom() {
    await tick();
    if (messagesEl) messagesEl.scrollTop = messagesEl.scrollHeight;
  }

  async function loadChat(forceScroll = false) {
    if (!sessionId) return;
    try {
      const tasks = await api('/tasks?limit=100&session_id=' + encodeURIComponent(sessionId));
      tasks.sort((a, b) => new Date(a.created_at) - new Date(b.created_at));
      const sig = JSON.stringify(tasks.map((t) => [t.id, t.status, t.result, t.error]));
      if (sig !== lastChatSig) {
        const wasNear = nearBottom();
        lastChatSig = sig;
        chatTasks = tasks;
        if (forceScroll || wasNear) await scrollToBottom();
      }
      await loadChatActivity(tasks);
    } catch (e) {
      if (!chatTasks.length) chatTasks = [];
    }
  }

  async function loadChatActivity(tasks) {
    const active = tasks.filter((t) => ['queued', 'running', 'cancelling'].includes(t.status));
    if (!active.length) {
      chatActivity = '';
      return;
    }
    const t = active[active.length - 1];
    try {
      const evs = await api('/tasks/' + t.id + '/events');
      const parts = evs.slice(-4).map((e) => {
        const p = e.payload || {};
        if (e.kind === 'tool.start') return `tool.start ${p.tool || ''}`;
        if (e.kind === 'tool.call') return `tool.call ${p.tool || ''}`;
        if (p.status) return `${e.kind} ${p.status}`;
        return e.kind;
      });
      chatActivity = parts.join(' · ');
    } catch {
      chatActivity = '';
    }
  }

  async function loadStats() {
    try {
      stats = await api('/stats');
    } catch { /* ignore */ }
  }
  async function loadArtifacts() {
    try {
      artifacts = await api('/artifacts');
    } catch { artifacts = []; }
  }
  async function registerAgent() {
    try {
      await api('/agents', { method: 'POST', body: JSON.stringify({ id: newAgentId.trim(), name: newAgentName.trim(), kind: newAgentKind }) });
      newAgentId = ''; newAgentName = '';
      await loadAgents();
    } catch (e) { alert(e.message); }
  }
  async function toggleAgent(id, enabled) {
    try {
      await api('/agents/' + id, { method: 'PATCH', body: JSON.stringify({ enabled }) });
      await loadAgents();
    } catch (e) { alert(e.message); }
  }

  async function sendChat() {
    const text = chatInput.trim();
    if (!text || sending) return;
    sending = true;
    chatInput = '';
    if (chatInputEl) chatInputEl.style.height = 'auto';
    try {
      await api('/tasks', { method: 'POST', body: JSON.stringify({ input: text, agent: chatAgent, session_id: sessionId }) });
      await loadChat(true);
    } catch (e) {
      chatTasks = [...chatTasks, { id: 'err-' + Date.now(), prompt: text, status: 'failed', error: e.message, agent_id: chatAgent, created_at: new Date().toISOString(), client_error: true }];
      lastChatSig = '';
    } finally {
      sending = false;
      if (tab === 'chat' && chatInputEl) chatInputEl.focus();
    }
  }

  function newSession() {
    sessionId = uuid();
    localStorage.setItem('pans_agent_os_session', sessionId);
    lastChatSig = '';
    chatTasks = [];
  }

  function onChatKeydown(e) {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      sendChat();
    }
  }
  function grow(e) {
    const el = e.target;
    el.style.height = 'auto';
    el.style.height = Math.min(el.scrollHeight, 180) + 'px';
  }

  async function loadApprovals() {
    try {
      pendingApprovals = await api('/approvals?status=pending');
    } catch { /* ignore */ }
  }
  async function decide(id, choice) {
    try {
      await api('/approvals/' + id + '/decide', { method: 'POST', body: JSON.stringify({ choice }) });
      await loadApprovals();
    } catch (e) { alert(e.message); }
  }

  async function loadTasks() {
    try { allTasks = await api('/tasks?limit=30'); } catch (e) { allTasks = []; }
  }
  async function createTask() {
    try {
      const t = await api('/tasks', { method: 'POST', body: JSON.stringify({ input: prompt, agent: consoleAgent }) });
      await loadTasks();
      await openTask(t.id);
    } catch (e) { alert(e.message); }
  }
  async function openTask(id) {
    selected = id;
    try {
      taskDetail = await api('/tasks/' + id);
      taskEvents = await api('/tasks/' + id + '/events');
    } catch (e) { taskDetail = { error: e.message }; taskEvents = []; }
  }
  async function cancelTask() {
    if (!selected) return;
    await api('/tasks/' + selected + '/cancel', { method: 'POST', body: '{}' });
    await openTask(selected);
  }
  async function searchMemories() {
    const q = memQuery.trim();
    if (!q) return;
    try {
      memResults = await api('/memories/search?q=' + encodeURIComponent(q));
    } catch (e) { memResults = []; }
  }

  async function refreshAll() {
    await Promise.all([loadHealth(), loadAgents(), loadChat(), loadApprovals(), loadStats(), loadArtifacts()]);
    if (tab === 'console') { await loadTasks(); if (selected) await openTask(selected); }
  }

  function switchTab(next) {
    tab = next;
    if (next === 'console') { loadTasks(); if (selected) openTask(selected); }
    if (next === 'chat') loadChat();
  }

  onMount(() => {
    const saved = localStorage.getItem('pans_agent_os_session');
    sessionId = saved || uuid();
    if (!saved) localStorage.setItem('pans_agent_os_session', sessionId);
    const savedAgent = localStorage.getItem('pans_agent_os_agent');
    if (savedAgent) chatAgent = savedAgent;
    refreshAll();
    timer = setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      loadHealth();
      loadApprovals();
      loadChat();
      loadStats();
      if (tab === 'console') {
        loadTasks();
        loadArtifacts();
        if (selected) openTask(selected);
      }
    }, 1500);
  });

  onDestroy(() => { if (timer) clearInterval(timer); });
</script>

<header>
  <h1>Pans Agent OS</h1>
  <div class="tabs">
    <button class:active={tab === 'chat'} onclick={() => switchTab('chat')}>对话框</button>
    <button class:active={tab === 'console'} onclick={() => switchTab('console')}>
      控制台{#if pendingApprovals.length}<span class="badge">{pendingApprovals.length}</span>{/if}
    </button>
  </div>
  <span class="pill" class:ok={health.status === 'ok'} class:bad={health.status !== 'ok'}>
    {health.status} · db={health.db} · hermes={health.hermes_configured}
  </span>
  <div class="spacer">
    <input id="token" bind:value={token} placeholder="API token" onchange={refreshAll} />
    <button class="ghost" onclick={refreshAll}>刷新</button>
  </div>
</header>

{#if tab === 'chat'}
  <div class="chat-view">
    <div class="messages" bind:this={messagesEl}>
      <div class="chat-inner">
        {#if chatTasks.length === 0}
          <div class="empty">开始对话吧。当前 Agent 会通过内核执行任务。</div>
        {/if}
        {#each chatTasks as t (t.id)}
          <div class="msg user"><div class="bubble">{t.prompt}</div></div>
          {#if t.status === 'completed'}
            <div class="msg assistant">
              <div>
                <div class="bubble">{t.result || '(空回复)'}</div>
                <div class="meta">{t.agent_id} · {fmtTime(t.created_at)}</div>
              </div>
            </div>
          {:else if t.status === 'failed' || t.status === 'cancelled' || t.status === 'interrupted'}
            <div class="msg assistant">
              <div>
                <div class="bubble error">{t.error || t.status}</div>
                <div class="meta">{t.agent_id} · {t.status}</div>
              </div>
            </div>
          {:else}
            <div class="msg assistant">
              <div>
                <div class="bubble">
                  <span class="muted">{t.status}</span>
                  <span class="typing"><i></i><i></i><i></i></span>
                </div>
                <div class="meta">{t.agent_id} · 运行中{chatActivity ? ' · ' + chatActivity : ''}</div>
              </div>
            </div>
          {/if}
        {/each}
      </div>
    </div>
    <div class="composer-wrap">
      <div class="composer">
        <select bind:value={chatAgent} onchange={() => localStorage.setItem('pans_agent_os_agent', chatAgent)} title="Agent">
          {#each agents.filter((a) => a.enabled) as a (a.id)}
            <option value={a.id}>{a.id} — {a.name}</option>
          {/each}
        </select>
        <textarea
          class="chat-input"
          rows="1"
          bind:this={chatInputEl}
          bind:value={chatInput}
          oninput={grow}
          onkeydown={onChatKeydown}
          placeholder="给 Agent 发消息…"
        ></textarea>
        <button onclick={sendChat} disabled={sending}>发送</button>
      </div>
      <div class="hint">
        <span>会话 {sessionId ? sessionId.slice(0, 8) : '…'}</span> · Enter 发送,Shift+Enter 换行
        <button class="ghost" onclick={newSession}>＋ 新会话</button>
      </div>
    </div>
  </div>
{:else}
  <div class="console-view">
    <div class="grid">
      <div>
        <section>
          <h2>Dashboard</h2>
          {#if stats}
            <div class="stats">
              {#each Object.entries(stats.tasks_by_status || {}) as [k, v] (k)}
                <div class="stat"><b>{v}</b><span>任务 · {k}</span></div>
              {/each}
              <div class="stat"><b>{stats.pending_approvals}</b><span>待审批</span></div>
              <div class="stat"><b>{stats.memories}</b><span>记忆</span></div>
              <div class="stat"><b>{stats.tool_calls}</b><span>工具调用</span></div>
              <div class="stat"><b>{stats.artifacts}</b><span>产物</span></div>
            </div>
          {:else}
            <span class="muted">加载中…</span>
          {/if}
        </section>

        <section>
          <h2>Agent Manager</h2>
          {#each agents as a (a.id)}
            <div class="row" style="justify-content:space-between;margin-bottom:6px">
              <span><span class="pill">{a.id}</span> <span class="muted">{a.name} · {a.kind}</span></span>
              <button class="ghost" style="padding:3px 8px;font-size:11px"
                onclick={() => toggleAgent(a.id, !a.enabled)}>
                {a.enabled ? '停用' : '启用'}
              </button>
            </div>
          {/each}
          <div class="row" style="margin-top:10px;flex-wrap:wrap">
            <input bind:value={newAgentId} placeholder="id" style="width:70px" />
            <input bind:value={newAgentName} placeholder="名称" style="flex:1;min-width:80px" />
            <select bind:value={newAgentKind}>
              <option value="echo">echo</option>
              <option value="hermes">hermes</option>
              <option value="pi">pi</option>
            </select>
            <button class="ghost" onclick={registerAgent}>注册</button>
          </div>
        </section>

        <section>
          <h2>新任务</h2>
          <select class="w-full" bind:value={consoleAgent} style="margin-bottom:8px">
            {#each agents.filter((a) => a.enabled) as a (a.id)}
              <option value={a.id}>{a.id} — {a.name}</option>
            {/each}
          </select>
          <textarea class="w-full" rows="4" bind:value={prompt} placeholder="输入任务…"></textarea>
          <div style="margin-top:8px"><button onclick={createTask}>创建任务</button></div>
        </section>

        <section>
          <h2>任务</h2>
          <table>
            <tbody>
              {#each allTasks as t (t.id)}
                <tr class="task" onclick={() => openTask(t.id)}>
                  <td><span class="pill">{t.status}</span></td>
                  <td>{t.prompt.slice(0, 80)}</td>
                  <td class="muted">{t.agent_id}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </section>

        <section>
          <h2>产物</h2>
          {#if artifacts.length === 0}
            <span class="muted">暂无产物</span>
          {:else}
            <table>
              <tbody>
                {#each artifacts as a (a.id)}
                  <tr>
                    <td>{a.path}</td>
                    <td class="muted">{a.size} B</td>
                    <td class="muted" title={a.sha256}>{(a.sha256 || '').slice(0, 10)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/if}
        </section>

        <section>
          <h2>审批中心</h2>
          {#if pendingApprovals.length === 0}
            <span class="muted">暂无待审批</span>
          {:else}
            {#each pendingApprovals as a (a.id)}
              <div class="event">
                <div><span class="pill">{a.kind}</span> <span class="muted">{a.id}</span></div>
                <pre>{JSON.stringify(a.payload, null, 2)}</pre>
                <div class="row" style="margin-top:6px">
                  <button onclick={() => decide(a.id, 'approve')}>批准</button>
                  <button class="warn" onclick={() => decide(a.id, 'deny')}>拒绝</button>
                </div>
              </div>
            {/each}
          {/if}
        </section>

        <section>
          <h2>记忆</h2>
          <div class="row">
            <input bind:value={memQuery} placeholder="搜索记忆…" onkeydown={(e) => e.key === 'Enter' && searchMemories()} />
            <button class="ghost" onclick={searchMemories}>搜索</button>
          </div>
          <div style="margin-top:8px">
            {#each memResults as m (m.id || m.content)}
              <div class="event"><pre>{m.content}</pre></div>
            {/each}
          </div>
        </section>
      </div>

      <div>
        <section>
          <h2>任务详情 <span class="muted">{selected || ''}</span></h2>
          {#if !taskDetail}
            <div class="muted">选择一个任务</div>
          {:else}
            <div>
              <span class="pill">{taskDetail.status}</span> · agent={taskDetail.agent_id} · run={taskDetail.run_id || '-'}
              <pre>{taskDetail.result || taskDetail.error || ''}</pre>
            </div>
            <div style="margin-top:10px">
              {#each taskEvents as e (e.seq)}
                <div class="event">
                  <div class="muted">#{e.seq} · {e.actor} · {e.kind}</div>
                  <pre>{JSON.stringify(e.payload, null, 2)}</pre>
                </div>
              {/each}
            </div>
            <div style="margin-top:10px"><button class="ghost" onclick={cancelTask}>取消任务</button></div>
          {/if}
        </section>
      </div>
    </div>
  </div>
{/if}
