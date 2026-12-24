<script>
  import { onMount, onDestroy, tick } from 'svelte';
  import { renderChatMarkdown } from '$lib/chatMarkdown.js';
  import SvelteVirtualChat from '@humanspeak/svelte-virtual-chat';
  import SvelteVirtualList from '@humanspeak/svelte-virtual-list';
  import SvelteMarkdown from '@humanspeak/svelte-markdown';

  const SESSION_KEY = 'pans_agent_os_session';
  const AGENT_KEY = 'pans_agent_os_agent';
  const COLLAPSED_KEY = 'pans_agent_os_collapsed_agents';
  const TAB_KEY = 'pans_agent_os_tab';
  const MAP_KEY = 'pans_agent_os_map_positions_v2';
  const CHAT_SCROLL_KEY = 'pans_chat_scroll_positions';

  let token = $state('pans-dev-api-token');
  let health = $state({ status: '…', db: false, hermes_configured: false });
  let agents = $state([]);
  let tab = $state('chat');

  // chat
  let sessionId = $state('');
  let chatTasks = $state([]);
  let sessions = $state([]);
  let collapsedAgents = $state({});
  let hiddenNew = $state({});
  let chatInput = $state('');
  let chatAgent = $state('echo');
  let sending = $state(false);
  let stopping = $state(false);
  let chatViewport = $state(null);
  let vcScrollTop = $state(0);
  let vcEst = $state(160);
  let chatInputEl = $state(null);
  let lastChatSig = '';
  let vcRestoring = $state(false);
  let chatMounted = $state(false);
  let chatAtBottom = $state(true);
  let scrollAnim = null;
  let pinnedMsg = -1;

  // console / dashboard
  let allTasks = $state([]);
  let selected = $state(null);
  let taskDetail = $state(null);
  let taskEvents = $state([]);
  let pendingApprovals = $state([]);
  let memQuery = $state('');
  let memResults = $state([]);
  let minedInsights = $state([]);
  let mineBusy = $state(false);
  let agentContext = $state(null);
  let activeUserMsg = $state(0);
  let chatScrollMap = {};
  let stats = $state(null);
  let artifacts = $state([]);
  let chatActivity = $state('');
  let newAgentId = $state('');
  let newAgentName = $state('');
  let newAgentKind = $state('echo');
  let newHerdrAgent = $state('pi');
  let newHerdrSession = $state('');
  let newHerdrCwd = $state('');
  let editingAgent = $state(null);
  let mapPanelOpen = $state(null);
  let editName = $state('');
  let editKind = $state('echo');
  let editSessionAgent = $state('pi');
  let editSession = $state('');
  let editCwd = $state('');
  let editEnabled = $state(true);

  // agent map / links
  let links = $state([]);
  let modelsEndpoints = $state([]);
  let modelsScanning = $state(false);
  let plugins = $state(null);
  let pluginTimer = null;
  let pluginBusy = $state(false);
  let pluginMsg = $state({});
  let newModelUrl = $state('');
  let newModelName = $state('');
  let newModelKey = $state('');
  let hostMem = $state({ hosts: [] });
  let herdrEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'herdr') || null);
  let magpieEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'magpie') || null);
  let herdr = $derived(herdrEntry?.plugin || null);
  let magpie = $derived(magpieEntry?.plugin || null);
  let herdrOk = $derived(!!herdr?.core_version && !herdr?.update_available);
  let herdrColor = $derived(!herdr?.core_installed ? '#f85149' : herdr?.update_available ? '#d29922' : '#3fb950');
  let herdrRingPct = $derived(herdrOk ? 100 : herdr?.core_installed ? 72 : 22);
  let magpieOk = $derived(!!magpie?.online && !magpie?.update_available);
  let magpieColor = $derived(!magpie?.online ? '#f85149' : magpie?.update_available ? '#d29922' : '#3fb950');
  let magpieRingPct = $derived(magpieOk ? 100 : magpie?.online ? 72 : 22);
  const APPROVAL_C = 2 * Math.PI * 38;
  let positions = $state({});
  let mapEl = $state(null);
  let connectTarget = $state(null);
  let dragFrom = $state(null);
  let pendingFrom = $state(null);
  let pendingCursor = $state(null);

  let timer = null;

  let enabledAgents = $derived(agents.filter((a) => a.enabled));
  let chatDownstream = $derived(links.filter((l) => l.from_agent === chatAgent).map((l) => l.to_agent));
  let chatAgentObj = $derived((agents || []).find((a) => a.id === chatAgent) || null);
  let conversationCounts = $derived((() => {
    const m = {};
    for (const s of sessions || []) {
      const aid = s.last_agent || 'unknown';
      m[aid] = (m[aid] || 0) + 1;
    }
    return m;
  })());
  let agentConversations = $derived((() => {
    const by = {};
    for (const s of sessions || []) {
      const aid = s.last_agent || 'unknown';
      if (!by[aid]) by[aid] = [];
      by[aid].push(s);
    }
    const ordered = [];
    const seen = new Set();
    for (const a of enabledAgents || []) {
      seen.add(a.id);
      ordered.push({ agent: a, items: by[a.id] || [] });
    }
    for (const a of agents || []) {
      if (!seen.has(a.id) && by[a.id]?.length) { seen.add(a.id); ordered.push({ agent: a, items: by[a.id] || [] }); }
    }
    for (const id of Object.keys(by)) {
      if (!seen.has(id)) ordered.push({ agent: { id, name: id, kind: 'echo', status: 'idle', enabled: true }, items: by[id] });
    }
    return ordered.filter((g) => g.items.length > 0);
  })());
  const CHART_COLORS = ['#58a6ff', '#3fb950', '#d29922', '#f85149', '#a371f7', '#39c5cf', '#f0883e', '#db61a2'];
  function donutSegments(items) {
    const list = (items || []).filter((i) => Number(i.value) > 0);
    const total = list.reduce((s, i) => s + Number(i.value || 0), 0);
    const C = 2 * Math.PI * 44;
    let acc = 0;
    return list.map((it, idx) => {
      const frac = total > 0 ? Number(it.value) / total : 0;
      const len = frac * C;
      const seg = { label: it.label, value: Number(it.value), color: CHART_COLORS[idx % CHART_COLORS.length], len, offset: -acc * C, pct: total > 0 ? Math.round(frac * 100) : 0 };
      acc += frac;
      return seg;
    });
  }
  function fmtBytes(n) {
    const v = Number(n || 0);
    if (v >= 1024 ** 4) return (v / 1024 ** 4).toFixed(2) + ' TB';
    if (v >= 1024 ** 3) return (v / 1024 ** 3).toFixed(1) + ' GB';
    if (v >= 1024 ** 2) return (v / 1024 ** 2).toFixed(0) + ' MB';
    return v + ' B';
  }
  function memColor(pct) { return pct >= 85 ? '#f85149' : pct >= 65 ? '#d29922' : '#3fb950'; }
  function sparkPaths(host) {
    const pts = host.history || [];
    const w = 320, h = 92, pad = 4;
    if (pts.length === 0) return { line: '', area: '' };
    const n = pts.length;
    const coords = pts.map((p, i) => {
      const x = n === 1 ? w / 2 : (i / (n - 1)) * w;
      const y = pad + (1 - Math.max(0, Math.min(100, Number(p.used_percent || 0))) / 100) * (h - pad * 2);
      return [x, y];
    });
    let line = `M ${coords[0][0].toFixed(1)} ${coords[0][1].toFixed(1)}`;
    for (let i = 1; i < coords.length; i++) line += ` L ${coords[i][0].toFixed(1)} ${coords[i][1].toFixed(1)}`;
    const first = coords[0], last = coords[coords.length - 1];
    const area = `${line} L ${last[0].toFixed(1)} ${h} L ${first[0].toFixed(1)} ${h} Z`;
    return { line, area };
  }
  function fmtClock(ms) {
    const d = new Date(ms);
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}`;
  }
  let taskDonut = $derived(donutSegments(Object.entries(stats?.tasks_by_status || {}).map(([label, value]) => ({ label, value: Number(value) || 0 }))));
  let agentStatusMap = $derived((() => { const m = {}; for (const a of agents || []) { const s = a.status || (a.enabled ? 'idle' : 'disabled'); m[s] = (m[s] || 0) + 1; } return m; })());
  let agentDonut = $derived(donutSegments(Object.entries(agentStatusMap).map(([label, value]) => ({ label, value }))));
  let metricBars = $derived((() => {
    const s = stats || {};
    return [
      { label: '待审批', value: Number(s.pending_approvals || 0), color: '#d29922' },
      { label: '工具调用', value: Number(s.tool_calls || 0), color: '#39c5cf' },
      { label: '产物', value: Number(s.artifacts || 0), color: '#58a6ff' },
      { label: 'Agent 连线', value: Number(s.agent_links || 0), color: '#3fb950' },
    ];
  })());
  let metricMax = $derived(Math.max(1, ...metricBars.map((b) => b.value)));
  let tasksByAgentBars = $derived((() => {
    const m = {};
    for (const tk of (allTasks || []).slice(0, 200)) m[tk.agent_id] = (m[tk.agent_id] || 0) + 1;
    const arr = Object.entries(m).map(([label, value], i) => ({ label, value, color: CHART_COLORS[i % CHART_COLORS.length] })).sort((a, b) => b.value - a.value).slice(0, 8);
    return arr;
  })());
  let tasksByAgentMax = $derived(Math.max(1, ...tasksByAgentBars.map((b) => b.value)));
  let modelDonut = $derived(donutSegments([
    { label: '在线', value: modelSummary.online },
    { label: '离线', value: Math.max(0, modelSummary.endpoints - modelSummary.online) },
  ]));
  let modelStatusDonut = $derived(donutSegments([
    { label: '在线', value: modelSummary.online },
    { label: '离线', value: Math.max(0, modelSummary.endpoints - modelSummary.online) },
  ]));
  let modelAssignDonut = $derived(donutSegments([
    { label: '已分配', value: (agents || []).filter((a) => a.model_endpoint_id).length },
    { label: '未分配', value: (agents || []).filter((a) => !a.model_endpoint_id).length },
  ]));
  let endpointLatencyBars = $derived((modelsEndpoints || []).map((e, i) => ({
    id: e.id || (e.base_url + ':' + i),
    label: e.machine || e.name || String(e.base_url || '').replace(/^https?:\/\//, ''),
    value: Number(e.latency_ms || 0), color: CHART_COLORS[i % CHART_COLORS.length],
  })).sort((a, b) => b.value - a.value).slice(0, 8));
  let endpointLatencyMax = $derived(Math.max(1, ...endpointLatencyBars.map((b) => b.value)));
  let activeEndpointBars = $derived((modelsEndpoints || []).map((e, i) => ({
    id: e.id || (e.base_url + ':' + i),
    label: e.machine || e.name || String(e.base_url || '').replace(/^https?:\/\//, ''),
    value: Number(e.active_tasks || 0) + Number(e.active_requests || 0),
    color: CHART_COLORS[(i + 3) % CHART_COLORS.length],
  })).filter((b) => b.value > 0));
  let activeEndpointMax = $derived(Math.max(1, ...activeEndpointBars.map((b) => b.value)));
  let modelCtxBars = $derived((modelsEndpoints || []).flatMap((e, ei) => (e.models || []).map((m, mi) => ({
    key: (e.id || ei) + '|' + m.id,
    label: m.id, value: Number(m.context_length || 0),
    color: CHART_COLORS[(ei + mi) % CHART_COLORS.length],
    sub: e.machine || e.name || e.base_url,
  }))).filter((b) => b.value > 0).sort((a, b) => b.value - a.value).slice(0, 10));
  let modelCtxMax = $derived(Math.max(1, ...modelCtxBars.map((b) => b.value)));
  let artifactsBars = $derived((artifacts || []).map((a, i) => ({
    key: (a.id || '') + '|' + (a.path || '') + '|' + i,
    label: String(a.path || '').split('/').pop() || a.path,
    value: Number(a.size || 0), color: CHART_COLORS[i % CHART_COLORS.length],
  })).sort((a, b) => b.value - a.value).slice(0, 8));
  let artifactsMax = $derived(Math.max(1, ...artifactsBars.map((b) => b.value)));
  let hostBars = $derived((() => {
    const m = {};
    for (const a of agents || []) { const h = a.host || '未标注主机'; m[h] = (m[h] || 0) + 1; }
    return Object.entries(m).map(([label, value], i) => ({ label, value, color: CHART_COLORS[i % CHART_COLORS.length] })).sort((a, b) => b.value - a.value);
  })());
  let hostMax = $derived(Math.max(1, ...hostBars.map((b) => b.value)));
  let assignedModelBars = $derived((agents || []).filter((a) => a.model_endpoint_id).map((a, i) => ({
    label: a.id, value: 1, color: CHART_COLORS[i % CHART_COLORS.length], sub: a.model_name,
  })));
  let magpieUsageBars = $derived((() => {
    const u = magpie?.usage || {};
    return [
      { label: '调用(30天)', value: Number(u.calls || 0), color: '#58a6ff' },
      { label: '错误', value: Number(u.errors || 0), color: '#f85149' },
      { label: '取消', value: Number(u.canceled || 0), color: '#d29922' },
      { label: '重试', value: Number(u.retried || 0), color: '#a371f7' },
      { label: '输入 tokens', value: Number(u.input || 0), color: '#39c5cf' },
      { label: '输出 tokens', value: Number(u.output || 0), color: '#3fb950' },
      { label: '推理 tokens', value: Number(u.reasoning || 0), color: '#f778ba' },
    ].sort((a, b) => b.value - a.value);
  })());
  let magpieUsageMax = $derived(Math.max(1, ...magpieUsageBars.map((b) => b.value)));
  let magpieModelBars = $derived((magpie?.models || []).map((m, i) => ({
    key: m.id || String(i), label: m.display_name || m.id, value: Number(m.context_length || m.context_window || 0), color: CHART_COLORS[i % CHART_COLORS.length],
  })).filter((b) => b.value > 0).sort((a, b) => b.value - a.value).slice(0, 6));
  let magpieModelMax = $derived(Math.max(1, ...magpieModelBars.map((b) => b.value)));
  let healthRings = $derived([
    { label: '内核', ok: health.status === 'ok', color: CHART_COLORS[0] },
    { label: 'PostgreSQL', ok: !!health.db, color: CHART_COLORS[1] },
    { label: 'Hermes', ok: !!health.hermes_configured, color: CHART_COLORS[4] },
  ]);
  let activeCalls = $derived((modelsEndpoints || []).flatMap((ep) =>
    (ep.active_calls || []).map((c) => ({ ...c, ep }))
  ));
  let externalActive = $derived((modelsEndpoints || []).filter((e) => (e.active_requests || 0) > 0));
  let modelSummary = $derived((() => {
    const eps = modelsEndpoints || [];
    const models = eps.flatMap((e) => e.models || []);
    return {
      endpoints: eps.length,
      online: eps.filter((e) => e.status === 'online').length,
      models: models.length,
      active: eps.reduce((s, e) => s + (e.active_tasks || 0) + (e.active_requests || 0), 0),
    };
  })());
  let chatActive = $derived(
    [...chatTasks]
      .reverse()
      .find((t) => ['queued', 'running', 'waiting_approval', 'cancelling'].includes(t.status)) || null
  );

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

  function defaultPos(index, count) {
    if (count <= 1) return { x: 450, y: 230 };
    if (count === 2) return { x: index === 0 ? 260 : 640, y: 230 };
    if (count >= 5) {
      const cols = 3;
      const rows = Math.ceil(count / cols);
      const x = 160 + (index % cols) * 290;
      const y = rows === 1 ? 230 : 110 + Math.floor(index / cols) * 210;
      return { x, y };
    }
    const angle = -Math.PI / 2 + (2 * Math.PI * index) / count;
    return { x: 450 + 310 * Math.cos(angle), y: 235 + 150 * Math.sin(angle) };
  }

  function ensurePositions(list) {
    let saved = {};
    try { saved = JSON.parse(localStorage.getItem(MAP_KEY) || '{}') || {}; } catch { saved = {}; }
    const next = {};
    list.forEach((a, i) => {
      next[a.id] = positions[a.id] || saved[a.id] || defaultPos(i, list.length);
    });
    positions = next;
  }

  function pos(id) {
    return positions[id] || { x: 450, y: 230 };
  }

  function statusOf(id) {
    return agents.find((a) => a.id === id)?.status || 'idle';
  }
  function statusLabel(a) {
    if (!a.enabled) return '停用';
    return ({ idle: '空闲', working: '执行中', blocked: '阻塞', error: '异常', offline: '离线' })[a.status] || (a.status || '空闲');
  }
  function statusClass(a) {
    if (!a.enabled) return 'status-off';
    return 'status-' + (a.status || 'idle');
  }

  function portPos(id, side = 'out') {
    const p = pos(id);
    const rect = mapEl ? mapEl.getBoundingClientRect() : null;
    const half = rect && rect.width > 0 ? (102 * 900) / rect.width : 78;
    return { x: p.x + (side === 'out' ? half : -half), y: p.y };
  }

  function startPending(id) {
    pendingFrom = id;
    const pp = portPos(id, 'out');
    pendingCursor = { x: pp.x, y: pp.y };
    connectTarget = null;
  }

  function cancelPending() {
    pendingFrom = null;
    pendingCursor = null;
    connectTarget = null;
  }

  function onWindowPointerMove(ev) {
    if (!pendingFrom || !mapEl) return;
    const rect = mapEl.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    pendingCursor = {
      x: clamp(((ev.clientX - rect.left) * 900) / rect.width, 8, 892),
      y: clamp(((ev.clientY - rect.top) * 460) / rect.height, 8, 452),
    };
    const el = document.elementFromPoint(ev.clientX, ev.clientY);
    const node = el && el.closest ? el.closest('.agent-node') : null;
    const tid = node ? node.dataset.agent : null;
    connectTarget = tid && tid !== pendingFrom ? tid : null;
  }

  function onWindowKeydown(ev) {
    if (ev.key === 'Escape' && pendingFrom) cancelPending();
  }

  function agentIcon(kind) {
    return ({ echo: 'E', native: 'E', hermes: 'H', pi: 'π', herdr: '◉', session: '◉' })[kind] || 'AI';
  }
  function agentColor(id) {
    const palette = ['#58a6ff', '#3fb950', '#d29922', '#a371f7', '#f778ba', '#39c5cf'];
    let h = 0;
    for (const ch of String(id || '')) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
    return palette[h % palette.length];
  }
  function kindLabel(kind) {
    return ({ echo: '测试回声', native: '测试回声', hermes: 'Hermes Agent', pi: 'Pi（直接任务）', session: 'Herdr（终端 Agent）', herdr: 'Herdr（终端 Agent）' })[kind] || kind;
  }

  async function loadAgents() {
    try {
      agents = await api('/agents');
      ensurePositions(agents);
      if (!enabledAgents.some((a) => a.id === chatAgent)) {
        chatAgent = localStorage.getItem(AGENT_KEY) || (enabledAgents.some((a) => a.id === 'hermes') ? 'hermes' : (enabledAgents[0]?.id || 'echo'));
      }
    } catch { /* token not set yet */ }
  }

  async function loadLinks() {
    try { links = await api('/links'); } catch { /* ignore */ }
  }

  async function loadHostMemory() {
    try { hostMem = await api('/hosts/memory'); } catch { /* ignore */ }
  }

  async function loadPlugins() {
    try { plugins = await api('/plugins'); } catch { plugins = null; }
  }
  function setPluginMsg(id, msg) { pluginMsg = { ...pluginMsg, [id]: msg }; }
  async function checkPlugin(id) {
    pluginBusy = true; setPluginMsg(id, '检查中…');
    try {
      await api(`/plugins/${id}/check`, { method: 'POST', body: '{}' });
      setPluginMsg(id, '已检查最新');
      await loadPlugins();
    } catch (e) { setPluginMsg(id, e.message); alert(e.message); }
    finally { pluginBusy = false; }
  }
  async function updatePlugin(id) {
    pluginBusy = true; setPluginMsg(id, '升级中…');
    try {
      const r = await api(`/plugins/${id}/update`, { method: 'POST', body: JSON.stringify({}) });
      setPluginMsg(id, r.updated ? `已升级：${r.from_version || '?'} → ${r.to_version}` : (r.message || '已是最新版本'));
      await loadPlugins();
    } catch (e) { setPluginMsg(id, e.message); alert(e.message); }
    finally { pluginBusy = false; }
  }
  async function togglePlugin(id, enabled) {
    try {
      await api(`/plugins/${id}`, { method: 'PATCH', body: JSON.stringify({ enabled }) });
      await loadPlugins();
    } catch (e) { alert(e.message); }
  }

  async function loadModels() {
    try { modelsEndpoints = await api('/models'); } catch { /* ignore */ }
  }
  function normalizeEndpointUrl(u) {
    return String(u || '').trim().replace(/\/+$/, '').replace(/\/v1$/, '');
  }
  function magpieEndpoint() {
    if (!magpie?.url) return null;
    const target = normalizeEndpointUrl(magpie.url);
    return (modelsEndpoints || []).find((e) => normalizeEndpointUrl(e.base_url) === target) || null;
  }
  async function addMagpieEndpoint() {
    if (!magpie?.url) return null;
    try {
      const ep = await api('/models/endpoints', { method: 'POST', body: JSON.stringify({ base_url: magpie.url, name: 'Magpie 网关' }) });
      await Promise.all([loadModels(), loadAgents()]);
      return ep;
    } catch (e) { alert(e.message); return null; }
  }
  async function assignPiMagpie() {
    const existing = magpieEndpoint();
    const ep = existing || await addMagpieEndpoint();
    if (!ep?.id) { alert('未找到 Magpie 端点'); return; }
    const model = (ep.models && ep.models[0] && ep.models[0].id) || (magpie?.models && magpie.models[0] && magpie.models[0].id);
    if (!model) { alert('Magpie 没有可用模型'); return; }
    await assignModel('pi', ep.id + '|' + model);
  }
  function fmtCtx(n) {
    if (!n) return '';
    if (n >= 1048576) return (n / 1048576).toFixed(0) + 'M';
    if (n >= 1024) return Math.round(n / 1024) + 'K';
    return String(n);
  }
  function agentModelValue(a) {
    return a.model_endpoint_id && a.model_name ? a.model_endpoint_id + '|' + a.model_name : '';
  }
  function modelRunning(ep, modelId) {
    return (ep.assigned_agents || []).some((a) => a.model_name === modelId && a.status === 'working');
  }
  function assignedForModel(ep, modelId) {
    return (ep.assigned_agents || []).filter((a) => a.model_name === modelId);
  }
  async function scanModels() {
    modelsScanning = true;
    try {
      modelsEndpoints = await api('/models/scan', { method: 'POST', body: '{}' });
      await Promise.all([loadAgents(), loadStats()]);
    } catch (e) { alert(e.message); }
    finally { modelsScanning = false; }
  }
  async function refreshModels() {
    try {
      modelsEndpoints = await api('/models/refresh', { method: 'POST', body: '{}' });
      await loadAgents();
    } catch (e) { alert(e.message); }
  }
  async function addModelEndpoint() {
    if (!newModelUrl.trim()) return;
    try {
      await api('/models/endpoints', { method: 'POST', body: JSON.stringify({ base_url: newModelUrl.trim(), name: newModelName.trim(), api_key: newModelKey }) });
      newModelUrl = ''; newModelName = ''; newModelKey = '';
      await Promise.all([loadModels(), loadAgents()]);
    } catch (e) { alert(e.message); }
  }
  async function deleteModelEndpoint(id) {
    if (!confirm('移除该模型端点？')) return;
    try {
      await api('/models/endpoints/' + id, { method: 'DELETE' });
      await Promise.all([loadModels(), loadAgents()]);
    } catch (e) { alert(e.message); }
  }
  async function editEndpoint(ep) {
    const machine = window.prompt('机器名称（如 DGX Spark / Mac M5）', ep.machine || '');
    if (machine === null) return;
    const name = window.prompt('端点名称（可选）', ep.name || '');
    if (name === null) return;
    try {
      await api('/models/endpoints/' + ep.id, { method: 'PATCH', body: JSON.stringify({ machine: machine.trim(), name: name.trim() }) });
      await loadModels();
    } catch (e) { alert(e.message); }
  }

  async function assignModel(agentId, value) {
    const [ep, ...rest] = (value || '').split('|');
    const model = rest.join('|');
    try {
      await api('/agents/' + agentId + '/model', { method: 'POST', body: JSON.stringify({ endpoint_id: ep || null, model }) });
      await Promise.all([loadModels(), loadAgents()]);
    } catch (e) { alert(e.message); }
  }

  function fmtTime(iso) {
    try { return new Date(iso).toLocaleTimeString(); } catch { return ''; }
  }
  function fmtWork(startIso, endIso) {
    if (!startIso || !endIso) return '';
    const s = Math.max(0, Math.round((new Date(endIso) - new Date(startIso)) / 1000));
    if (s < 60) return s + ' 秒';
    const m = Math.floor(s / 60), r = s % 60;
    if (m < 60) return r ? `${m} 分 ${r} 秒` : `${m} 分钟`;
    const h = Math.floor(m / 60);
    return `${h} 小时 ${m % 60} 分`;
  }
  function handleCodeCopy(e) {
    const btn = e.target.closest && e.target.closest('.pans-code-copy');
    if (!btn) return;
    const block = btn.closest('.pans-code-block');
    const code = block ? block.querySelector('code') : null;
    const text = code ? code.textContent : '';
    if (!text || !navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(() => {
      btn.textContent = '✓';
      setTimeout(() => { btn.textContent = '复制'; }, 1200);
    }).catch(() => {});
  }
  function sessionTitle(s) {
    const t = (s.title || '').replace(/\s+/g, ' ').trim();
    return t ? (t.length > 28 ? t.slice(0, 28) + '…' : t) : '(空会话)';
  }
  async function loadSessions() {
    try { sessions = await api('/sessions'); } catch { /* ignore */ }
  }
  async function switchSession(id) {
    if (!id || id === sessionId) return;
    const meta = (sessions || []).find((s) => s.session_id === id);
    if (meta?.last_agent) setChatAgent(meta.last_agent);
    sessionId = id;
    localStorage.setItem(SESSION_KEY, id);
    lastChatSig = '';
    chatTasks = [];
    chatActivity = '';
    await loadChat(true);
  }
  async function openConversation(s) {
    if (!s?.session_id) return;
    if (s.last_agent) setChatAgent(s.last_agent);
    if (s.session_id !== sessionId) {
      sessionId = s.session_id;
      localStorage.setItem(SESSION_KEY, sessionId);
      lastChatSig = '';
      chatTasks = [];
      chatActivity = '';
      await loadChat();
      await restoreChatScroll();
    } else {
      await loadChat(true);
    }
  }
  async function newSessionFor(agentId) {
    if (agentId) {
      hiddenNew = { ...hiddenNew, [agentId]: false };
      setChatAgent(agentId);
    }
    await newSession();
  }
  function dismissNewConversation(agentId) {
    hiddenNew = { ...hiddenNew, [agentId]: true };
    const rest = (sessions || []).find((x) => (x.last_agent || '') === agentId);
    if (rest) openConversation(rest);
  }
  async function assignChatAgent(id) {
    if (!id || id === chatAgent) return;
    const cur = (sessions || []).find((s) => s.session_id === sessionId);
    setChatAgent(id);
    if (cur) await newSessionFor(id);
    await tick();
    chatInputEl?.focus();
  }
  function toggleAgentCollapse(id) {
    collapsedAgents = { ...collapsedAgents, [id]: !collapsedAgents[id] };
    try { localStorage.setItem(COLLAPSED_KEY, JSON.stringify(collapsedAgents)); } catch { /* ignore */ }
  }
  async function deleteConversation(s) {
    if (!s?.session_id) return;
    if (!confirm('删除这个对话及其全部消息？')) return;
    try {
      const r = await api('/sessions/' + encodeURIComponent(s.session_id), { method: 'DELETE' });
      await loadSessions();
      if (sessionId === s.session_id) {
        const aid = s.last_agent || chatAgent;
        const rest = (sessions || []).find((x) => x.session_id !== s.session_id && (x.last_agent || '') === aid) || (sessions || []).find((x) => x.session_id !== s.session_id);
        if (rest) {
          if (rest.last_agent) setChatAgent(rest.last_agent);
          sessionId = rest.session_id;
          localStorage.setItem(SESSION_KEY, sessionId);
          lastChatSig = '';
          chatTasks = [];
          chatActivity = '';
          await loadChat(true);
        } else {
          await newSessionFor(aid);
        }
      }
      await loadStats();
      if (r && r.deleted === 0) await loadSessions();
    } catch (e) { alert(e.message); }
  }
  function nearBottom() {
    if (chatViewport?.isAtBottom) return chatViewport.isAtBottom();
    return true;
  }
  function saveChatScroll() {
    if (!sessionId) return;
    let top = vcScrollTop;
    try { if (chatViewport?.getDebugInfo) top = chatViewport.getDebugInfo().scrollTop; } catch { /* ignore */ }
    chatScrollMap = { ...chatScrollMap, [sessionId]: top };
    try { localStorage.setItem(CHAT_SCROLL_KEY, JSON.stringify(chatScrollMap)); } catch { /* ignore */ }
  }
  async function restoreChatScroll() {
    await tick();
    const el = document.querySelector('.chat-viewport');
    if (!el) return;
    const saved = chatScrollMap[sessionId];
    // 恢复窗口内冻结 scroll-spy：首帧估算高度落点是错的，等测量完成二次校正。
    // 期间保持视口可见（早期版本用 opacity:0 隐藏，但会露出近黑页面底色，造成
    // 切页/切模型时约 1 秒的黑色过渡）；点位不跳变由 updateActiveFromDom 的冻结保证。
    vcRestoring = true;
    const apply = () => {
      const max = Math.max(0, el.scrollHeight - el.clientHeight);
      if (typeof saved === 'number' && saved <= max + 240) el.scrollTop = saved;
      else el.scrollTop = max;
    };
    apply();
    setTimeout(apply, 250);
    // 二次校正：虚拟列表首帧用估算高度，测量完成后重新落位
    setTimeout(() => {
      apply();
      vcRestoring = false;
      // 落位完成后重算一次 scroll-spy，圆点回到正确消息
      requestAnimationFrame(() => updateActiveFromDom());
    }, 700);
  }
  function cancelScrollAnim() {
    if (scrollAnim) { cancelAnimationFrame(scrollAnim); scrollAnim = null; }
  }
  function releasePin() {
    if (pinnedMsg >= 0) { pinnedMsg = -1; updateActiveFromDom(); }
  }
  function tweenScrollTo(el, target, duration = 320) {
    cancelScrollAnim();
    const start = el.scrollTop;
    const max = Math.max(0, el.scrollHeight - el.clientHeight);
    const end = Math.max(0, Math.min(max, target));
    const delta = end - start;
    if (Math.abs(delta) < 2) { el.scrollTop = end; return Promise.resolve(); }
    const t0 = performance.now();
    return new Promise((resolve) => {
      const tick = (now) => {
        const p = Math.min(1, (now - t0) / duration);
        const eased = 1 - Math.pow(1 - p, 3);
        el.scrollTop = start + delta * eased;
        if (p < 1) scrollAnim = requestAnimationFrame(tick);
        else { scrollAnim = null; el.scrollTop = end; resolve(); }
      };
      scrollAnim = requestAnimationFrame(tick);
    });
  }
  function updateActiveFromDom() {
    if (vcRestoring) return;
    const el = document.querySelector('.chat-viewport');
    const n = chatTasks.length;
    if (!el || n === 0) return;
    // 不依赖库的 isAtBottom（程序化跳转后它不释放），用 DOM 度量判定到底
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    chatAtBottom = atBottom;
    if (pinnedMsg >= 0) { activeUserMsg = Math.min(n - 1, pinnedMsg); return; }
    if (atBottom) { activeUserMsg = n - 1; return; }
    const line = el.getBoundingClientRect().top + el.clientHeight * 0.42;
    let idx = 0;
    for (const it of el.querySelectorAll('.vc-item')) {
      const ti = Number(it.dataset.taskIndex);
      if (Number.isFinite(ti) && it.getBoundingClientRect().top <= line) idx = ti;
    }
    activeUserMsg = Math.min(n - 1, Math.max(0, idx));
  }
  // 把 DOM 实测的平均消息高度喂回 estimatedMessageHeight，
  // 让库的 scrollTop→索引映射接近真实（否则未测量项全按估算高度算，渲染窗口错位）
  function refreshVcEst() {
    const el = document.querySelector('.chat-viewport');
    if (!el) return;
    const els = [...el.querySelectorAll('.vc-item')];
    if (els.length < 2) return;
    const idx = els.map((x) => Number(x.dataset.taskIndex));
    const lo = Math.min(...idx), hi = Math.max(...idx);
    if (hi <= lo) return;
    const first = els[idx.indexOf(lo)], last = els[idx.indexOf(hi)];
    const avg = (last.getBoundingClientRect().bottom - first.getBoundingClientRect().top) / (hi - lo);
    if (avg >= 100 && avg <= 1200 && Math.abs(avg - vcEst) > vcEst * 0.15) vcEst = Math.round(avg);
  }
  function onChatDebug(info) {
    vcScrollTop = Number(info.scrollTop) || 0;
    if (typeof window !== 'undefined') window.__vcDebug = { ...info };
    refreshVcEst();
    updateActiveFromDom();
  }
  async function scrollToUserMsg(i) {
    const el = document.querySelector('.chat-viewport');
    if (!el) return;
    const rectTop = () => el.getBoundingClientRect().top;
    // 找到目标 item 就精确落位（平滑滚动）；目标未渲染时先按估算位置滚动再迭代校正
    const locate = () => {
      const it = el.querySelector(`.vc-item[data-task-index="${i}"]`);
      if (!it) return null;
      return Math.max(0, it.getBoundingClientRect().top - rectTop() + el.scrollTop - 10);
    };
    const pos = locate();
    if (pos !== null) {
      pinnedMsg = i;
      activeUserMsg = i;
      await tweenScrollTo(el, pos, 320);
      setTimeout(updateActiveFromDom, 60);
      return;
    }
    const localAvg = () => {
      const els = [...el.querySelectorAll('.vc-item')];
      if (els.length < 2) return (window.__vcDebug && window.__vcDebug.averageHeight) || 160;
      const idx = els.map((x) => Number(x.dataset.taskIndex));
      const lo = Math.min(...idx), hi = Math.max(...idx);
      if (hi <= lo) return 160;
      const first = els[idx.indexOf(lo)], last = els[idx.indexOf(hi)];
      return Math.max(40, (last.getBoundingClientRect().bottom - first.getBoundingClientRect().top) / (hi - lo));
    };
    await tweenScrollTo(el, Math.max(0, i * localAvg() - el.clientHeight * 0.3), 320);
    pinnedMsg = i;
    activeUserMsg = i;
    let n = 0;
    const step = async () => {
      if (n++ > 8) return;
      const p = locate();
      if (p !== null) {
        await tweenScrollTo(el, p, 180);
        setTimeout(updateActiveFromDom, 60);
        return;
      }
      const els = [...el.querySelectorAll('.vc-item')];
      if (els.length) {
        const idx = els.map((x) => Number(x.dataset.taskIndex));
        const lo = Math.min(...idx), hi = Math.max(...idx);
        const avg = localAvg();
        let target = el.scrollTop;
        if (i < lo) target = Math.max(0, el.scrollTop - (lo - i) * avg);
        else if (i > hi) target = el.scrollTop + (i - hi) * avg;
        await tweenScrollTo(el, target, 220);
      }
      setTimeout(step, 60);
    };
    setTimeout(step, 60);
  }
  async function scrollToBottomSmooth() {
    const el = document.querySelector('.chat-viewport');
    if (!el) return;
    pinnedMsg = -1;
    await tweenScrollTo(el, Math.max(0, el.scrollHeight - el.clientHeight), 300);
    if (chatViewport?.scrollToBottom) chatViewport.scrollToBottom();
    activeUserMsg = Math.max(0, chatTasks.length - 1);
    chatAtBottom = true;
  }
  async function scrollToBottom() {
    pinnedMsg = -1;
    await tick();
    if (chatViewport?.scrollToBottom) chatViewport.scrollToBottom();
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
        if (forceScroll || wasNear) {
          await scrollToBottom();
          // 在底部时新消息到达的入场动画改由渲染期 class 驱动（vc-enter），见 renderMessage
        }
        setTimeout(refreshVcEst, 700);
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
      let config = {};
      if (newAgentKind === 'herdr' || newAgentKind === 'session') {
        config = { agent: (newHerdrAgent.trim() || 'pi') };
        if (newHerdrSession.trim()) config.session = newHerdrSession.trim();
        if (newHerdrCwd.trim()) config.cwd = newHerdrCwd.trim();
      }
      await api('/agents', { method: 'POST', body: JSON.stringify({ id: newAgentId.trim(), name: newAgentName.trim(), kind: newAgentKind, config, workspace: newHerdrCwd.trim(), session_key: newHerdrSession.trim() }) });
      newAgentId = ''; newAgentName = ''; newHerdrAgent = 'pi'; newHerdrSession = ''; newHerdrCwd = '';
      mapPanelOpen = null;
      await Promise.all([loadAgents(), loadModels()]);
    } catch (e) { alert(e.message); }
  }
  async function toggleAgent(id, enabled) {
    try {
      await api('/agents/' + id, { method: 'PATCH', body: JSON.stringify({ enabled }) });
      await loadAgents();
    } catch (e) { alert(e.message); }
  }

  function startEditAgent(a) {
    editingAgent = a.id;
    editName = a.name || '';
    editKind = (a.kind === 'herdr') ? 'session' : a.kind;
    const cfg = a.config || {};
    editSessionAgent = cfg.agent || cfg.harness || 'pi';
    editSession = cfg.session || a.session_key || '';
    editCwd = cfg.cwd || a.workspace || '';
    editEnabled = !!a.enabled;
  }
  function openMapAdd() {
    editingAgent = null;
    mapPanelOpen = mapPanelOpen === 'add' ? null : 'add';
  }
  function openMapEdit(a) {
    startEditAgent(a);
    mapPanelOpen = 'edit';
  }
  async function submitNewAgent() {
    await registerAgent();
    mapPanelOpen = null;
  }
  function closeMapPanel() {
    mapPanelOpen = null;
    editingAgent = null;
  }
  async function saveAgentEdit(id) {
    try {
      const payload = { name: editName.trim(), kind: editKind, enabled: editEnabled };
      if (editKind === 'session' || editKind === 'herdr') {
        const cfg = { agent: editSessionAgent.trim() || 'pi' };
        if (editSession.trim()) cfg.session = editSession.trim();
        if (editCwd.trim()) cfg.cwd = editCwd.trim();
        payload.config = cfg;
        payload.workspace = editCwd.trim();
        payload.session_key = editSession.trim();
      }
      await api('/agents/' + id, { method: 'PATCH', body: JSON.stringify(payload) });
      editingAgent = null;
      mapPanelOpen = null;
      await Promise.all([loadAgents(), loadLinks(), loadModels()]);
    } catch (e) { alert(e.message); }
  }
  async function deleteAgent(id) {
    if (!confirm('删除 Agent ' + id + '？')) return;
    try {
      await api('/agents/' + id, { method: 'DELETE' });
      if (editingAgent === id) editingAgent = null;
      await Promise.all([loadAgents(), loadLinks(), loadModels()]);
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
      await Promise.all([loadChat(true), loadSessions()]);
    } catch (e) {
      chatTasks = [...chatTasks, { id: 'err-' + Date.now(), prompt: text, status: 'failed', error: e.message, agent_id: chatAgent, created_at: new Date().toISOString(), client_error: true }];
      lastChatSig = '';
    } finally {
      sending = false;
      if (tab === 'chat' && chatInputEl) chatInputEl.focus();
    }
  }

  async function stopChatTask() {
    const t = chatActive;
    if (!t || stopping) return;
    stopping = true;
    try {
      await api('/tasks/' + t.id + '/cancel', { method: 'POST', body: '{}' });
      await loadChat(true);
    } catch (e) {
      alert(e.message);
    } finally {
      stopping = false;
    }
  }

  async function newSession() {
    await loadSessions();
    sessionId = uuid();
    localStorage.setItem(SESSION_KEY, sessionId);
    lastChatSig = '';
    chatTasks = [];
    chatActivity = '';
    if (chatInputEl) chatInputEl.focus();
  }

  function onChatKeydown(e) {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      sendChat();
    }
  }
  function grow(e) {
    const el = e.target;
    const prev = el.style.height;
    el.style.height = 'auto';
    const next = Math.min(el.scrollHeight, 176) + 'px';
    if (next !== prev || el.scrollHeight > 176) el.style.height = next;
  }

  function setChatAgent(id) {
    chatAgent = id;
    localStorage.setItem(AGENT_KEY, id);
  }

  async function dispatchTo(a) {
    if (!a.enabled) {
      alert('该 Agent 已停用，请先在控制台启用');
      return;
    }
    setChatAgent(a.id);
    switchTab('chat');
    await tick();
    chatInputEl?.focus();
  }

  async function createLink(from, to, label = '') {
    if (!from || !to || from === to) return;
    if (links.some((l) => l.from_agent === from && l.to_agent === to)) return;
    try {
      await api('/links', { method: 'POST', body: JSON.stringify({ from_agent: from, to_agent: to, label }) });
      await loadLinks();
      await loadStats();
    } catch (e) { alert(e.message); }
  }

  async function deleteLink(id) {
    try {
      await api('/links/' + id, { method: 'DELETE' });
      await loadLinks();
      await loadStats();
    } catch (e) { alert(e.message); }
  }

  function clamp(v, min, max) {
    return Math.max(min, Math.min(max, v));
  }

  function startDrag(e, a) {
    if (e.target.closest('button')) return;
    if (e.button !== 0) return;
    e.preventDefault();
    if (!mapEl) return;
    const rect = mapEl.getBoundingClientRect();
    const p = pos(a.id);
    const sx = e.clientX, sy = e.clientY, ox = p.x, oy = p.y;
    let moved = false;
    let target = null;
    dragFrom = a.id;
    const move = (ev) => {
      const dx = ((ev.clientX - sx) * 900) / rect.width;
      const dy = ((ev.clientY - sy) * 460) / rect.height;
      if (Math.abs(dx) + Math.abs(dy) > 3) moved = true;
      positions = { ...positions, [a.id]: { x: clamp(ox + dx, 70, 830), y: clamp(oy + dy, 55, 405) } };
      const el = document.elementFromPoint(ev.clientX, ev.clientY);
      const node = el && el.closest ? el.closest('.agent-node') : null;
      const tid = node ? node.dataset.agent : null;
      target = tid && tid !== a.id ? tid : null;
      connectTarget = target;
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      const dropTarget = target;
      connectTarget = null;
      dragFrom = null;
      if (dropTarget && dropTarget !== a.id) {
        // Dropped on another agent: snap the node back and create the link (upstream -> downstream).
        positions = { ...positions, [a.id]: { x: ox, y: oy } };
        const from = pendingFrom && pendingFrom !== a.id ? pendingFrom : a.id;
        cancelPending();
        createLink(from, dropTarget);
      } else if (moved) {
        try {
          const cur = JSON.parse(localStorage.getItem(MAP_KEY) || '{}') || {};
          cur[a.id] = positions[a.id];
          localStorage.setItem(MAP_KEY, JSON.stringify(cur));
        } catch { /* ignore */ }
      } else if (pendingFrom) {
        // Click-to-connect: a second click completes the link (or cancels when clicking the source again).
        if (pendingFrom === a.id) {
          cancelPending();
        } else {
          const from = pendingFrom;
          cancelPending();
          createLink(from, a.id);
        }
      } else {
        // Plain click: start a rubber-band dashed connection from this node.
        startPending(a.id);
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }

  function edgePoints(l) {
    const a = pos(l.from_agent);
    const b = pos(l.to_agent);
    const dx = b.x - a.x, dy = b.y - a.y;
    const d = Math.hypot(dx, dy) || 1;
    const pad = Math.min(92, d * 0.32);
    return {
      x1: a.x + (dx / d) * pad,
      y1: a.y + (dy / d) * pad,
      x2: b.x - (dx / d) * pad,
      y2: b.y - (dy / d) * pad,
      mx: (a.x + b.x) / 2,
      my: (a.y + b.y) / 2,
    };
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
  async function loadAgentContext() {
    try { agentContext = await api('/agent-context'); } catch { /* ignore */ }
  }
  async function searchMemories() {
    const q = memQuery.trim();
    if (!q) return;
    try {
      memResults = await api('/memories/search?q=' + encodeURIComponent(q));
    } catch (e) { memResults = []; }
  }

  async function mineNow() {
    if (mineBusy) return;
    mineBusy = true;
    try {
      await api('/memories/mine', { method: 'POST' });
      await loadStats();
      await loadMined();
      if (memQuery.trim()) await searchMemories();
    } catch (e) { alert(e.message); }
    finally { mineBusy = false; }
  }

  async function loadMined() {
    try { minedInsights = await api('/memories/mined'); } catch { minedInsights = []; }
  }

  async function refreshAll() {
    await Promise.all([loadHealth(), loadAgents(), loadLinks(), loadModels(), loadPlugins(), loadHostMemory(), loadSessions(), loadChat(), loadApprovals(), loadStats(), loadArtifacts(), loadAgentContext()]);
    if (tab === 'console' || tab === 'dashboard') {
      await loadTasks();
      if (tab === 'console' && selected) await openTask(selected);
    }
  }

  function switchTab(next) {
    if (tab === 'chat' && next !== 'chat') { cancelScrollAnim(); saveChatScroll(); }
    if (next === 'chat') chatMounted = true;
    tab = next;
    try { localStorage.setItem(TAB_KEY, next); } catch { /* ignore */ }
    if (next === 'console' || next === 'dashboard') {
      loadTasks();
      if (next === 'console' && selected) openTask(selected);
      loadLinks();
    }
    if (next === 'models') { loadModels(); loadAgents(); }
    if (next === 'memory') loadMined();
    if (next === 'dashboard') loadAgentContext();
    if (next === 'plugins') loadPlugins();
    if (next === 'chat') {
      // 显示后立刻校正当前圆点（在首帧绘制前），避免回来时高亮闪一下
      tick().then(() => updateActiveFromDom());
      loadChat().finally(() => requestAnimationFrame(() => updateActiveFromDom()));
    }
  }

  onMount(() => {
    setTimeout(() => { window.__chat = chatViewport; }, 1500);
    // 自建滚动监听（库的 onDebugInfo 不总是触发）：scroll-spy + 估算高度反馈
    let lastEstAt = 0;
    document.addEventListener('scroll', (e) => {
      const t = e.target;
      if (!(t && t.classList && t.classList.contains('chat-viewport'))) return;
      updateActiveFromDom();
      const now = Date.now();
      if (now - lastEstAt > 800) { lastEstAt = now; refreshVcEst(); }
    }, true);
    try { collapsedAgents = JSON.parse(localStorage.getItem(COLLAPSED_KEY) || '{}') || {}; } catch { collapsedAgents = {}; }
    try { chatScrollMap = JSON.parse(localStorage.getItem(CHAT_SCROLL_KEY) || '{}') || {}; } catch { chatScrollMap = {}; }
    const saved = localStorage.getItem(SESSION_KEY);
    sessionId = saved || uuid();
    if (!saved) localStorage.setItem(SESSION_KEY, sessionId);
    const savedAgent = localStorage.getItem(AGENT_KEY);
    if (savedAgent) chatAgent = savedAgent;
    const savedTab = localStorage.getItem(TAB_KEY);
    if (['chat', 'dashboard', 'models', 'plugins', 'memory', 'console'].includes(savedTab)) tab = savedTab;
    chatMounted = tab === 'chat';
    // 用户滚轮/触摸接管时立刻停止圆点跳转动画并解除圆点锁定
    window.addEventListener('wheel', () => { cancelScrollAnim(); releasePin(); }, { capture: true, passive: true });
    window.addEventListener('touchstart', () => { cancelScrollAnim(); releasePin(); }, { capture: true, passive: true });
    refreshAll();
    pluginTimer = setInterval(() => { if (document.visibilityState === 'visible') loadPlugins(); }, 10000);
    timer = setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      loadHealth();
      loadAgents();
      loadApprovals();
      if (tab === 'chat') loadChat();
      loadStats();
      loadSessions();
      loadModels();
      if (tab === 'plugins') loadPlugins();
      if (tab === 'dashboard') loadAgentContext();
      if (tab === 'dashboard') loadHostMemory();
      if (tab === 'console' || tab === 'dashboard') {
        loadTasks();
        loadArtifacts();
        if (tab === 'console' && selected) openTask(selected);
      }
    }, 1500);
  });

  onDestroy(() => {
    if (timer) clearInterval(timer);
    if (pluginTimer) clearInterval(pluginTimer);
    cancelScrollAnim();
  });
</script>

<svelte:window onpointermove={onWindowPointerMove} onkeydown={onWindowKeydown} />

<header>
  <h1>Pans Agent OS</h1>
  <div class="tabs">
    <button class:active={tab === 'chat'} onclick={() => switchTab('chat')}>对话</button>
    <button class:active={tab === 'console'} onclick={() => switchTab('console')}>
      控制台{#if pendingApprovals.length}<span class="badge">{pendingApprovals.length}</span>{/if}
    </button>
    <button class:active={tab === 'dashboard'} onclick={() => switchTab('dashboard')}>纵览</button>
    <button class:active={tab === 'models'} onclick={() => switchTab('models')}>大模型</button>
    <button class:active={tab === 'plugins'} onclick={() => switchTab('plugins')}>插件</button>
    <button class:active={tab === 'memory'} onclick={() => switchTab('memory')}>记忆</button>
  </div>
</header>

{#if chatMounted}
  <div class="chat-shell" class:chat-hidden={tab !== 'chat'}>
    <aside class="chat-sidebar">
      <div class="sidebar-head">
        <button class="new-chat-btn" onclick={() => newSessionFor()} title="给当前 Agent 新建对话">＋ 新建对话</button>
      </div>
      <div class="sidebar-scroll">
        {#each agentConversations as g (g.agent.id)}
          <div class="conv-group" style="--accent: {agentColor(g.agent.id)}">
            <div class="conv-agent" role="button" tabindex="0" aria-expanded={!collapsedAgents[g.agent.id]} onclick={() => toggleAgentCollapse(g.agent.id)} onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggleAgentCollapse(g.agent.id); } }} title="点击展开/收起对话">
              <span class="conv-chevron">{collapsedAgents[g.agent.id] ? '▸' : '▾'}</span>
              <span class="agent-icon sm kind-{g.agent.kind}">{agentIcon(g.agent.kind)}</span>
              <div class="conv-agent-info">
                <b>{g.agent.id} <span class="conv-count">({g.items.length})</span></b>
                <span class="muted">{kindLabel(g.agent.kind)}{#if g.agent.host} · 🖥 {g.agent.host}{/if}</span>
              </div>
              <span class="status-dot" class:working={g.agent.status === 'working'} class:blocked={g.agent.status === 'blocked'} class:error={g.agent.status === 'error'} title={statusLabel(g.agent)}></span>
              <button class="ghost mini" onclick={(e) => { e.stopPropagation(); newSessionFor(g.agent.id); }} title={'给 ' + g.agent.id + ' 新建对话'}>＋</button>
            </div>
            {#if !collapsedAgents[g.agent.id]}
              <div class="conv-list">
                {#if chatAgent === g.agent.id && !hiddenNew[g.agent.id] && !sessions.some((s) => s.session_id === sessionId)}
                  <div class="conv-row active">
                    <button class="conv-open" onclick={() => {}}>
                      <span class="conv-title">新对话</span>
                      <span class="conv-meta"><span class="muted">待开始</span></span>
                    </button>
                    <span class="conv-dot active" title="当前新对话"></span>
                    <button class="conv-del" onclick={(e) => { e.stopPropagation(); dismissNewConversation(g.agent.id); }} title="删除新对话">×</button>
                  </div>
                {/if}
                {#each g.items as s (s.session_id)}
                  <div class="conv-row" class:active={s.session_id === sessionId}>
                    <button class="conv-open" onclick={() => openConversation(s)} title={sessionTitle(s)}>
                      <span class="conv-title">{sessionTitle(s)}</span>
                      <span class="conv-meta"><span class="pill mini-pill">{s.task_count}</span><span class="muted">{fmtTime(s.last_activity)}</span></span>
                    </button>
                    <span class="conv-dot" class:active={s.session_id === sessionId} title={s.session_id === sessionId ? '当前对话' : '对话'}></span>
                    <button class="conv-del" onclick={(e) => { e.stopPropagation(); deleteConversation(s); }} title="删除对话">×</button>
                  </div>
                {/each}
                {#if g.items.length === 0 && !(chatAgent === g.agent.id && !sessions.some((s) => s.session_id === sessionId))}
                  <div class="conv-empty muted">暂无对话</div>
                {/if}
              </div>
            {/if}
          </div>
        {/each}
      </div>
    </aside>

    <div class="chat-view">
      <div class="chat-head">
        <span class="dispatch-label">分派给</span>
        <select class="chat-agent-select" value={chatAgent} onchange={(e) => assignChatAgent(e.currentTarget.value)} title="选择执行对话的 Agent；切换 Agent 会为它新建对话">
          {#if !enabledAgents.some((a) => a.id === chatAgent)}
            <option value={chatAgent}>{chatAgent}（当前）</option>
          {/if}
          {#each enabledAgents as a (a.id)}
            <option value={a.id}>{a.id} — {a.name} · {kindLabel(a.kind)}</option>
          {/each}
        </select>
        {#if chatAgentObj}
          <span class="agent-icon sm kind-{chatAgentObj.kind}">{agentIcon(chatAgentObj.kind)}</span>
          <span class="pill {statusClass(chatAgentObj)}">{statusLabel(chatAgentObj)}</span>
          {#if chatAgentObj.host}<span class="muted" style="font-size:11px">🖥 {chatAgentObj.host}</span>{/if}
        {/if}
        {#if chatDownstream.length}
          <span class="downstream-hint">下游 → {chatDownstream.join(' / ')}</span>
        {/if}
        <span class="muted chat-head-session">会话 {sessionId ? sessionId.slice(0, 8) : '…'}</span>
      </div>
      <div class="messages">
        {#if chatTasks.length === 0}
          <div class="empty chat-empty">当前分派给 <b>{chatAgent}</b>。从左侧选择 Agent 的已有对话，或用「新建对话」开始；发送第一条消息后对话会出现在左侧对应 Agent 下。</div>
        {:else}
          <SvelteVirtualChat
            bind:this={chatViewport}
            messages={chatTasks}
            getMessageId={(t) => t.id}
            estimatedMessageHeight={vcEst}
            containerClass="vc-container"
            viewportClass="chat-viewport"
            onDebugInfo={onChatDebug}
          >
            {#snippet renderMessage(t, i)}
              {@const vcEl = document.querySelector('.chat-viewport')}
              {@const vcAtBot = vcEl && vcEl.scrollHeight - vcEl.scrollTop - vcEl.clientHeight < 48}
              <div class={`vc-item ${vcAtBot && i === chatTasks.length - 1 ? 'vc-enter' : ''}`} data-task-index={i}>
                {@render itemBody(t, i)}
              </div>
            {/snippet}
            {#snippet itemBody(t, i)}
              <div class="msg user" id={"user-msg-" + i}>
                <div class="md-body ml-auto w-fit max-w-[82%] rounded-2xl rounded-br-md border border-gray-200 bg-gray-50 px-4 py-2.5 text-smd wrap-break-word text-gray-800 dark:border-gray-700 dark:bg-gray-800 dark:text-gray-100" onclick={handleCodeCopy}>{@html renderChatMarkdown(t.prompt)}</div>
              </div>
              {#if t.status === 'completed'}
                <div class="msg assistant">
                  <div>
                    <div class="work-dur">⏱ 工作 {fmtWork(t.created_at, t.finished_at)}</div>
                    <div class="md-body min-w-0 max-w-full wrap-break-word rounded-2xl border border-gray-100 bg-transparent bg-linear-to-br from-gray-50 px-5 py-3.5 text-gray-600 prose-pre:my-2 dark:border-gray-800 dark:from-gray-800/80 dark:text-gray-300" onclick={handleCodeCopy}>{@html renderChatMarkdown(t.result || '(空回复)')}</div>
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
                    <div class="running-line">
                      <span class="muted">{t.status}</span>
                      <span class="typing"><i></i><i></i><i></i></span>
                    </div>
                    <div class="meta">{t.agent_id} · 运行中{chatActivity ? ' · ' + chatActivity : ''}</div>
                  </div>
                </div>
              {/if}
            {/snippet}
          </SvelteVirtualChat>
        {/if}
      </div>
      {#if chatTasks.length > 0 && !chatAtBottom}
        <button type="button" class="scroll-bottom-btn" onclick={scrollToBottomSmooth} title="回到底部" aria-label="回到底部">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" class="size-4"><path d="M12 5v14"/><path d="m19 12-7 7-7-7"/></svg>
        </button>
      {/if}
      {#if chatTasks.length > 0}
        <div class="msg-rail" title="每个灰点代表一次提问，点击跳转">
          {#each chatTasks as t, i (t.id)}
            <button type="button" class={`rail-dot ${i === activeUserMsg ? 'active' : ''}`} onclick={() => scrollToUserMsg(i)} title={t.prompt.slice(0, 40)} aria-label={`第 ${i + 1} 次提问`}></button>
          {/each}
        </div>
      {/if}
      <div class="composer-wrap">
        <form
          class="relative mx-auto flex w-full max-w-[48rem] flex-col rounded-xl border bg-gray-100 transition-colors focus-within:border-gray-400 dark:border-gray-700 dark:bg-gray-800 dark:focus-within:border-gray-500"
          onsubmit={(e) => { e.preventDefault(); if (!chatActive) sendChat(); }}
        >
          <div class="flex w-full items-center">
            <textarea
              class="chat-input relative max-h-[8lh] w-full resize-none overflow-x-hidden overflow-y-auto rounded-none border-0 bg-transparent px-3 py-2.5 pr-12 text-smd leading-[22px] text-gray-900 outline-hidden placeholder:text-gray-400 focus:ring-0 focus-visible:ring-0 dark:text-gray-100"
              rows="1"
              bind:this={chatInputEl}
              bind:value={chatInput}
              oninput={grow}
              onkeydown={onChatKeydown}
              placeholder={'发送给 ' + chatAgent + '：输入消息…'}
            ></textarea>
            {#if chatActive}
              <button
                type="button"
                class="btn absolute bottom-2 right-2 size-8 self-end rounded-full border border-gray-200 bg-white p-0 text-black shadow-sm transition-none focus:ring-0 focus-visible:ring-0 sm:size-7 dark:border-transparent dark:bg-white dark:text-black"
                onclick={stopChatTask}
                disabled={stopping}
                title={stopping ? '停止中…' : '停止当前任务'}
                aria-label="停止任务"
              >
                {#if stopping}
                  <span class="pans-spin" aria-hidden="true"></span>
                {:else}
                  <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" class="size-3.5"><rect x="6" y="6" width="12" height="12" rx="2"/></svg>
                {/if}
              </button>
            {:else}
              <button
                type="submit"
                class="btn absolute bottom-2 right-2 size-8 self-end rounded-full border p-0 shadow transition-none focus:ring-0 focus-visible:ring-0 sm:size-7 {chatInput.trim() && !sending ? 'border-transparent bg-black! text-white! dark:bg-white! dark:text-black!' : 'border-gray-200 bg-white text-black shadow-sm dark:border-transparent dark:bg-gray-600 dark:text-white'}"
                disabled={sending || !chatInput.trim()}
                title={sending ? '发送中…' : '发送'}
                aria-label="发送消息"
              >
                {#if sending}
                  <span class="pans-spin" aria-hidden="true"></span>
                {:else}
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" class="size-4"><path d="m5 12 7-7 7 7"/><path d="M12 19V5"/></svg>
                {/if}
              </button>
            {/if}
          </div>
        </form>
        <div class="hint session-row">
          <span class="hint-tail">Enter 发送, Shift+Enter 换行 · 发送给 <b>{chatAgent}</b></span>
        </div>
      </div>
    </div>
  </div>
{/if}
{#if tab === 'dashboard'}
  <div class="console-view">
    <div class="dash">
      <section>
        <div class="row" style="justify-content:space-between;flex-wrap:wrap">
          <h2>纵览 <span class="muted map-sub">· 主机内存实时监控 · 全指标可视化</span></h2>
          <span class="muted" style="font-size:11px">每 3 秒采样 · 保留最近 15 分钟 · 刷新 {hostMem?.sampled_at ? fmtClock(hostMem.sampled_at) : '…'}</span>
        </div>
        <div class="mem-grid">
          {#each hostMem.hosts || [] as host (host.name)}
            {@const sp = sparkPaths(host)}
            {@const C = 2 * Math.PI * 40}
            {@const dashLen = Math.max(0, Math.min(100, host.used_percent || 0)) / 100 * C}
            <div class="mem-card">
              <div class="mem-head">
                <div class="row" style="gap:7px">
                  <b>🖥 {host.name}</b>
                  <span class="pill {host.online ? 'status-idle' : 'status-error'}">{host.online ? 'online' : 'offline'}</span>
                  {#if host.target}<span class="muted" style="font-size:11px">{host.target}</span>{/if}
                </div>
                <span class="muted" style="font-size:11px">{host.updated_at ? fmtClock(host.updated_at) : '—'}</span>
              </div>
              {#if host.online}
                <div class="mem-body">
                  <svg class="mem-ring" viewBox="0 0 100 100" width="112" height="112">
                    <circle cx="50" cy="50" r="40" fill="none" stroke="#1c2a38" stroke-width="9" />
                    <circle cx="50" cy="50" r="40" fill="none" stroke={memColor(host.used_percent)} stroke-width="9"
                      stroke-linecap="round" stroke-dasharray={`${dashLen.toFixed(2)} ${C.toFixed(2)}`} transform="rotate(-90 50 50)" />
                    <text x="50" y="47" text-anchor="middle" fill="#e6edf3" font-size="17" font-weight="700">{(host.used_percent || 0).toFixed(1)}%</text>
                    <text x="50" y="63" text-anchor="middle" fill="#8b949e" font-size="8">内存占用</text>
                  </svg>
                  <div class="mem-spark">
                    <div class="row" style="justify-content:space-between;font-size:11px">
                      <span><b style="color:{memColor(host.used_percent)}">{fmtBytes(host.used_bytes)}</b> <span class="muted">/ {fmtBytes(host.total_bytes)}</span></span>
                      <span class="muted">可用 {fmtBytes(host.available_bytes)}</span>
                    </div>
                    <svg viewBox="0 0 320 92" preserveAspectRatio="none" class="spark-svg">
                      <defs>
                        <linearGradient id={'memgrad-' + host.name.replace(/[^a-zA-Z0-9]/g, '-')} x1="0" x2="0" y1="0" y2="1">
                          <stop offset="0%" stop-color={memColor(host.used_percent)} stop-opacity="0.35" />
                          <stop offset="100%" stop-color={memColor(host.used_percent)} stop-opacity="0.02" />
                        </linearGradient>
                      </defs>
                      <line x1="0" y1="23" x2="320" y2="23" stroke="#1c2733" stroke-width="0.6" />
                      <line x1="0" y1="46" x2="320" y2="46" stroke="#1c2733" stroke-width="0.6" />
                      <line x1="0" y1="69" x2="320" y2="69" stroke="#1c2733" stroke-width="0.6" />
                      {#if sp.area}<path d={sp.area} fill={'url(#memgrad-' + host.name.replace(/[^a-zA-Z0-9]/g, '-') + ')'} />{/if}
                      {#if sp.line}<path d={sp.line} fill="none" stroke={memColor(host.used_percent)} stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" />{/if}
                    </svg>
                    <div class="row" style="justify-content:space-between;font-size:10px;color:#8b949e">
                      <span>{(host.history || []).length > 0 ? fmtClock(host.history[0].t) : ''}</span>
                      <span>峰值 {(host.history || []).reduce((m, p) => Math.max(m, Number(p.used_percent || 0)), 0).toFixed(1)}%</span>
                      <span>现在 {fmtClock(host.updated_at)}</span>
                    </div>
                    {#if host.swap_total_bytes > 0}
                      <div class="row" style="margin-top:4px;font-size:10px;gap:6px">
                        <span class="muted">Swap</span>
                        <div class="hbar-track" style="flex:1"><div class="hbar-fill" style="width:{Math.min(100, host.swap_total_bytes ? host.swap_used_bytes / host.swap_total_bytes * 100 : 0)}%;background:#a371f7"></div></div>
                        <span class="muted">{fmtBytes(host.swap_used_bytes)} / {fmtBytes(host.swap_total_bytes)}</span>
                      </div>
                    {/if}
                  </div>
                </div>
              {:else}
                <div class="mem-offline">
                  <svg viewBox="0 0 100 100" width="90" height="90">
                    <circle cx="50" cy="50" r="40" fill="none" stroke="#2a1215" stroke-width="9" />
                    <text x="50" y="56" text-anchor="middle" fill="#f85149" font-size="22">!</text>
                  </svg>
                  <div class="muted" style="font-size:11px">离线：{host.error || '无法采样'}</div>
                </div>
              {/if}
            </div>
          {/each}
        </div>
      </section>

      <div class="chart-grid">
        <section class="chart-card">
          <h2>任务状态分布</h2>
          {#if taskDonut.length === 0}
            <span class="muted">暂无任务数据</span>
          {:else}
            <div class="chart-row">
              <svg viewBox="0 0 120 120" class="chart-donut">
                <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
                {#each taskDonut as seg, i (seg.label + i)}
                  <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
                {/each}
                <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{taskDonut.reduce((s, x) => s + x.value, 0)}</text>
                <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">任务</text>
              </svg>
              <div class="chart-legend">
                {#each taskDonut as seg (seg.label)}
                  <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
                {/each}
              </div>
            </div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>Agent 状态分布</h2>
          <div class="chart-row">
            <svg viewBox="0 0 120 120" class="chart-donut">
              <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
              {#each agentDonut as seg, i (seg.label + i)}
                <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
              {/each}
              <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{agents.length}</text>
              <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">Agent</text>
            </svg>
            <div class="chart-legend">
              {#each agentDonut as seg (seg.label)}
                <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
              {/each}
            </div>
          </div>
          <div class="agent-dots">
            {#each agents as a (a.id)}
              <button class="agent-dot" onclick={() => dispatchTo(a)} title={a.name + ' · ' + kindLabel(a.kind) + ' · ' + statusLabel(a)}>
                <span class="agent-dot-ring" style="border-color:{a.status === 'working' ? '#58a6ff' : a.status === 'blocked' ? '#d29922' : a.status === 'error' ? '#f85149' : '#3fb950'}">{agentIcon(a.kind)}</span>
                <span class="agent-dot-name">{a.id}</span>
                <span class="agent-dot-bar"><span style="width:{a.status === 'working' ? 100 : a.status === 'blocked' ? 65 : a.status === 'error' ? 100 : 25}%;background:{a.status === 'working' ? '#58a6ff' : a.status === 'blocked' ? '#d29922' : a.status === 'error' ? '#f85149' : '#3fb950'}"></span></span>
              </button>
            {/each}
          </div>
        </section>

        <section class="chart-card">
          <h2>关键指标</h2>
          <div class="bars">
            {#each metricBars as b (b.label)}
              <div class="bar-row">
                <span class="bar-label">{b.label}</span>
                <div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / metricMax * 100).toFixed(1)}%;background:{b.color}"></div></div>
                <b class="bar-val">{b.value}</b>
              </div>
            {/each}
          </div>
        </section>

          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>上下文极限 &amp; 压缩节奏</h2>
              <button class="ghost mini" onclick={loadAgentContext}>刷新</button>
            </div>
            {#if !agentContext || (agentContext.agents || []).length === 0}
              <span class="muted">暂无 Agent 上下文数据</span>
            {:else}
              {@const ctxWarnings = (agentContext.agents || []).filter((a) => a.status !== 'ok')}
              {#if ctxWarnings.length}
                <div class="ctx-warn">
                  {#each ctxWarnings as w (w.agent_id)}
                    <div class="ctx-warn-item {w.status}">{w.name}：上下文已用 {w.usage_pct}%，约剩 {w.turns_left} 轮，建议压缩或新开会话</div>
                  {/each}
                </div>
              {/if}
              <div class="bars">
                {#each agentContext.agents as a, i (a.agent_id)}
                  <div class="bar-row">
                    <span class="bar-label" title={a.model || '默认模型'}>{a.name}</span>
                    <div class="hbar-track">
                      <div class="hbar-fill" style="width:{Math.min(100, a.usage_pct)}%;background:{a.status === 'critical' ? '#f85149' : a.status === 'warn' ? '#d29922' : CHART_COLORS[i % CHART_COLORS.length]}"></div>
                    </div>
                    <b class="bar-val" title={"上限 " + fmtCtx(a.context_limit)}>{a.usage_pct}%</b>
                  </div>
                {/each}
              </div>
              <div class="chart-legend" style="margin-top:8px">
                {#each agentContext.agents as a (a.agent_id)}
                  <div class="legend-row"><span class="legend-dot" style="background:{a.status === 'critical' ? '#f85149' : a.status === 'warn' ? '#d29922' : '#3fb950'}"></span><span class="legend-label" title={a.model || '默认模型'}>{a.name}</span><span class="legend-val">{fmtCtx(a.used_tokens)} / {fmtCtx(a.context_limit)} · {a.messages} 条 · 约剩 {a.turns_left} 轮</span></div>
                {/each}
              </div>
            {/if}
          </section>
        <section class="chart-card">
          <h2>模型服务</h2>
          <div class="chart-row">
            <svg viewBox="0 0 120 120" class="chart-donut">
              <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
              {#each modelDonut as seg, i (seg.label + i)}
                <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
              {/each}
              <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{modelSummary.models}</text>
              <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">模型</text>
            </svg>
            <div class="chart-legend">
              <div class="legend-row"><span class="legend-dot" style="background:#58a6ff"></span><span class="legend-label">端点数</span><span class="legend-val">{modelSummary.endpoints}</span></div>
              <div class="legend-row"><span class="legend-dot" style="background:#3fb950"></span><span class="legend-label">在线</span><span class="legend-val">{modelSummary.online}</span></div>
              <div class="legend-row"><span class="legend-dot" style="background:#f85149"></span><span class="legend-label">正在调用</span><span class="legend-val">{modelSummary.active}</span></div>
            </div>
          </div>
          <div class="bars" style="margin-top:8px">
            {#each [{label:'端点',v:modelSummary.endpoints,c:'#58a6ff'},{label:'在线',v:modelSummary.online,c:'#3fb950'},{label:'模型',v:modelSummary.models,c:'#a371f7'},{label:'调用中',v:modelSummary.active,c:'#d29922'}] as m (m.label)}
              <div class="bar-row"><span class="bar-label">{m.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{Math.min(100, m.v / Math.max(1, modelSummary.endpoints + modelSummary.models) * 100)}%;background:{m.c}"></div></div><b class="bar-val">{m.v}</b></div>
            {/each}
          </div>
        </section>

        <section class="chart-card">
          <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
            <h2>Magpie 用量 &amp; Agent 接入</h2>
            <span class="pill {magpie?.online ? 'status-idle' : 'status-error'}">{magpie?.online ? '在线' : '离线'}</span>
          </div>
          {#if magpie?.online}
            <div class="chart-row">
              <div class="chart-legend" style="min-width:180px">
                <div class="legend-row"><span class="legend-dot" style="background:#58a6ff"></span><span class="legend-label">网关</span><span class="legend-val" title={magpie?.url}>{magpie?.url}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#3fb950"></span><span class="legend-label">模型</span><span class="legend-val">{magpie?.model_count || 0}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#a371f7"></span><span class="legend-label">30天调用</span><span class="legend-val">{magpie?.usage?.calls || 0}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#d29922"></span><span class="legend-label">成本</span><span class="legend-val">${Number(magpie?.usage?.cost || 0).toFixed(2)}</span></div>
              </div>
              <div class="bars" style="flex:1;min-width:240px">
                {#each magpieUsageBars as b (b.label)}
                  <div class="bar-row"><span class="bar-label">{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / magpieUsageMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
                {/each}
              </div>
            </div>
            <div class="bars" style="margin-top:8px">
              {#if (magpie?.agents || []).length === 0}
                <span class="muted">暂无 Agent 接入</span>
              {:else}
                {#each (magpie?.agents || []).slice(0, 6) as ag, i (ag.name)}
                  <div class="bar-row"><span class="bar-label" title={ag.name}>{ag.name}</span><div class="hbar-track"><div class="hbar-fill" style="width:100%;background:{CHART_COLORS[i % CHART_COLORS.length]}"></div></div><b class="bar-val magpie-model" title={ag.model}>{ag.model}</b></div>
                {/each}
              {/if}
            </div>
          {:else}
            <div class="muted" style="margin:8px 0">Magpie 未运行或地址不可达：{magpie?.url || 'http://127.0.0.1:3425'}</div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>最近任务 · 按 Agent</h2>
          {#if tasksByAgentBars.length === 0}
            <span class="muted">暂无任务数据</span>
          {:else}
            <div class="bars">
              {#each tasksByAgentBars as b (b.label)}
                <div class="bar-row"><span class="bar-label">{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / tasksByAgentMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
              {/each}
            </div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>运行健康</h2>
          <div class="health-rings">
            {#each healthRings as r (r.label)}
              <div class="health-ring-card">
                <svg viewBox="0 0 100 100" width="86" height="86">
                  <circle cx="50" cy="50" r="38" fill="none" stroke="#1c2a38" stroke-width="9" />
                  <circle cx="50" cy="50" r="38" fill="none" stroke={r.ok ? '#3fb950' : '#f85149'} stroke-width="9" stroke-dasharray={`${(r.ok ? 1 : 0.18) * 2 * Math.PI * 38} ${2 * Math.PI * 38}`} stroke-linecap="round" transform="rotate(-90 50 50)" />
                  <text x="50" y="58" text-anchor="middle" fill={r.ok ? '#3fb950' : '#f85149'} font-size="24">{r.ok ? '✓' : '✗'}</text>
                </svg>
                <span class="muted" style="font-size:11px">{r.label}</span>
                <b style="font-size:11px;color:{r.ok ? '#3fb950' : '#f85149'}">{r.ok ? '正常' : '异常'}</b>
              </div>
            {/each}
            <div class="health-ring-card">
              <svg viewBox="0 0 100 100" width="86" height="86">
                <circle cx="50" cy="50" r="38" fill="none" stroke="#1c2a38" stroke-width="9" />
                <circle cx="50" cy="50" r="38" fill="none" stroke="#d29922" stroke-width="9" stroke-dasharray={`${Math.min(100, pendingApprovals.length / Math.max(1, pendingApprovals.length + 1) * 100) / 100 * 2 * Math.PI * 38} ${2 * Math.PI * 38}`} stroke-linecap="round" transform="rotate(-90 50 50)" />
                <text x="50" y="57" text-anchor="middle" fill="#e6edf3" font-size="19" font-weight="700">{pendingApprovals.length}</text>
              </svg>
              <span class="muted" style="font-size:11px">待审批</span>
              <b style="font-size:11px">{pendingApprovals.length ? '需处理' : '无'}</b>
            </div>
          </div>
        </section>
      </div>
    </div>
  </div>
{:else if tab === 'models'}
  <div class="console-view">
    <div class="dash">
      <section>
        <div class="row" style="justify-content:space-between;flex-wrap:wrap">
          <h2>大模型适配器 <span class="muted map-sub">· 局域网模型发现 / 调用状态 / 分配到 Agent</span></h2>
          <div class="row">
            <button onclick={scanModels} disabled={modelsScanning}>{modelsScanning ? '扫描中…' : '扫描局域网'}</button>
            <button class="ghost" onclick={refreshModels}>刷新探测</button>
          </div>
        </div>
        <div class="chart-grid">
          <section class="chart-card">
            <h2>端点状态</h2>
            <div class="chart-row">
              <svg viewBox="0 0 120 120" class="chart-donut">
                <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
                {#each modelStatusDonut as seg, i (seg.label + i)}
                  <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
                {/each}
                <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{modelSummary.endpoints}</text>
                <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">端点</text>
              </svg>
              <div class="chart-legend">
                <div class="legend-row"><span class="legend-dot" style="background:#58a6ff"></span><span class="legend-label">在线</span><span class="legend-val">{modelSummary.online}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#f85149"></span><span class="legend-label">离线</span><span class="legend-val">{Math.max(0, modelSummary.endpoints - modelSummary.online)}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#a371f7"></span><span class="legend-label">现存模型</span><span class="legend-val">{modelSummary.models}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:#d29922"></span><span class="legend-label">正在调用</span><span class="legend-val">{modelSummary.active}</span></div>
              </div>
            </div>
          </section>
          <section class="chart-card">
            <h2>分配概览</h2>
            <div class="chart-row">
              <svg viewBox="0 0 120 120" class="chart-donut">
                <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
                {#each modelAssignDonut as seg, i (seg.label + i)}
                  <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
                {/each}
                <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{agents.length}</text>
                <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">Agent</text>
              </svg>
              <div class="chart-legend">
                {#each modelAssignDonut as seg (seg.label)}
                  <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
                {/each}
              </div>
            </div>
          </section>
          <section class="chart-card">
            <h2>端点延迟 (ms)</h2>
            {#if endpointLatencyBars.length === 0}
              <span class="muted">暂无端点</span>
            {:else}
              <div class="bars">
                {#each endpointLatencyBars as b (b.id)}
                  <div class="bar-row"><span class="bar-label" title={b.label}>{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / endpointLatencyMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
                {/each}
              </div>
            {/if}
          </section>
          <section class="chart-card">
            <h2>模型上下文窗口</h2>
            {#if modelCtxBars.length === 0}
              <span class="muted">暂无模型</span>
            {:else}
              <div class="bars">
                {#each modelCtxBars as b (b.key)}
                  <div class="bar-row"><span class="bar-label" title={b.label + ' @ ' + b.sub}>{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / modelCtxMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{fmtCtx(b.value)}</b></div>
                {/each}
              </div>
            {/if}
          </section>
        </div>
      </section>

      <section class="chart-card">
        <h2>正在调用（实时）</h2>
        {#if activeEndpointBars.length > 0}
          <div class="bars" style="margin-bottom:10px">
            {#each activeEndpointBars as b (b.id)}
              <div class="bar-row"><span class="bar-label" title={b.label}>{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / activeEndpointMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
            {/each}
          </div>
        {/if}
        {#if activeCalls.length === 0 && externalActive.length === 0}
          <span class="muted">当前没有模型正在被调用。</span>
        {:else}
          {#each activeCalls as c (c.task_id)}
            <div class="active-call">
              <span class="pill status-working">内核任务</span>
              <b>{c.ep.machine || c.ep.name || '未标注机器'}</b>
              <span class="muted">{c.ep.base_url}</span>
              <span>模型 <b>{c.model_name || c.ep.models?.[0]?.id || '?'}</b></span>
              <span>Agent <b>{c.agent_id}</b>{#if c.agent_host} <span class="muted">🖥 {c.agent_host}</span>{/if}</span>
              <span class="muted">{c.status} · {(c.prompt || '').replace(/\s+/g, ' ').slice(0, 50)}</span>
            </div>
          {/each}
          {#each externalActive as ep (ep.id)}
            <div class="active-call">
              <span class="pill status-blocked">服务端活跃</span>
              <b>{ep.machine || ep.name || '未标注机器'}</b>
              <span class="muted">{ep.base_url}</span>
              <span>服务端活跃请求 {ep.active_requests}（非内核 Agent 调用）</span>
            </div>
          {/each}
        {/if}
      </section>

      <section class="chart-card">
        <h2>手动添加端点</h2>
        <div class="row" style="flex-wrap:wrap;gap:6px">
          <input bind:value={newModelUrl} placeholder="http://host:port" style="flex:1;min-width:200px" />
          <input bind:value={newModelName} placeholder="名称（可选）" style="width:140px" />
          <input bind:value={newModelKey} type="password" placeholder="API Key（可选）" style="width:150px" />
          <button class="ghost" onclick={addModelEndpoint}>添加端点</button>
        </div>
        <div class="muted" style="font-size:11px;margin-top:6px">扫描范围：本机局域网 /24 + 环境变量 MODEL_SCAN_HOSTS（Tailscale/指定主机）；端口列表来自 MODEL_SCAN_PORTS。</div>
      </section>

      <section class="chart-card">
        <h2>Agent 模型分配</h2>
        <div class="model-assign-list">
          {#each agents as a (a.id)}
            <div class="model-assign-row">
              <div class="agent-icon sm kind-{a.kind}">{agentIcon(a.kind)}</div>
              <div class="model-assign-info">
                <b>{a.id}</b> <span class="muted">{a.name} · {kindLabel(a.kind)}{#if a.host} · 🖥 {a.host}{/if}</span>
                <span class="pill {statusClass(a)}">{statusLabel(a)}</span>
                {#if a.kind !== 'pi' && a.kind !== 'echo' && a.kind !== 'native'}
                  <span class="muted" style="font-size:10px">· 记录用（外部 harness 自管模型）</span>
                {/if}
              </div>
              <select class="model-select" value={agentModelValue(a)} onchange={(e) => assignModel(a.id, e.currentTarget.value)} title="分配大模型">
                <option value="">默认（不注入）</option>
                {#each modelsEndpoints as ep (ep.id)}
                  <optgroup label={(ep.name || ep.base_url) + (ep.status === 'online' ? '' : ' (离线)')}>
                    {#each ep.models || [] as m (m.id)}
                      <option value={ep.id + '|' + m.id}>{m.id}{m.context_length ? ' · ' + fmtCtx(m.context_length) : ''}</option>
                    {/each}
                  </optgroup>
                {/each}
              </select>
              {#if a.model_endpoint_id}
                <button class="ghost mini" onclick={() => assignModel(a.id, '')} title="清除分配">清除</button>
              {/if}
            </div>
          {/each}
        </div>
        <div class="muted" style="font-size:11px;margin-top:8px">`pi` 类 Agent 每次任务启动时注入所选模型（写入 pi-agent/models.json 的 pans-* provider 并传 --provider/--model）；echo 无模型；hermes / Herdr 的模型由各自 harness 配置管理，这里仅记录分配用于统计和后续编排。</div>
      </section>

      <section class="chart-card">
        <h2>局域网模型（现存 / 正在调用）</h2>
        {#if modelsEndpoints.length === 0}
          <span class="muted">还没有发现模型。点「扫描局域网」或手动添加端点。</span>
        {:else}
          <div class="chart-grid">
            {#each modelsEndpoints as ep (ep.id)}
              {@const totalActive = (ep.active_tasks || 0) + (ep.active_requests || 0)}
              {@const C = 2 * Math.PI * 40}
              <div class="mem-card" class:offline={ep.status !== 'online'}>
                <div class="mem-head">
                  <div class="row" style="gap:6px;flex-wrap:wrap">
                    {#if ep.machine}<span class="pill machine-pill">🖥 {ep.machine}</span>{/if}
                    <b>{ep.name || ep.base_url}</b>
                    <span class="pill {ep.status === 'online' ? 'status-idle' : 'status-error'}">{ep.status}</span>
                    {#if ep.latency_ms}<span class="muted" style="font-size:11px">{ep.latency_ms} ms</span>{/if}
                    <span class="pill">{ep.source}</span>
                  </div>
                  <div class="row" style="gap:5px">
                    <button class="ghost mini" onclick={() => editEndpoint(ep)}>标注机器</button>
                    <button class="ghost mini" onclick={() => deleteModelEndpoint(ep.id)}>移除</button>
                  </div>
                </div>
                <div class="row" style="gap:10px;align-items:center">
                  <svg viewBox="0 0 100 100" width="86" height="86" style="flex:0 0 auto">
                    <circle cx="50" cy="50" r="40" fill="none" stroke="#1c2a38" stroke-width="10" />
                    <circle cx="50" cy="50" r="40" fill="none" stroke={totalActive > 0 ? '#58a6ff' : '#3fb950'} stroke-width="10" stroke-linecap="round"
                      stroke-dasharray={`${Math.min(100, totalActive > 0 ? 100 : 30) / 100 * C} ${C}`} transform="rotate(-90 50 50)" />
                    <text x="50" y="50" text-anchor="middle" fill="#e6edf3" font-size="19" font-weight="700">{totalActive}</text>
                    <text x="50" y="64" text-anchor="middle" fill="#8b949e" font-size="8">正在调用</text>
                  </svg>
                  <div style="flex:1;min-width:150px">
                    <div class="muted" style="font-size:11px;word-break:break-all">{ep.base_url}</div>
                    <div class="muted" style="font-size:11px;margin-top:3px">内核任务 {ep.active_tasks || 0} · 服务端活跃 {ep.active_requests || 0}</div>
                    {#if (ep.assigned_agents || []).length}
                      <div class="muted" style="font-size:11px;margin-top:3px">已分配: {ep.assigned_agents.map((x) => x.id + (x.host ? '@' + x.host : '') + (x.status === 'working' ? ' ⚡' : '')).join('、')}</div>
                    {/if}
                  </div>
                </div>
                {#if ep.models && ep.models.length}
                  <div class="model-list" style="margin-top:8px">
                    {#each ep.models as m (m.id)}
                      <div class="model-row">
                        <b>{m.id}</b>
                        {#if m.context_length}<span class="muted">ctx {fmtCtx(m.context_length)}</span>{/if}
                        {#if modelRunning(ep, m.id)}<span class="pill status-working">正在调用</span>{/if}
                        {#each assignedForModel(ep, m.id) as ag (ag.id)}
                          <span class="pill">{ag.id}{ag.status === 'working' ? ' ⚡' : ''}</span>
                        {/each}
                        <div class="hbar-track" style="flex:1;min-width:52px"><div class="hbar-fill" style="width:{Math.min(100, m.context_length ? m.context_length / Math.max(1, modelCtxMax) * 100 : 0)}%;background:#58a6ff"></div></div>
                      </div>
                    {/each}
                  </div>
                {:else}
                  <span class="muted" style="font-size:11px">该端点未返回模型列表</span>
                {/if}
                {#if ep.last_error}<div class="muted" style="font-size:11px;color:#f88">{ep.last_error}</div>{/if}
              </div>
            {/each}
          </div>
        {/if}
      </section>
    </div>
  </div>
{:else if tab === 'plugins'}
  <div class="console-view">
    <div class="dash">
      <section>
        <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
          <h2>插件 <span class="muted map-sub">· 内置插件 · 管理 / 检查更新 / 升级核心</span></h2>
          <div class="row" style="gap:6px">
            <button class="ghost mini" onclick={loadPlugins}>刷新</button>
          </div>
        </div>
        <div class="chart-grid" style="margin-top:10px">
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Herdr <span class="muted map-sub">· 终端 Agent 舰队核心</span></h2>
              <span class="pill {herdrEntry?.enabled === false ? 'status-error' : 'status-idle'}">{herdrEntry?.enabled === false ? '已停用' : '已启用'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <svg viewBox="0 0 100 100" width="96" height="96" style="flex:0 0 auto">
                <circle cx="50" cy="50" r="40" fill="none" stroke="#1c2a38" stroke-width="10" />
                <circle cx="50" cy="50" r="40" fill="none" stroke={herdrColor} stroke-width="10" stroke-linecap="round"
                  stroke-dasharray={`${herdrRingPct}% ${2 * Math.PI * 40}`} transform="rotate(-90 50 50)" />
                <text x="50" y="47" text-anchor="middle" fill="#e6edf3" font-size="14" font-weight="700">{herdr?.core_version || 'N/A'}</text>
                <text x="50" y="62" text-anchor="middle" fill="#8b949e" font-size="8">核心版本</text>
              </svg>
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:#58a6ff"></span><span class="legend-label">类型</span><span class="legend-val">{herdrEntry?.manifest?.kind || 'terminal-agent-core'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:#3fb950"></span><span class="legend-label">上游</span><span class="legend-val">{herdrEntry?.manifest?.upstream || 'herdrdev/herdr'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:#d29922"></span><span class="legend-label">最新版本</span><span class="legend-val">{herdr?.latest_version || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{herdrColor}"></span><span class="legend-label">状态</span><span class="legend-val">{herdr?.update_available ? '可更新' : herdr?.core_installed ? '正常' : '未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:11px;margin-top:6px;word-break:break-all">核心路径：{herdr?.core_bin || '—'}{#if herdr?.checked_at} · 检查于 {fmtClock(Date.parse(herdr.checked_at))}{/if}</div>
                {#if herdr?.last_error}<div class="muted" style="font-size:11px;color:#f88">· {herdr.last_error}</div>{/if}
                {#if pluginMsg.herdr}<div class="muted" style="font-size:11px;color:#7ee787">· {pluginMsg.herdr}</div>{/if}
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('herdr')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('herdr')} disabled={pluginBusy}>升级核心</button>
              <button class="ghost mini" onclick={() => togglePlugin('herdr', herdrEntry?.enabled === false)} disabled={pluginBusy}>{herdrEntry?.enabled === false ? '启用' : '停用'}</button>
            </div>
          </section>
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Magpie <span class="muted map-sub">· 本地模型网关</span></h2>
              <span class="pill {magpieEntry?.enabled === false ? 'status-error' : (magpie?.online ? 'status-idle' : 'status-error')}">{magpieEntry?.enabled === false ? '已停用' : magpie?.online ? '在线' : '离线'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <svg viewBox="0 0 100 100" width="96" height="96" style="flex:0 0 auto">
                <circle cx="50" cy="50" r="40" fill="none" stroke="#1c2a38" stroke-width="10" />
                <circle cx="50" cy="50" r="40" fill="none" stroke={magpieColor} stroke-width="10" stroke-linecap="round"
                  stroke-dasharray={`${magpieRingPct}% ${2 * Math.PI * 40}`} transform="rotate(-90 50 50)" />
                <text x="50" y="47" text-anchor="middle" fill="#e6edf3" font-size="13" font-weight="700">{magpie?.cli_version || 'N/A'}</text>
                <text x="50" y="62" text-anchor="middle" fill="#8b949e" font-size="8">CLI 版本</text>
              </svg>
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:#58a6ff"></span><span class="legend-label">网关</span><span class="legend-val" title={magpie?.url}>{magpie?.url || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:#3fb950"></span><span class="legend-label">模型数</span><span class="legend-val">{magpie?.model_count || 0}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:#d29922"></span><span class="legend-label">最新版本</span><span class="legend-val">{magpie?.latest_version || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{magpieColor}"></span><span class="legend-label">状态</span><span class="legend-val">{magpie?.update_available ? '可更新' : magpie?.online ? '正常' : '离线'}</span></div>
                </div>
                <div class="muted" style="font-size:11px;margin-top:6px;word-break:break-all">CLI：{magpie?.cli_bin || 'magpie'}{#if magpie?.checked_at} · 检查于 {fmtClock(Date.parse(magpie.checked_at))}{/if}</div>
                {#if magpie?.last_error}<div class="muted" style="font-size:11px;color:#f88">· {magpie.last_error}</div>{/if}
                {#if pluginMsg.magpie}<div class="muted" style="font-size:11px;color:#7ee787">· {pluginMsg.magpie}</div>{/if}
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('magpie')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('magpie')} disabled={pluginBusy}>升级核心</button>
              <button class="ghost mini" onclick={() => togglePlugin('magpie', magpieEntry?.enabled === false)} disabled={pluginBusy}>{magpieEntry?.enabled === false ? '启用' : '停用'}</button>
              {#if magpie?.online}
                <button class="ghost mini" onclick={addMagpieEndpoint}>加入模型列表</button>
                <button class="ghost mini" onclick={assignPiMagpie}>pi 切到 Magpie</button>
              {/if}
            </div>
          </section>
        </div>
      </section>
    </div>
  </div>
{:else if tab === 'memory'}
  <div class="console-view">
    <div class="dash">
      <section>
        <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
          <h2>记忆 <span class="muted map-sub">· 本地 PostgreSQL · pgvector 语义检索 / 全文检索回退</span></h2>
          <div class="row" style="gap:6px;flex-wrap:wrap">
            <span class="pill status-idle">共 {Number(stats?.memories || 0)} 条</span>
            <span class="pill">已向量化 {Number(stats?.memories_embedded || 0)}</span>
            <span class="pill">类型 {Object.keys(stats?.memory_types || {}).length}</span>
          </div>
        </div>
        <div class="chart-grid" style="margin-top:10px">
          <section class="chart-card mem-types-card">
            <h2>记忆类型分布</h2>
            {#if Object.keys(stats?.memory_types || {}).length === 0}
              <span class="muted">还没有记忆</span>
            {:else}
              {@const typeEntries = Object.entries(stats?.memory_types || {})}
              {@const typeMax = Math.max(1, ...typeEntries.map(([, c]) => Number(c)))}
              <div class="bars">
                {#each typeEntries as [name, c], i}
                  <div class="bar-row">
                    <span class="bar-label">{name}</span>
                    <div class="hbar-track"><div class="hbar-fill" style="width:{Number(c) / typeMax * 100}%;background:{CHART_COLORS[i % CHART_COLORS.length]}"></div></div>
                    <b class="bar-val">{c}</b>
                  </div>
                {/each}
              </div>
            {/if}
          </section>
          <section class="chart-card mem-search-card">
            <h2>检索记忆</h2>
            <div class="mem-search-row">
              <span class="mem-search-icon">⌕</span>
              <input bind:value={memQuery} placeholder="输入关键词或语义问题…" onkeydown={(e) => e.key === 'Enter' && searchMemories()} />
              <button onclick={searchMemories}>搜索</button>
            </div>
            <div class="mem-results">
              {#if !memQuery.trim()}
                <div class="mem-empty">输入后搜索。优先 pgvector 语义相似度，其次 PostgreSQL 全文检索，最后模糊匹配。</div>
              {:else if memResults.length === 0}
                <div class="mem-empty">没有匹配的记忆。</div>
              {:else}
                <SvelteVirtualList
                  items={memResults}
                  itemKey={(m, i) => String(m.id || i)}
                  defaultEstimatedItemHeight={84}
                  containerClass="mem-vlist"
                  id="mem-results"
                >
                  {#snippet renderItem(m, i)}
                    <div class="mem-item">
                      <div class="mem-item-head">
                        <span class="pill mem-type-{m.memory_type || 'note'}">{m.memory_type || 'note'}</span>
                        {#if m.similarity}
                          <div class="mem-sim"><div class="mem-sim-fill" style="width:{Number(m.similarity) * 100}%"></div></div>
                          <span class="muted" style="font-size:11px">{(Number(m.similarity) * 100).toFixed(1)}%</span>
                        {/if}
                        {#if m.created_at}<span class="muted mem-time">{fmtTime(m.created_at)}</span>{/if}
                      </div>
                      <div class="mem-content"><SvelteMarkdown source={m.content} /></div>
                    </div>
                  {/snippet}
                </SvelteVirtualList>
              {/if}
            </div>
          </section>
          <section class="chart-card mem-backend-card">
            <h2>记忆后端</h2>
            <div class="mem-backend-grid">
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#a371f7"></span><div><b>存储</b><span>Postgres · pans_memories</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#58a6ff"></span><div><b>向量</b><span>pgvector</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#3fb950"></span><div><b>Embedding</b><span>qwen3-embedding-0.6b</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#d29922"></span><div><b>接口</b><span>/pans/api/memories</span></div></div>
            </div>
            <div class="muted" style="font-size:11px;margin-top:8px">MCP 侧也提供 memory_write / memory_search / memory_recall，Agent 任务里可读写同一份记忆。</div>
          </section>
          <section class="chart-card mem-ingest-card">
            <div class="row" style="justify-content:space-between;align-items:center">
              <h2>自动摄取 · 挖掘</h2>
              <button class="ghost mini" onclick={mineNow} disabled={mineBusy}>{mineBusy ? '挖掘中…' : '立即挖掘'}</button>
            </div>
            <div class="mem-backend-grid">
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#58a6ff"></span><div><b>对话块</b><span>{Number(stats?.conversation_chunks || 0)}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#a371f7"></span><div><b>挖掘洞察</b><span>{Number(stats?.mined_memories || 0)}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#3fb950"></span><div><b>最近摄取</b><span>{stats?.ingest_last_at ? fmtTime(stats.ingest_last_at) : '—'}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:#d29922"></span><div><b>最近挖掘</b><span>{stats?.last_mine_at ? fmtTime(stats.last_mine_at) : '—'}</span></div></div>
            </div>
            <div class="muted" style="font-size:11px;margin-top:8px">所有 Agent 对话自动倒入向量库并挖掘偏好 / 习惯 / 关键信息；上下文超限时自动从记忆库回捞恢复。</div>
          </section>
          <section class="chart-card mem-analysis-card">
            <div class="row" style="justify-content:space-between;align-items:center">
              <h2>对话挖掘分析</h2>
              <span class="muted" style="font-size:11px">{minedInsights.length} 条洞察</span>
            </div>
            {#if minedInsights.length === 0}
              <span class="muted">暂无挖掘洞察。对话摄取后每 5 分钟自动提取偏好 / 习惯 / 关键信息。</span>
            {:else}
              <div class="mem-analysis-list">
                {#each minedInsights as m (m.id)}
                  <div class="mem-item">
                    <div class="mem-item-head">
                      <span class="pill mem-type-{m.memory_type}">{m.memory_type}</span>
                      {#if m.source_agent_id}<span class="muted" style="font-size:11px">{m.source_agent_id}</span>{/if}
                      {#if m.created_at}<span class="muted mem-time">{fmtTime(m.created_at)}</span>{/if}
                    </div>
                    <div class="mem-content"><SvelteMarkdown source={m.content} /></div>
                  </div>
                {/each}
              </div>
            {/if}
          </section>
          <section class="chart-card mem-limits-card">
            <h2>对话极限反推</h2>
            {#if !(agentContext?.agents || []).length}
              <span class="muted">暂无 Agent 上下文数据</span>
            {:else}
              <div class="bars">
                {#each agentContext.agents as a (a.agent_id)}
                  <div class="bar-row">
                    <span class="bar-label">{a.name || a.agent_id}</span>
                    <div class="hbar-track"><div class="hbar-fill" style="width:{Math.min(100, Number(a.usage_pct) || 0)}%;background:{a.overflow_observed ? '#f85149' : '#58a6ff'}"></div></div>
                    <b class="bar-val">{a.turns_to_limit ?? '—'} 轮{a.overflow_observed ? ' · 曾超限' : ''}</b>
                  </div>
                {/each}
              </div>
              <div class="muted" style="font-size:11px;margin-top:8px">turns_to_limit = 80% 上下文极限 ÷ 平均每轮 tokens；观测到超限时 effective_limit 收紧为峰值会话 × 1.25。</div>
            {/if}
          </section>
        </div>
      </section>
    </div>
  </div>
{:else if tab === 'console'}
  <div class="console-view">
    <section class="map-card">
      <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
        <h2>Agent 协调地图 <span class="muted map-sub">· 点击节点拉出虚线再点目标 Agent，或拖节点到目标上连线；点击连线取消；拖到空白处调整布局</span></h2>
        <button class="ghost mini" onclick={openMapAdd} title="在地图中新增 Agent">＋ 新增 Agent</button>
      </div>
      {#if mapPanelOpen}
        <div class="map-agent-panel">
          {#if mapPanelOpen === 'add'}
            <div class="muted" style="font-size:11px;margin-bottom:6px">新增 Agent</div>
            <div class="row" style="flex-wrap:wrap;gap:6px">
              <input bind:value={newAgentId} placeholder="id（小写）" style="width:90px" />
              <input bind:value={newAgentName} placeholder="名称" style="flex:1;min-width:110px" />
              <select bind:value={newAgentKind}>
                <option value="echo">测试回声 (echo)</option>
                <option value="hermes">Hermes Agent</option>
                <option value="pi">Pi（直接任务）</option>
                <option value="session">Herdr（终端 Agent）</option>
              </select>
              <button onclick={submitNewAgent}>添加</button>
              <button class="ghost" onclick={closeMapPanel}>取消</button>
            </div>
            {#if newAgentKind === 'session' || newAgentKind === 'herdr'}
              <div class="row" style="margin-top:6px;flex-wrap:wrap;gap:6px">
                <input bind:value={newHerdrAgent} list="harness-list" placeholder="终端 Agent（pi/codex/claude）" style="width:200px" />
                <input bind:value={newHerdrSession} placeholder="session（可选）" style="width:110px" />
                <input bind:value={newHerdrCwd} placeholder="工作目录 cwd（可选）" style="flex:1;min-width:130px" />
              </div>
            {/if}
            <datalist id="harness-list"><option value="pi"></option><option value="codex"></option><option value="claude"></option></datalist>
          {:else if mapPanelOpen === 'edit'}
            {@const ea = (agents || []).find((a) => a.id === editingAgent)}
            {#if ea}
              <div class="muted" style="font-size:11px;margin-bottom:6px">编辑 Agent <b>{ea.id}</b></div>
              <div class="row" style="flex-wrap:wrap;gap:6px">
                <input value={ea.id} disabled style="width:90px" title="id 不可改" />
                <input bind:value={editName} placeholder="名称" style="flex:1;min-width:110px" />
                <select bind:value={editKind}>
                  <option value="echo">测试回声 (echo)</option>
                  <option value="hermes">Hermes Agent</option>
                  <option value="pi">Pi（直接任务）</option>
                  <option value="session">Herdr（终端 Agent）</option>
                </select>
                <label class="muted" style="font-size:11px"><input type="checkbox" bind:checked={editEnabled} /> 启用</label>
              </div>
              {#if editKind === 'session' || editKind === 'herdr'}
                <div class="row" style="margin-top:6px;flex-wrap:wrap;gap:6px">
                  <input bind:value={editSessionAgent} list="harness-list" placeholder="终端 Agent（pi/codex/claude）" style="width:200px" />
                  <input bind:value={editSession} placeholder="session（可选）" style="width:110px" />
                  <input bind:value={editCwd} placeholder="工作目录 cwd（可选）" style="flex:1;min-width:130px" />
                </div>
              {/if}
              <div class="row" style="margin-top:8px;gap:6px">
                <button onclick={() => saveAgentEdit(ea.id)}>保存</button>
                <button class="ghost" onclick={closeMapPanel}>取消</button>
              </div>
              <datalist id="harness-list"><option value="pi"></option><option value="codex"></option><option value="claude"></option></datalist>
            {/if}
          {/if}
        </div>
      {/if}
      {#if pendingFrom}
        <div class="connect-banner">
          连线中：<b>{pendingFrom}</b>{#if connectTarget} → <b>{connectTarget}</b>{/if} · 点击目标 Agent 完成，点击空白或按 Esc 取消
        </div>
      {:else if dragFrom && connectTarget}
        <div class="connect-banner">
          松开建立连线：<b>{dragFrom}</b> → <b>{connectTarget}</b>
        </div>
      {/if}
      <div class="agent-map" class:wiring={!!pendingFrom} bind:this={mapEl}
        onpointerdown={(e) => { if (pendingFrom && !e.target.closest('.agent-node') && !e.target.closest('.edge-hit')) cancelPending(); }}>
        <svg class="edges" viewBox="0 0 900 460" preserveAspectRatio="none" aria-hidden="true">
          <defs>
            <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
              <path d="M 0 0 L 10 5 L 0 10 z" fill="#4b8fd6" />
            </marker>
          </defs>
          {#if pendingFrom && pendingCursor}
            {@const sp = portPos(pendingFrom, 'out')}
            <line class="edge-preview" x1={sp.x} y1={sp.y} x2={pendingCursor.x} y2={pendingCursor.y} marker-end="url(#arrow)" vector-effect="non-scaling-stroke" />
          {/if}
          {#each links as l (l.id)}
            {#if positions[l.from_agent] && positions[l.to_agent]}
              {@const g = edgePoints(l)}
              <g class="edge-group">
                <line x1={g.x1} y1={g.y1} x2={g.x2} y2={g.y2} stroke="#3f74ad" stroke-width="2" vector-effect="non-scaling-stroke" marker-end="url(#arrow)"
                  class={statusOf(l.from_agent) === 'working' ? 'edge flowing' : (statusOf(l.from_agent) === 'blocked' ? 'edge blocked' : 'edge')} />
                <line class="edge-hit" x1={g.x1} y1={g.y1} x2={g.x2} y2={g.y2}
                  onclick={(e) => { e.stopPropagation(); deleteLink(l.id); }}
                  onpointerdown={(e) => e.stopPropagation()}>
                  <title>点击取消连线 {l.from_agent} → {l.to_agent}</title>
                </line>
                {#if l.label}
                  <text x={g.mx} y={g.my - 6} text-anchor="middle" fill="#8fb3d9" font-size="12">{l.label}</text>
                {/if}
              </g>
            {/if}
          {/each}
        </svg>
        {#each agents as a (a.id)}
          {@const p = pos(a.id)}
          <div
            class="agent-node"
            class:disabled={!a.enabled}
            class:dragging={dragFrom === a.id}
            class:connecting={pendingFrom === a.id}
            class:connect-target={connectTarget === a.id}
            class:working={a.enabled && a.status === 'working'}
            class:blocked={a.enabled && a.status === 'blocked'}
            data-agent={a.id}
            style="left:{p.x / 9}%; top:{p.y / 4.6}%"
            onpointerdown={(e) => startDrag(e, a)}
            title="拖动节点调整位置；拖到另一个 Agent 上即可连线"
          >
            <span class="port port-in" title="输入端口"></span>
            <div class="agent-icon kind-{a.kind}">{agentIcon(a.kind)}</div>
            <span class="port port-out" title="输出端口（点击或拖动连线）"></span>
            <div class="agent-meta">
              <b>{a.id}</b>
              <div class="muted node-sub">{a.name}</div>
              <div class="node-pills">
                <span class="pill">{kindLabel(a.kind)}</span>
                <span class="pill {statusClass(a)}">{statusLabel(a)}</span>
              </div>
              {#if a.host}<div class="node-ws muted" title={'所在机器: ' + a.host}>🖥 {a.host}</div>{/if}
              <div class="node-ws muted" title="该 Agent 的对话数（对应对话左侧）">💬 对话 {conversationCounts[a.id] || 0}</div>
              {#if a.workspace}<div class="node-ws muted" title={a.workspace}>{a.workspace.split('/').pop() || a.workspace}</div>{/if}
              {#if a.model_name}<div class="node-ws muted" title={'已分配模型: ' + a.model_name}>模型 {a.model_name}</div>{/if}
              <div class="agent-actions">
                <button class="mini" onclick={(e) => { e.stopPropagation(); dispatchTo(a); }} title="在对话中派任务">派任务</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); openMapEdit(a); }} title="编辑 Agent">编辑</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); toggleAgent(a.id, !a.enabled); }} title={a.enabled ? '停用' : '启用'}>{a.enabled ? '停' : '启'}</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); deleteAgent(a.id); }} title="删除 Agent">删</button>
              </div>
            </div>
          </div>
        {/each}
      </div>
      <div class="link-bar">
        {#if links.length === 0}
          <span class="muted">还没有连线。点击 Agent 节点（或左右小圆点）拉出虚线，再点目标 Agent 完成连线；也可把节点直接拖到目标 Agent 上连线（方向：上游 → 下游）；点击连线可取消；拖到空白处调整位置。</span>
        {:else}
          {#each links as l (l.id)}
            <span class="link-chip">
              <b>{l.from_agent}</b> → <b>{l.to_agent}</b>{#if l.label} <span class="muted">({l.label})</span>{/if}
              <button class="x" title="删除连线" onclick={() => deleteLink(l.id)}>×</button>
            </span>
          {/each}
        {/if}
      </div>
    </section>

      <div class="chart-grid">
        <section class="chart-card">
          <h2>Agent 状态分布</h2>
          <div class="chart-row">
            <svg viewBox="0 0 120 120" class="chart-donut">
              <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
              {#each agentDonut as seg, i (seg.label + i)}
                <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
              {/each}
              <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{agents.length}</text>
              <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">Agent</text>
            </svg>
            <div class="chart-legend">
              {#each agentDonut as seg (seg.label)}
                <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
              {/each}
            </div>
          </div>
          <div class="agent-dots">
            {#each agents as a (a.id)}
              <button class="agent-dot" onclick={() => dispatchTo(a)} title={a.name + ' · ' + kindLabel(a.kind) + ' · ' + statusLabel(a)}>
                <span class="agent-dot-ring" style="border-color:{a.status === 'working' ? '#58a6ff' : a.status === 'blocked' ? '#d29922' : a.status === 'error' ? '#f85149' : '#3fb950'}">{agentIcon(a.kind)}</span>
                <span class="agent-dot-name">{a.id}</span>
                <span class="agent-dot-bar"><span style="width:{a.status === 'working' ? 100 : a.status === 'blocked' ? 65 : a.status === 'error' ? 100 : 25}%;background:{a.status === 'working' ? '#58a6ff' : a.status === 'blocked' ? '#d29922' : a.status === 'error' ? '#f85149' : '#3fb950'}"></span></span>
              </button>
            {/each}
          </div>
        </section>

        <section class="chart-card">
          <h2>任务状态分布</h2>
          {#if taskDonut.length === 0}
            <span class="muted">暂无任务数据</span>
          {:else}
            <div class="chart-row">
              <svg viewBox="0 0 120 120" class="chart-donut">
                <circle cx="60" cy="60" r="44" fill="none" stroke="#1c2a38" stroke-width="14" />
                {#each taskDonut as seg, i (seg.label + i)}
                  <circle cx="60" cy="60" r="44" fill="none" stroke={seg.color} stroke-width="14" stroke-dasharray={`${seg.len.toFixed(2)} ${(2 * Math.PI * 44 - seg.len).toFixed(2)}`} stroke-dashoffset={seg.offset} transform="rotate(-90 60 60)" />
                {/each}
                <text x="60" y="58" text-anchor="middle" fill="#e6edf3" font-size="20" font-weight="700">{taskDonut.reduce((s, x) => s + x.value, 0)}</text>
                <text x="60" y="74" text-anchor="middle" fill="#8b949e" font-size="9">任务</text>
              </svg>
              <div class="chart-legend">
                {#each taskDonut as seg (seg.label)}
                  <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
                {/each}
              </div>
            </div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>任务 · 按 Agent</h2>
          {#if tasksByAgentBars.length === 0}
            <span class="muted">暂无任务数据</span>
          {:else}
            <div class="bars">
              {#each tasksByAgentBars as b (b.label)}
                <div class="bar-row"><span class="bar-label">{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / tasksByAgentMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
              {/each}
            </div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>Agent 主机分布</h2>
          {#if hostBars.length === 0}
            <span class="muted">暂无 Agent</span>
          {:else}
            <div class="bars">
              {#each hostBars as b (b.label)}
                <div class="bar-row"><span class="bar-label">{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / hostMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
              {/each}
            </div>
          {/if}
        </section>

        <section class="chart-card">
          <h2>关键指标</h2>
          <div class="bars">
            {#each metricBars as b (b.label)}
              <div class="bar-row"><span class="bar-label">{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / metricMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{b.value}</b></div>
            {/each}
          </div>
        </section>

        <section class="chart-card">
          <h2>产物大小</h2>
          {#if artifactsBars.length === 0}
            <span class="muted">暂无产物</span>
          {:else}
            <div class="bars">
              {#each artifactsBars as b (b.key)}
                <div class="bar-row"><span class="bar-label" title={b.label}>{b.label}</span><div class="hbar-track"><div class="hbar-fill" style="width:{(b.value / artifactsMax * 100).toFixed(1)}%;background:{b.color}"></div></div><b class="bar-val">{fmtBytes(b.value)}</b></div>
              {/each}
            </div>
          {/if}
        </section>
      </div>
  </div>
{/if}
