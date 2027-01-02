<script>
  import { onMount, onDestroy, tick } from 'svelte';
  import { renderChatMarkdown } from '$lib/chatMarkdown.js';
  import SvelteVirtualChat from '@humanspeak/svelte-virtual-chat';
  import SvelteVirtualList from '@humanspeak/svelte-virtual-list';
  import SvelteMarkdown from '@humanspeak/svelte-markdown';
  import { Button } from '$lib/components/ui/button/index.js';
  import { Input } from '$lib/components/ui/input/index.js';
  import { Badge } from '$lib/components/ui/badge/index.js';
  import * as Tooltip from '$lib/components/ui/tooltip/index.js';
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu/index.js';
  import * as Sheet from '$lib/components/ui/sheet/index.js';
  import * as Table from '$lib/components/ui/table/index.js';
  import { confirmDialog, promptDialog } from '$lib/stores/confirm.svelte.js';
  import { toast } from '$lib/stores/toast.svelte.js';
  import Bars from '$lib/components/charts/Bars.svelte';
  import Donut from '$lib/components/charts/Donut.svelte';
  import Gauge from '$lib/components/charts/Gauge.svelte';
  import Spark from '$lib/components/charts/Spark.svelte';
  import { chartPalette, chartStatusColors, cssToken } from '$lib/chartTheme.js';
  import { canonicalKind, kindLabel, kindIcon, kindColor } from '$lib/agentKinds.js';
  import GitBestSection from '$lib/GitBestSection.svelte';
  import {
    IconSearch,
    IconMenu2,
    IconCopy,
    IconCheck,
    IconRefresh,
    IconPlayerPlay,
    IconDots,
    IconPencil,
    IconTrash,
    IconArrowDown,
    IconArrowUp,
    IconPlayerStopFilled,
    IconPlus,
    IconChevronRight,
    IconChevronDown,
    IconX,
    IconDeviceDesktop,
    IconClock,
    IconMessageCircle,
    IconBolt,
    IconRobot,
    IconUserPlus,
    IconSparkles,
    IconWand,
    IconTerminal2,
    IconArrowRight,
  } from '@tabler/icons-svelte';

  const AGENT_CATALOG = [
    { id: 'claude-code', name: 'Claude Code', tagline: 'Anthropic 官方终端编程 Agent', kind: 'cli', command: 'claude', args_template: '-p {prompt} --output-format text', env: '', install: 'npm install -g @anthropic-ai/claude-code', category: 'coding', tags: ['终端', '官方'], desc: 'Anthropic 官方终端编程 Agent，擅长仓库级读写、重构与测试。', accent: '#d97757' },
    { id: 'codex', name: 'OpenAI Codex', tagline: 'OpenAI Codex CLI 编码 Agent', kind: 'cli', command: 'codex', args_template: 'exec --skip-git-repo-check {prompt}', env: '', install: 'npm install -g @openai/codex', category: 'coding', tags: ['终端', '官方'], desc: 'OpenAI Codex CLI，在本地沙箱中执行编码任务。', accent: '#74aa9c' },
    { id: 'gemini', name: 'Gemini CLI', tagline: 'Google 开源终端 Agent', kind: 'cli', command: 'gemini', args_template: '-p {prompt}', env: '', install: 'npm install -g @google/gemini-cli', category: 'coding', tags: ['终端', '大上下文'], desc: 'Google 开源终端 Agent，大上下文，适合长文档与代码库。', accent: '#8ab4f8' },
    { id: 'opencode', name: 'OpenCode', tagline: '开源多模型终端编程 Agent', kind: 'cli', command: 'opencode', args_template: 'run {prompt}', env: '', install: 'npm install -g opencode-ai', category: 'coding', tags: ['开源', '多模型'], desc: '开源终端编程 Agent，可切换多家模型。' },
    { id: 'aider', name: 'Aider', tagline: '老牌结对编程 CLI', kind: 'cli', command: 'aider', args_template: '--message {prompt} --yes', env: '', install: 'python -m pip install aider-install && aider-install', category: 'coding', tags: ['开源', 'Git'], desc: '老牌结对编程 CLI，按 git diff 粒度修改代码。' },
    { id: 'goose', name: 'Goose', tagline: 'Block 开源本地自动化 Agent', kind: 'cli', command: 'goose', args_template: 'run -t {prompt}', env: '', install: 'brew install block-goose-cli', category: 'general', tags: ['开源', 'MCP'], desc: 'Block 开源的本地自动化 Agent，工具与 MCP 可扩展。' },
    { id: 'qwen-code', name: 'Qwen Code', tagline: '通义千问开源终端编程 Agent', kind: 'cli', command: 'qwen', args_template: '-p {prompt}', env: '', install: 'npm install -g @qwen-code/qwen-code', category: 'coding', tags: ['开源', '中文'], desc: '通义千问开源终端编程 Agent。' },
    { id: 'kimi-cli', name: 'Kimi CLI', tagline: '月之暗面 Kimi 终端 Agent', kind: 'cli', command: 'kimi', args_template: '--print {prompt}', env: '', install: 'pip install kimi-cli', category: 'coding', tags: ['中文'], desc: '月之暗面 Kimi 终端 Agent，中文友好。' },
    { id: 'cline', name: 'Cline', tagline: '开源编程 Agent，逐步可确认', kind: 'cli', command: 'cline', args_template: '{prompt} --auto-approve false --timeout 300', env: 'CLINE_TRUST_WORKSPACE=1', install: 'npm install -g cline', category: 'coding', tags: ['开源'], desc: '开源编程 Agent，每一步操作可人工确认。' },
    { id: 'pi', name: 'Pi', tagline: 'Pans 内置 pi 协议直接调度 · 全权限', kind: 'pi', category: 'builtin', tags: ['内置', '直接任务', '全权限'], desc: 'Pans 内置 pi 协议：直接调度所选模型执行任务，全权限（内置工具、技能、项目上下文、MCP 全开）。' },
    { id: 'hermes', name: 'Hermes Agent', tagline: 'Hermes 本机 CLI 直连（hermes -z，--yolo 全权限）', kind: 'cli', command: 'hermes', args_template: '--yolo -z {prompt}', env: '', install: '参见 https://hermes-agent.nousresearch.com/docs 安装说明', category: 'general', tags: ['CLI', '自主编排'], desc: 'Hermes 自主 Agent：本机 CLI 直连（hermes -z，--yolo 全权限），不经过 Hermes 桌面 App / HTTP API。' },
    { id: 'white', name: 'White', tagline: 'Rust 原生 · 完全系统权限', kind: 'root', category: 'builtin', tags: ['Rust', '内核', '全权限'], desc: 'White：内核原生 Rust 特权 Agent，直接以 Agent OS 进程权限执行任意 shell / 文件读写 / 进程 / 网络操作，无审批、无路径白名单、无沙箱。输入可直接是 shell 命令，或 JSON 指令（op=exec/read/write/append/delete/list/stat/mkdir/copy/move/chmod/env/http）。在「大模型」页给它分配模型（如 Qwen4）后会以同一顶级权限运行 LLM 工具循环对话。' },
  ];

  const EXPLORE_CLIS = ['claude', 'codex', 'gemini', 'opencode', 'aider', 'goose', 'qwen', 'kimi', 'cline', 'crush', 'cursor-agent', 'pi', 'hermes'];
  const EXPLORE_PROMPT = `请自主探索本机，找出已安装、可直接注册到 Pans 的 AI 终端 Agent CLI。

要求：
1. 用 \`command -v <cmd>\` 或 \`which <cmd>\` 检查以下命令是否存在于 PATH：claude、codex、gemini、opencode、aider、goose、qwen、kimi、cline、crush、cursor-agent、pi、hermes；也可以顺带查看 ~/.config、~/.claude、~/.codex 等常见配置目录辅助判断。
2. 只读探索：不要修改任何文件、不要安装软件、不要启动长任务。
3. 你的最终回复必须是且仅是一个 JSON 数组（不要 markdown 代码围栏、不要任何解释文字），每个元素形如：
{"id":"kebab-case-id","name":"显示名","cli":"命令名","installed":true,"why":"一句话说明"}
4. 如果什么都没发现，最终回复就是空数组 []。`;

  const SESSION_KEY = 'pans_agent_os_session';
  const AGENT_KEY = 'pans_agent_os_agent';
  const COLLAPSED_KEY = 'pans_agent_os_collapsed_agents';
  const TAB_KEY = 'pans_agent_os_tab';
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
  let chatAgent = $state('white');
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
  let nowTick = $state(Date.now());
  let convSearch = $state('');
  let editingSessionId = $state(null);
  let renameValue = $state('');
  let mobileSidebarOpen = $state(false);
  let copiedKey = $state('');
  let retrying = $state(false);
  let resuming = $state(false);

  // console / dashboard
  let allTasks = $state([]);
  let selected = $state(null);
  let taskDetail = $state(null);
  let taskEvents = $state([]);
  let pendingApprovals = $state([]);
  let decidingApprovalId = $state('');
  let memQuery = $state('');
  let memResults = $state([]);
  let minedInsights = $state([]);
  let mineBusy = $state(false);
  // structured knowledge base (kb -> documents -> segments)
  let knowledgeBases = $state([]);
  let selectedKbId = $state(null);
  let kbDocs = $state([]);
  let kbSegmentsByDoc = $state({});
  let kbOpenDoc = $state(null);
  let kbQuery = $state('');
  let kbResults = $state([]);
  let kbBusy = $state(false);
  let kbMsg = $state('');
  let newKbName = $state('');
  let newKbDesc = $state('');
  let kbSource = $state('');
  let docName = $state('');
  let docContent = $state('');
  let docFileMeta = $state(null);
  let selectedKb = $derived(knowledgeBases.find((b) => b.id === selectedKbId) || null);
  let agentContext = $state(null);
  let activeUserMsg = $state(0);
  let railVisible = $state(false);
  let railHideTimer = null;

  function revealRail() {
    railVisible = true;
    if (railHideTimer) clearTimeout(railHideTimer);
    railHideTimer = setTimeout(() => { railVisible = false; railHideTimer = null; }, 900);
  }
  let chatScrollMap = {};
  let stats = $state(null);
  let artifacts = $state([]);
  let chatActivity = $state('');
  let newAgentId = $state('');
  let newAgentKind = $state('root');
  let newHerdrAgent = $state('pi');
  let editingAgent = $state(null);
  let mapPanelOpen = $state(null);
  let editName = $state('');
  let editKind = $state('root');
  let editSessionAgent = $state('pi');
  let editSession = $state('');
  let editCwd = $state('');
  let editCliCommand = $state('');
  let editCliArgs = $state('{prompt}');
  let editCliEnv = $state('');
  let editCliCwd = $state('');
  let editEnabled = $state(true);

  // add-agent flow (catalog / custom / explore)
  let addMode = $state('catalog');
  let catalogQuery = $state('');
  let catalogCategory = $state('all');
  let addError = $state('');
  let addingAgent = $state(false);
  let newAgentName = $state('');
  let newHerdrSession = $state('');
  let newHerdrCwd = $state('');
  let newAgentType = $state('claude-code');
  let newCliCommand = $state('');
  let newCliArgs = $state('{prompt}');
  let newCliEnv = $state('');
  let newCliCwd = $state('');
  let cliProbe = $state({ status: 'idle', path: '', version: '', error: '' });
  let cliProbeSeq = 0;
  let exploreAgent = $state('hermes');
  let exploreRunning = $state(false);
  let exploreStatus = $state('queued');
  let exploreTaskId = $state(null);
  let exploreCandidates = $state([]);
  let exploreRaw = $state('');
  let exploreError = $state('');
  let exploreStartedAt = $state(0);
  let exploreElapsed = $state(0);
  let exploreSeq = 0;
  let exploreTimer = null;

  let catalogFiltered = $derived(AGENT_CATALOG.filter((c) => {
    if (catalogCategory !== 'all' && c.category !== catalogCategory) return false;
    const q = catalogQuery.trim().toLowerCase();
    if (!q) return true;
    return [c.name, c.tagline, ...(c.tags || []), c.id].join(' ').toLowerCase().includes(q);
  }));
  let selectedCatalog = $derived(AGENT_CATALOG.find((c) => c.id === newAgentType) || null);
  let isCli = $derived(newAgentKind === 'cli');
  let exploreAvailable = $derived(enabledAgents);
  let idOk = $derived(/^[a-z0-9_-]{1,40}$/.test(newAgentId.trim()));
  let customValid = $derived(idOk && !!newAgentName.trim() && (newAgentKind === 'session' ? !!newHerdrAgent.trim() : newAgentKind === 'cli' ? (cliProbe.status === 'ok' && !!newCliCommand.trim()) : true));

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
  let nanochatEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'nanochat') || null);
  let nanochat = $derived(nanochatEntry?.plugin || null);
  let autoresearchEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'autoresearch') || null);
  let autoresearch = $derived(autoresearchEntry?.plugin || null);
  let piWebEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'pi-web') || null);
  let piWeb = $derived(piWebEntry?.plugin || null);
  let herdrOk = $derived(!!herdr?.core_version && !herdr?.update_available);
  let herdrColor = $derived(!herdr?.core_installed ? chartStatusColors().danger : herdr?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let herdrRingPct = $derived(herdrOk ? 100 : herdr?.core_installed ? 72 : 22);
  let magpieOk = $derived(!!magpie?.online && !magpie?.update_available);
  let magpieColor = $derived(!magpie?.online ? chartStatusColors().danger : magpie?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let magpieRingPct = $derived(magpieOk ? 100 : magpie?.online ? 72 : 22);
  let obscuraEntry = $derived((plugins?.plugins || []).find((p) => p.id === 'obscura') || null);
  let obscura = $derived(obscuraEntry?.plugin || null);
  let obscuraOk = $derived(!!obscura?.installed && !obscura?.update_available);
  let obscuraColor = $derived(!obscura?.installed ? chartStatusColors().danger : obscura?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let obscuraRingPct = $derived(obscuraOk ? 100 : obscura?.installed ? 72 : 22);
  let nanochatOk = $derived(!!nanochat?.installed && !nanochat?.update_available);
  let nanochatColor = $derived(!nanochat?.installed ? chartStatusColors().danger : nanochat?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let nanochatRingPct = $derived(nanochatOk ? 100 : nanochat?.installed ? 72 : 22);
  let autoresearchOk = $derived(!!autoresearch?.installed && !autoresearch?.update_available);
  let autoresearchColor = $derived(!autoresearch?.installed ? chartStatusColors().danger : autoresearch?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let autoresearchRingPct = $derived(autoresearchOk ? 100 : autoresearch?.installed ? 72 : 22);
  let piWebOk = $derived(!!piWeb?.installed && !piWeb?.update_available);
  let piWebColor = $derived(!piWeb?.installed ? chartStatusColors().danger : piWeb?.update_available ? chartStatusColors().warning : chartStatusColors().success);
  let piWebRingPct = $derived(piWebOk ? 100 : piWeb?.installed ? 72 : 22);
  const APPROVAL_C = 2 * Math.PI * 38;

  let timer = null;
  let tickTimer = null;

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
      if (!seen.has(id)) ordered.push({ agent: { id, name: id, kind: 'root', status: 'idle', enabled: true }, items: by[id] });
    }
    return ordered.filter((g) => g.items.length > 0);
  })());
  let filteredConversations = $derived((() => {
    const q = convSearch.trim().toLowerCase();
    if (!q) return agentConversations;
    return agentConversations
      .map((g) => ({ ...g, items: g.items.filter((s) => sessionTitle(s).toLowerCase().includes(q) || (s.last_agent || '').toLowerCase().includes(q)) }))
      .filter((g) => g.items.length > 0);
  })());
  const CHART_COLORS = chartPalette();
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
  function memColor(pct) { const s = chartStatusColors(); return pct >= 85 ? s.danger : pct >= 65 ? s.warning : s.success; }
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
  const AGENT_STATUS_META = [['idle', '空闲', '#56e3c2'], ['working', '执行中', '#2787f8'], ['blocked', '阻塞', '#f7b74e'], ['error', '异常', '#f45a52'], ['offline', '离线', '#8a8a8a'], ['disabled', '停用', '#5a5a5a']];
  let agentStatusLegend = $derived(AGENT_STATUS_META.map(([key, label, color]) => ({ key, label, color, count: (agents || []).filter((a) => (a.enabled === false ? 'disabled' : (a.status || 'idle')) === key).length })).filter((s) => s.count > 0));
  let agentStatusDonut = $derived((() => { const segs = donutSegments(agentStatusLegend.map((s) => ({ label: s.label, value: s.count }))); return segs.map((s) => { const m = AGENT_STATUS_META.find((x) => x[1] === s.label); return { ...s, color: m ? m[2] : s.color }; }); })());
  let agentKindLegend = $derived((() => {
    const m = {};
    for (const a of agents || []) { const k = canonicalKind(a.kind); m[k] = (m[k] || 0) + 1; }
    return Object.entries(m).map(([key, count]) => ({ key, label: kindLabel(key), color: kindColor(key), count })).sort((a, b) => b.count - a.count);
  })());
  let agentKindDonut = $derived((() => { const segs = donutSegments(agentKindLegend.map((s) => ({ label: s.label, value: s.count }))); return segs.map((s) => { const m = agentKindLegend.find((x) => x.label === s.label); return { ...s, color: m ? m.color : s.color }; }); })());
  let metricBars = $derived((() => {
    const s = stats || {};
    const st = chartStatusColors();
    return [
      { label: '待审批', value: Number(s.pending_approvals || 0), color: st.warning },
      { label: '工具调用', value: Number(s.tool_calls || 0), color: CHART_COLORS[5] },
      { label: '产物', value: Number(s.artifacts || 0), color: CHART_COLORS[0] },
      { label: 'Agent 连线', value: Number(s.agent_links || 0), color: CHART_COLORS[1] },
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
    const st = chartStatusColors();
    return [
      { label: '调用(30天)', value: Number(u.calls || 0), color: st.info },
      { label: '错误', value: Number(u.errors || 0), color: st.danger },
      { label: '取消', value: Number(u.canceled || 0), color: st.warning },
      { label: '重试', value: Number(u.retried || 0), color: CHART_COLORS[3] },
      { label: '输入 tokens', value: Number(u.input || 0), color: CHART_COLORS[5] },
      { label: '输出 tokens', value: Number(u.output || 0), color: CHART_COLORS[1] },
      { label: '推理 tokens', value: Number(u.reasoning || 0), color: CHART_COLORS[7] },
    ].sort((a, b) => b.value - a.value);
  })());
  let magpieUsageMax = $derived(Math.max(1, ...magpieUsageBars.map((b) => b.value)));
  let magpieModelBars = $derived((magpie?.models || []).map((m, i) => ({
    key: m.id || String(i), label: m.display_name || m.id, value: Number(m.context_length || m.context_window || 0), color: CHART_COLORS[i % CHART_COLORS.length],
  })).filter((b) => b.value > 0).sort((a, b) => b.value - a.value).slice(0, 6));
  let magpieModelMax = $derived(Math.max(1, ...magpieModelBars.map((b) => b.value)));
  let healthRings = $derived((() => {
    const st = chartStatusColors();
    return [
      { label: '内核', ok: health.status === 'ok', okColor: st.success, badColor: st.danger },
      { label: 'PostgreSQL', ok: !!health.db, okColor: st.success, badColor: st.danger },
      { label: 'Hermes', ok: !!health.hermes_configured, okColor: st.success, badColor: st.danger },
    ];
  })());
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

  function statusLabel(a) {
    if (!a.enabled) return '停用';
    return ({ idle: '空闲', working: '执行中', blocked: '阻塞', error: '异常', offline: '离线' })[a.status] || (a.status || '空闲');
  }
  function statusClass(a) {
    if (!a.enabled) return 'status-off';
    return 'status-' + (a.status || 'idle');
  }

  async function loadAgents() {
    try {
      agents = await api('/agents');
      if (!enabledAgents.some((a) => a.id === chatAgent)) {
        const stored = localStorage.getItem(AGENT_KEY);
        if (stored && enabledAgents.some((a) => a.id === stored)) {
          chatAgent = stored;
        } else if (enabledAgents.some((a) => a.id === 'white')) {
          chatAgent = 'white';
        } else if (enabledAgents.some((a) => a.id === 'hermes')) {
          chatAgent = 'hermes';
        } else {
          chatAgent = enabledAgents[0]?.id || 'white';
        }
        try { localStorage.setItem(AGENT_KEY, chatAgent); } catch { /* ignore */ }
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
    } catch (e) { setPluginMsg(id, e.message); toast(e.message, 'error'); }
    finally { pluginBusy = false; }
  }
  async function updatePlugin(id) {
    pluginBusy = true; setPluginMsg(id, '升级中…');
    try {
      const r = await api(`/plugins/${id}/update`, { method: 'POST', body: JSON.stringify({}) });
      setPluginMsg(id, r.message || (r.updated ? `已升级：${r.from_version || '?'} → ${r.to_version}` : '已是最新版本'));
      await loadPlugins();
    } catch (e) { setPluginMsg(id, e.message); toast(e.message, 'error'); }
    finally { pluginBusy = false; }
  }
  async function startPiWeb() {
    pluginBusy = true; setPluginMsg('pi-web', '启动中…');
    try {
      const r = await api('/plugins/pi-web/start', { method: 'POST', body: '{}' });
      setPluginMsg('pi-web', r.message || 'Pi Web 已启动');
      await loadPlugins();
    } catch (e) { setPluginMsg('pi-web', e.message); toast(e.message, 'error'); }
    finally { pluginBusy = false; }
  }
  async function stopPiWeb() {
    pluginBusy = true; setPluginMsg('pi-web', '停止中…');
    try {
      const r = await api('/plugins/pi-web/stop', { method: 'POST', body: '{}' });
      setPluginMsg('pi-web', r.message || 'Pi Web 已停止');
      await loadPlugins();
    } catch (e) { setPluginMsg('pi-web', e.message); toast(e.message, 'error'); }
    finally { pluginBusy = false; }
  }
  async function togglePlugin(id, enabled) {
    try {
      await api(`/plugins/${id}`, { method: 'PATCH', body: JSON.stringify({ enabled }) });
      await loadPlugins();
    } catch (e) { toast(e.message, 'error'); }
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
    } catch (e) { toast(e.message, 'error'); return null; }
  }
  async function assignPiMagpie() {
    const existing = magpieEndpoint();
    const ep = existing || await addMagpieEndpoint();
    if (!ep?.id) { toast('未找到 Magpie 端点', 'error'); return; }
    const model = (ep.models && ep.models[0] && ep.models[0].id) || (magpie?.models && magpie.models[0] && magpie.models[0].id);
    if (!model) { toast('Magpie 没有可用模型', 'error'); return; }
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
    } catch (e) { toast(e.message, 'error'); }
    finally { modelsScanning = false; }
  }
  async function refreshModels() {
    try {
      modelsEndpoints = await api('/models/refresh', { method: 'POST', body: '{}' });
      await loadAgents();
    } catch (e) { toast(e.message, 'error'); }
  }
  async function addModelEndpoint() {
    if (!newModelUrl.trim()) return;
    try {
      await api('/models/endpoints', { method: 'POST', body: JSON.stringify({ base_url: newModelUrl.trim(), name: newModelName.trim(), api_key: newModelKey }) });
      newModelUrl = ''; newModelName = ''; newModelKey = '';
      await Promise.all([loadModels(), loadAgents()]);
    } catch (e) { toast(e.message, 'error'); }
  }
  async function deleteModelEndpoint(id) {
    await confirmDialog({ title: '移除该模型端点？', destructive: true }, async () => {
      await api('/models/endpoints/' + id, { method: 'DELETE' });
      await Promise.all([loadModels(), loadAgents()]);
      toast('已移除模型端点', 'success');
    });
  }
  async function editEndpoint(ep) {
    const machine = await promptDialog('机器名称（如 DGX Spark / Mac M5）', { value: ep.machine || '' });
    if (machine === null) return;
    const name = await promptDialog('端点名称（可选）', { value: ep.name || '' });
    if (name === null) return;
    try {
      await api('/models/endpoints/' + ep.id, { method: 'PATCH', body: JSON.stringify({ machine: machine.trim(), name: name.trim() }) });
      await loadModels();
    } catch (e) { toast(e.message, 'error'); }
  }

  async function assignModel(agentId, value) {
    const [ep, ...rest] = (value || '').split('|');
    const model = rest.join('|');
    try {
      await api('/agents/' + agentId + '/model', { method: 'POST', body: JSON.stringify({ endpoint_id: ep || null, model }) });
      await Promise.all([loadModels(), loadAgents()]);
    } catch (e) { toast(e.message, 'error'); }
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
    const copyBtn = e.target.closest && e.target.closest('.pans-code-copy');
    if (copyBtn) {
      const block = copyBtn.closest('.pans-code-block');
      const text = block ? [...block.querySelectorAll('.pans-code-line-text')].map((el) => el.textContent).join('\n') : '';
      if (!text || !navigator.clipboard) return;
      navigator.clipboard.writeText(text).then(() => {
        copyBtn.textContent = '已复制';
        setTimeout(() => { copyBtn.textContent = '复制'; }, 1200);
      }).catch(() => {});
      return;
    }
    const numBtn = e.target.closest && e.target.closest('.pans-line-num');
    if (numBtn) {
      const line = numBtn.closest('.pans-code-line');
      if (line) line.classList.toggle('hl');
      return;
    }
    const toggle = e.target.closest && e.target.closest('.pans-code-toggle');
    if (toggle) {
      const block = toggle.closest('.pans-code-block');
      if (!block) return;
      const collapsed = block.classList.toggle('is-collapsed');
      toggle.textContent = collapsed ? '展开全部' : '收起';
    }
  }
  function elapsedLabel(createdAt, _tick) {
    const start = Date.parse(createdAt || '');
    if (!start) return '';
    const secs = Math.max(0, Math.floor((nowTick - start) / 1000));
    if (secs < 60) return secs + ' 秒';
    const m = Math.floor(secs / 60);
    return m + ' 分 ' + String(secs % 60).padStart(2, '0') + ' 秒';
  }
  function flashCopied(key) {
    copiedKey = key;
    setTimeout(() => { if (copiedKey === key) copiedKey = ''; }, 1400);
  }
  function copyTaskText(t, which = 'result') {
    const text = which === 'prompt' ? t.prompt : (t.result || '');
    if (!text || !navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(() => flashCopied(which + ':' + t.id)).catch(() => {});
  }
  async function retryTask(t) {
    if (retrying || !t || !t.prompt) return;
    retrying = true;
    try {
      await api('/tasks', { method: 'POST', body: JSON.stringify({ input: t.prompt, agent: t.agent_id || chatAgent, session_id: sessionId }) });
      pinnedMsg = -1;
      await loadChat(true);
      await loadSessions();
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      retrying = false;
    }
  }
  async function resumeTask(t) {
    if (resuming || !t || !t.id) return;
    resuming = true;
    try {
      await api('/tasks/' + t.id + '/resume', { method: 'POST', body: JSON.stringify({}) });
      pinnedMsg = -1;
      await loadChat(true);
      await loadSessions();
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      resuming = false;
    }
  }
  function startRename(s) {
    editingSessionId = s.session_id;
    renameValue = (s.title || s.prompt || '').trim();
  }
  function cancelRename() {
    editingSessionId = null;
    renameValue = '';
  }
  async function commitRename(s) {
    if (!s || editingSessionId !== s.session_id) return;
    const title = renameValue.trim();
    editingSessionId = null;
    try {
      await api('/sessions/' + encodeURIComponent(s.session_id), { method: 'PATCH', body: JSON.stringify({ title }) });
      await loadSessions();
    } catch (e) { toast(e.message, 'error'); }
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
    mobileSidebarOpen = false;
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
    mobileSidebarOpen = false;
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
    await confirmDialog({ title: '删除这个对话及其全部消息？', destructive: true }, async () => {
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
      toast('已删除对话', 'success');
    });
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
  function resetAddFormState() {
    newAgentId = '';
    newAgentName = '';
    newAgentKind = 'root';
    newHerdrAgent = 'pi';
    newHerdrSession = '';
    newHerdrCwd = '';
    newAgentType = 'claude-code';
    newCliCommand = '';
    newCliArgs = '{prompt}';
    newCliEnv = '';
    newCliCwd = '';
    cliProbeSeq++;
    cliProbe = { status: 'idle', path: '', version: '', error: '' };
    addError = '';
  }
  async function probeCli() {
    if (newAgentKind !== 'cli') return;
    const command = newCliCommand.trim();
    if (!command) {
      cliProbeSeq++;
      cliProbe = { status: 'idle', path: '', version: '', error: '' };
      return;
    }
    const seq = ++cliProbeSeq;
    cliProbe = { status: 'checking', path: '', version: '', error: '' };
    try {
      const r = await api('/agents/probe', { method: 'POST', body: JSON.stringify({ command }) });
      if (seq !== cliProbeSeq) return;
      if (r.ok) {
        cliProbe = { status: 'ok', path: r.path || '', version: r.version || '', error: '' };
      } else {
        cliProbe = { status: 'fail', path: '', version: '', error: r.error || 'command not found' };
      }
    } catch (e) {
      if (seq !== cliProbeSeq) return;
      cliProbe = { status: 'fail', path: '', version: '', error: e.message || 'probe failed' };
    }
  }
  function applyAgentType(typeId) {
    newAgentType = typeId;
    const c = AGENT_CATALOG.find((x) => x.id === typeId);
    addError = '';
    cliProbeSeq++;
    if (typeId === '__custom_cli') {
      newAgentKind = 'cli';
      newAgentId = 'my-cli';
      newAgentName = '';
      newCliCommand = '';
      newCliArgs = '{prompt}';
      newCliEnv = '';
      newCliCwd = '';
      newHerdrAgent = 'pi';
      newHerdrSession = '';
      newHerdrCwd = '';
      cliProbe = { status: 'idle', path: '', version: '', error: '' };
      return;
    }
    if (typeId === '__herdr') {
      newAgentKind = 'session';
      newAgentId = '';
      newAgentName = '';
      newHerdrAgent = 'claude';
      newHerdrSession = '';
      newHerdrCwd = '';
      newCliCommand = '';
      newCliArgs = '{prompt}';
      newCliEnv = '';
      newCliCwd = '';
      cliProbe = { status: 'idle', path: '', version: '', error: '' };
      return;
    }
    if (c) {
      newAgentKind = c.kind;
      newAgentId = c.id;
      newAgentName = c.name;
      if (c.kind === 'cli') {
        newCliCommand = c.command || '';
        newCliArgs = c.args_template || '{prompt}';
        newCliEnv = c.env || '';
        newCliCwd = '';
        cliProbe = { status: 'idle', path: '', version: '', error: '' };
        probeCli();
      } else {
        newCliCommand = '';
        newCliArgs = '{prompt}';
        newCliEnv = '';
        newCliCwd = '';
        cliProbe = { status: 'idle', path: '', version: '', error: '' };
        if (c.kind === 'session') newHerdrAgent = c.command || 'claude';
      }
    }
  }
  function openCustomWithType(typeId) {
    addMode = 'custom';
    applyAgentType(typeId);
    tick().then(() => document.querySelector('.map-agent-panel')?.scrollIntoView({ block: 'nearest' }));
  }
  async function commitNewAgent() {
    if (addingAgent) return;
    const id = newAgentId.trim();
    if (agents.some((a) => a.id === id)) {
      addError = `Agent ID「${id}」已存在。后端会直接覆盖同名 Agent，如需修改请用编辑功能。`;
      return;
    }
    addingAgent = true;
    addError = '';
    try {
      let config = {};
      let workspace = '';
      let sessionKey = '';
      if (newAgentKind === 'session') {
        config = { agent: (newHerdrAgent.trim() || 'pi') };
        if (newHerdrSession.trim()) config.session = newHerdrSession.trim();
        if (newHerdrCwd.trim()) config.cwd = newHerdrCwd.trim();
        workspace = newHerdrCwd.trim();
        sessionKey = newHerdrSession.trim();
      } else if (newAgentKind === 'cli') {
        config = { command: newCliCommand.trim(), args_template: newCliArgs.trim() || '{prompt}', env: newCliEnv.trim(), cwd: newCliCwd.trim() };
      }
      await api('/agents', { method: 'POST', body: JSON.stringify({ id, name: newAgentName.trim(), kind: newAgentKind, config, workspace, session_key: sessionKey }) });
      resetAddFormState();
      mapPanelOpen = null;
      await Promise.all([loadAgents(), loadModels()]);
      return true;
    } catch (e) {
      addError = e.message;
      return false;
    } finally {
      addingAgent = false;
    }
  }
  async function toggleAgent(id, enabled) {
    try {
      await api('/agents/' + id, { method: 'PATCH', body: JSON.stringify({ enabled }) });
      await loadAgents();
    } catch (e) { toast(e.message, 'error'); }
  }

  function startEditAgent(a) {
    editingAgent = a.id;
    editName = a.name || '';
    editKind = canonicalKind(a.kind);
    const cfg = a.config || {};
    editSessionAgent = cfg.agent || cfg.harness || 'pi';
    editSession = cfg.session || a.session_key || '';
    editCwd = cfg.cwd || a.workspace || '';
    editCliCommand = cfg.command || '';
    editCliArgs = cfg.args_template || '{prompt}';
    editCliEnv = cfg.env || '';
    editCliCwd = cfg.cwd || '';
    editEnabled = !!a.enabled;
  }
  function openMapAdd() {
    editingAgent = null;
    exploreSeq++;
    stopExplorePolling();
    addMode = 'catalog';
    catalogQuery = '';
    catalogCategory = 'all';
    resetAddFormState();
    mapPanelOpen = mapPanelOpen === 'add' ? null : 'add';
  }
  function openMapEdit(a) {
    startEditAgent(a);
    mapPanelOpen = 'edit';
  }
  function openCustomTab() {
    addMode = 'custom';
    if (newAgentKind === 'root' && !newAgentId && !newCliCommand && newAgentType === 'claude-code') {
      applyAgentType('claude-code');
    }
  }
  function editCandidate(c) {
    const found = AGENT_CATALOG.find((x) => x.command === c.cli || x.id === c.id);
    addMode = 'custom';
    if (c.kind === 'cli' && found) {
      applyAgentType(found.id);
    } else if (c.kind === 'cli') {
      applyAgentType('__custom_cli');
      newCliCommand = c.cli || '';
      newCliArgs = '{prompt}';
      newCliEnv = '';
      probeCli();
    } else {
      applyAgentType('__herdr');
      newHerdrAgent = c.cli || 'pi';
    }
    newAgentId = c.id || '';
    newAgentName = c.name || '';
    addError = '';
    tick().then(() => document.querySelector('.map-agent-panel')?.scrollIntoView({ block: 'nearest' }));
  }
  async function quickAddCandidate(c) {
    try {
      const cat = AGENT_CATALOG.find((x) => x.command === c.cli || x.id === c.id);
      let config = {};
      if (c.kind === 'cli') config = { command: c.cli, args_template: cat?.args_template || '{prompt}', env: cat?.env || '' };
      else if (c.kind === 'session') config = { agent: c.cli };
      await api('/agents', { method: 'POST', body: JSON.stringify({ id: c.id, name: c.name, kind: c.kind, config, workspace: '', session_key: '' }) });
      c.added = true;
      c.addError = '';
      await Promise.all([loadAgents(), loadModels()]);
    } catch (e) {
      c.addError = e.message;
    }
  }
  function closeMapPanel() {
    mapPanelOpen = null;
    editingAgent = null;
    exploreSeq++;
    stopExplorePolling();
  }
  function stopExplorePolling() {
    if (exploreTimer) { clearTimeout(exploreTimer); exploreTimer = null; }
    exploreRunning = false;
  }
  async function startExplore() {
    if (exploreRunning || !exploreAvailable.some((a) => a.id === exploreAgent)) return;
    const seq = ++exploreSeq;
    exploreRunning = true;
    exploreTaskId = null;
    exploreStatus = 'queued';
    exploreCandidates = [];
    exploreRaw = '';
    exploreError = '';
    exploreStartedAt = Date.now();
    exploreElapsed = 0;
    try {
      const t = await api('/tasks', { method: 'POST', body: JSON.stringify({ agent: exploreAgent, input: EXPLORE_PROMPT }) });
      if (seq !== exploreSeq) return;
      exploreTaskId = t?.id || null;
      pollExplore(seq);
    } catch (e) {
      if (seq !== exploreSeq) return;
      exploreRunning = false;
      exploreStatus = 'failed';
      exploreError = e.message;
    }
  }
  function pollExplore(seq) {
    if (seq !== exploreSeq || !exploreTaskId) return;
    const tickLoop = async () => {
      if (seq !== exploreSeq || mapPanelOpen !== 'add') return;
      exploreElapsed = Math.round((Date.now() - exploreStartedAt) / 1000);
      let t = null;
      try {
        t = await api('/tasks/' + exploreTaskId);
      } catch (e) {
        if (seq !== exploreSeq) return;
        exploreRunning = false;
        exploreStatus = 'failed';
        exploreError = e.message;
        return;
      }
      if (seq !== exploreSeq || mapPanelOpen !== 'add') return;
      exploreStatus = t?.status || 'running';
      if (t?.status === 'completed') {
        exploreRaw = String(t.result || '');
        exploreCandidates = parseDiscoverCandidates(exploreRaw);
        exploreRunning = false;
        return;
      }
      if (t?.status === 'failed' || t?.status === 'cancelled' || t?.status === 'interrupted') {
        exploreRunning = false;
        exploreError = t.error || ('探索任务' + (t.status === 'cancelled' ? '已取消' : t.status === 'interrupted' ? '已中断' : '失败'));
        return;
      }
      if (Date.now() - exploreStartedAt > 4 * 60 * 1000) {
        exploreRunning = false;
        exploreStatus = 'failed';
        exploreError = '探索超时（4 分钟），可重试或换个 Agent';
        return;
      }
      exploreTimer = setTimeout(tickLoop, 2500);
    };
    exploreTimer = setTimeout(tickLoop, 2500);
  }
  function parseDiscoverCandidates(raw) {
    const text = String(raw || '');
    const known = new Set(EXPLORE_CLIS);
    const seen = new Set();
    const out = [];
    const push = (cand) => {
      if (!cand || !cand.id || seen.has(cand.id) || out.length >= 8) return;
      if (agents.some((a) => a.id === cand.id)) return;
      seen.add(cand.id);
      out.push({ ...cand, added: false, addError: '' });
    };
    const mkCand = (cliRaw, nameRaw, idRaw, whyRaw) => {
      const cli = String(cliRaw || '').trim().toLowerCase();
      if (!cli) return null;
      const id = String(idRaw || '').trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40)
        || cli.replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40);
      if (!/^[a-z0-9_-]{1,40}$/.test(id)) return null;
      const cat = AGENT_CATALOG.find((c) => c.command === cli || c.id === cli || c.id === id);
      const kind = cli === 'pi' ? 'pi' : 'cli';
      const name = String(nameRaw || '').trim() || cat?.name || cli;
      const cand = { id, name, cli, kind, why: String(whyRaw || '').trim(), inferred: false };
      if (kind === 'cli') cand.config = { command: cli, args_template: cat?.args_template || (cli === 'hermes' ? '--yolo -z {prompt}' : '{prompt}'), env: cat?.env || '' };
      return cand;
    };
    const stripped = text.replace(/```[a-zA-Z]*\s*([\s\S]*?)```/g, (_m, inner) => inner);
    const start = stripped.indexOf('[');
    const end = stripped.lastIndexOf(']');
    if (start !== -1 && end > start) {
      try {
        const parsed = JSON.parse(stripped.slice(start, end + 1));
        const arr = Array.isArray(parsed) ? parsed : (Array.isArray(parsed?.candidates) ? parsed.candidates : null);
        if (arr) {
          for (const item of arr) {
            if (!item || typeof item !== 'object') continue;
            if (item.installed === false) continue;
            const cand = mkCand(item.cli, item.name, item.id, item.why);
            if (cand) push(cand);
          }
          if (out.length) return out;
        }
      } catch { /* fall through to heuristic */ }
    }
    for (const cli of EXPLORE_CLIS) {
      const re = new RegExp('(^|[^a-z0-9_-])' + cli.replace(/[-]/g, '\\-') + '($|[^a-z0-9_-])', 'i');
      const nearInstall = /已安装|installed|found|✓|✔|\/(?:usr|opt|home|Users)\/[^\s"']*|~\/\.[a-z]/i;
      if (re.test(text) && nearInstall.test(text)) {
        const cat = AGENT_CATALOG.find((c) => c.command === cli || c.id === cli);
        const cand = mkCand(cli, cat?.name, cat?.id || cli, '根据回复推断已安装');
        if (cand) { cand.inferred = true; push(cand); }
      }
    }
    return out;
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
      } else if (editKind === 'cli') {
        payload.config = { command: editCliCommand.trim(), args_template: editCliArgs.trim() || '{prompt}', env: editCliEnv.trim(), cwd: editCliCwd.trim() };
        payload.workspace = '';
        payload.session_key = '';
      }
      await api('/agents/' + id, { method: 'PATCH', body: JSON.stringify(payload) });
      editingAgent = null;
      mapPanelOpen = null;
      await Promise.all([loadAgents(), loadLinks(), loadModels()]);
    } catch (e) { toast(e.message, 'error'); }
  }
  async function deleteAgent(id) {
    await confirmDialog({ title: '删除 Agent ' + id + '？', destructive: true }, async () => {
      await api('/agents/' + id, { method: 'DELETE' });
      if (editingAgent === id) editingAgent = null;
      await Promise.all([loadAgents(), loadLinks(), loadModels()]);
      toast('已删除 Agent', 'success');
    });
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
      toast(e.message, 'error');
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
      toast('该 Agent 已停用，请先在「智能体」中启用', 'info');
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
    } catch (e) { toast(e.message, 'error'); }
  }

  async function loadApprovals() {
    try {
      pendingApprovals = await api('/approvals?status=pending');
    } catch { /* ignore */ }
  }
  async function decide(id, choice) {
    if (decidingApprovalId) return;
    decidingApprovalId = id;
    try {
      await api('/approvals/' + id + '/decide', { method: 'POST', body: JSON.stringify({ choice }) });
      await Promise.all([loadApprovals(), loadTasks(), loadStats(), loadArtifacts()]);
    } catch (e) { toast(e.message, 'error'); } finally { decidingApprovalId = ''; }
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
    } catch (e) { toast(e.message, 'error'); }
    finally { mineBusy = false; }
  }

  async function loadMined() {
    try { minedInsights = await api('/memories/mined'); } catch { minedInsights = []; }
  }

  async function loadKnowledgeBases() {
    try { knowledgeBases = await api('/knowledge/bases'); } catch { knowledgeBases = []; }
    if (selectedKbId && !knowledgeBases.some((b) => b.id === selectedKbId)) {
      selectedKbId = null;
      kbDocs = [];
      kbSegmentsByDoc = {};
      kbOpenDoc = null;
    }
  }

  async function createKnowledgeBase() {
    if (kbBusy) return;
    const name = newKbName.trim();
    if (!name) { kbMsg = '知识库名称不能为空'; return; }
    kbBusy = true;
    kbMsg = '';
    try {
      const base = await api('/knowledge/bases', { method: 'POST', body: JSON.stringify({ name, description: newKbDesc.trim() }) });
      newKbName = '';
      newKbDesc = '';
      kbMsg = '知识库已创建';
      await loadKnowledgeBases();
      selectedKbId = base.id;
      await loadKbDocuments();
      await loadStats();
    } catch (e) {
      kbMsg = e.message;
    } finally { kbBusy = false; }
  }

  async function selectKnowledgeBase(id) {
    selectedKbId = id;
    kbDocs = [];
    kbSegmentsByDoc = {};
    kbOpenDoc = null;
    kbResults = [];
    if (id) await loadKbDocuments(true);
  }

  async function deleteKnowledgeBase(id) {
    await confirmDialog({ title: '删除这个知识库？', description: '其下所有文档与分段都会一并删除。', destructive: true }, async () => {
      await api('/knowledge/bases/' + id, { method: 'DELETE' });
      if (selectedKbId === id) { selectedKbId = null; kbDocs = []; kbSegmentsByDoc = {}; kbOpenDoc = null; }
      await Promise.all([loadKnowledgeBases(), loadStats()]);
      toast('已删除知识库', 'success');
    });
  }

  async function loadKbDocuments(autoOpenFirst = false) {
    if (!selectedKbId) return;
    try { kbDocs = await api('/knowledge/bases/' + selectedKbId + '/documents'); } catch { kbDocs = []; }
    if (autoOpenFirst && kbDocs.length > 0 && !kbOpenDoc) {
      await toggleSegments(kbDocs[0].id);
    }
  }

  const KB_TEXT_EXTS = new Set(['md', 'markdown', 'txt', 'json', 'csv', 'jsonl', 'log', 'yaml', 'yml', 'xml', 'svg', 'tsv']);
  const KB_MAX_FILE_BYTES = 2 * 1024 * 1024;

  function htmlToReadableText(html) {
    const doc = new DOMParser().parseFromString(html, 'text/html');
    doc.querySelectorAll('script, style, noscript').forEach((n) => n.remove());
    const lines = [];
    const push = (s) => { const t = (s || '').replace(/\s+/g, ' ').trim(); if (t) lines.push(t); };
    const labelsIn = (el) => Array.from(el.querySelectorAll('img[alt], img[title], [title]'))
      .map((n) => (n.getAttribute('alt') || n.getAttribute('title') || '').trim())
      .filter(Boolean);
    if (doc.title) lines.push(doc.title.trim());
    const walk = (node) => {
      for (const el of node.querySelectorAll('*')) {
        const tag = el.tagName.toLowerCase();
        if (['script', 'style', 'noscript'].includes(tag)) continue;
        if (el.closest('script, style, noscript')) continue;
        if (/^h[1-6]$/.test(tag)) { push(el.textContent); continue; }
        if (tag === 'li' || tag === 'tr' || tag === 'p' || tag === 'blockquote') {
          const labels = labelsIn(el);
          push(el.textContent + (labels.length ? '（' + labels.join(' / ') + '）' : ''));
          continue;
        }
        const title = (el.getAttribute('title') || '').trim();
        if (title) push(title);
      }
    };
    walk(doc.body || doc.documentElement);
    return lines.join('\n').replace(/\n{3,}/g, '\n\n').slice(0, 400000);
  }

  async function onKbFilePick(e) {
    const input = e.currentTarget;
    const file = input.files && input.files[0];
    input.value = '';
    if (!file) return;
    if (file.size > KB_MAX_FILE_BYTES) { kbMsg = '文件超过 2MB，无法导入'; return; }
    const ext = (file.name.split('.').pop() || '').toLowerCase();
    let text = '';
    let format = ext || 'txt';
    try {
      const raw = await file.text();
      if (ext === 'html' || ext === 'htm') text = htmlToReadableText(raw);
      else if (ext === 'svg' || ext === 'xml') {
        const doc = new DOMParser().parseFromString(raw, 'text/xml');
        text = doc.documentElement ? doc.documentElement.textContent : raw;
      } else if (KB_TEXT_EXTS.has(ext)) text = raw;
      else { kbMsg = '暂不支持 .' + (ext || '?') + ' 文件（支持 .md/.txt/.html/.json/.csv 等文本文件）'; return; }
    } catch (err) { kbMsg = '读取文件失败：' + err.message; return; }
    const chars = text.trim().length;
    if (!chars) { kbMsg = '未能从 ' + file.name + ' 提取到文本'; return; }
    if (!docName.trim()) docName = file.name;
    docContent = text;
    docFileMeta = { file_name: file.name, file_size: file.size, mime_type: file.type || '', original_format: ext };
    kbMsg = '已载入 ' + file.name + '：提取 ' + chars + ' 字符（' + format + '）';
  }

  async function addKnowledgeDocument() {
    if (kbBusy || !selectedKbId) return;
    const name = docName.trim();
    const content = docContent.trim();
    if (!name) { kbMsg = '文档名不能为空'; return; }
    if (!content) { kbMsg = '文档内容不能为空'; return; }
    kbBusy = true;
    kbMsg = '';
    try {
      const doc = await api('/knowledge/bases/' + selectedKbId + '/documents', {
        method: 'POST',
        body: JSON.stringify({ name, content, data_source_type: docFileMeta ? 'upload_file' : 'paste', data_source_info: docFileMeta || {} })
      });
      docName = '';
      docContent = '';
      docFileMeta = null;
      kbMsg = doc.indexing_status === 'error'
        ? ('文档已保存，但索引失败：' + (doc.error || '未知错误'))
        : ('已添加文档并切分为 ' + (doc.segment_count ?? 0) + ' 个分段');
      kbOpenDoc = null;
      await Promise.all([loadKbDocuments(true), loadKnowledgeBases(), loadStats()]);
    } catch (e) {
      kbMsg = e.message;
    } finally { kbBusy = false; }
  }

  async function importKnowledgeSource() {
    if (kbBusy || !selectedKbId) return;
    const source = kbSource.trim();
    if (!source) { kbMsg = '请输入链接或本地路径'; return; }
    kbBusy = true;
    kbMsg = '';
    try {
      const doc = await api('/knowledge/bases/' + selectedKbId + '/documents/import', {
        method: 'POST',
        body: JSON.stringify({ source })
      });
      kbSource = '';
      kbMsg = doc.indexing_status === 'error'
        ? ('文档已保存，但索引失败：' + (doc.error || '未知错误'))
        : ('已导入「' + (doc.name || source) + '」并切分为 ' + (doc.segment_count ?? 0) + ' 个分段');
      kbOpenDoc = null;
      await loadKnowledgeBases();
      await loadKbDocuments(true);
      await loadStats();
    } catch (e) {
      kbMsg = e.message;
    } finally { kbBusy = false; }
  }

  async function deleteKnowledgeDocument(id) {
    await confirmDialog({ title: '删除这个文档？', description: '其所有分段会一并删除。', destructive: true }, async () => {
      await api('/knowledge/documents/' + id, { method: 'DELETE' });
      await Promise.all([loadKbDocuments(), loadKnowledgeBases(), loadStats()]);
      toast('已删除文档', 'success');
    });
  }

  async function toggleSegments(docId) {
    if (kbOpenDoc === docId) { kbOpenDoc = null; return; }
    kbOpenDoc = docId;
    if (!kbSegmentsByDoc[docId]) {
      try {
        const segs = await api('/knowledge/documents/' + docId + '/segments');
        kbSegmentsByDoc = { ...kbSegmentsByDoc, [docId]: segs };
      } catch {
        kbSegmentsByDoc = { ...kbSegmentsByDoc, [docId]: [] };
      }
    }
  }

  async function deleteSegment(segId) {
    await confirmDialog({ title: '删除这个分段？', destructive: true }, async () => {
      await api('/knowledge/segments/' + segId, { method: 'DELETE' });
      const next = { ...kbSegmentsByDoc };
      for (const docId of Object.keys(next)) {
        if (Array.isArray(next[docId]) && next[docId].some((s) => s.id === segId)) {
          next[docId] = next[docId].filter((s) => s.id !== segId);
        }
      }
      kbSegmentsByDoc = next;
      await Promise.all([loadKbDocuments(), loadKnowledgeBases(), loadStats()]);
      toast('已删除分段', 'success');
    });
  }

  async function retrieveKnowledge() {
    const q = kbQuery.trim();
    if (!q || kbBusy) return;
    kbBusy = true;
    try {
      const body = { query: q, top_k: selectedKb ? (Number(selectedKb.retrieval_model?.top_k) || 4) : undefined };
      if (selectedKbId) body.kb_id = selectedKbId;
      kbResults = await api('/knowledge/retrieval', { method: 'POST', body: JSON.stringify(body) });
    } catch (e) { kbResults = []; kbMsg = e.message; }
    finally { kbBusy = false; }
  }

  async function refreshAll() {
    await Promise.all([loadHealth(), loadAgents(), loadLinks(), loadModels(), loadPlugins(), loadHostMemory(), loadSessions(), loadChat(), loadApprovals(), loadStats(), loadArtifacts(), loadAgentContext()]);
    if (tab === 'console' || tab === 'dashboard' || tab === 'memory') {
      await loadTasks();
      if (tab === 'console' && selected) await openTask(selected);
    }
  }

  function switchTab(next) {
    if (tab === 'chat' && next !== 'chat') { cancelScrollAnim(); saveChatScroll(); }
    if (next === 'chat') chatMounted = true;
    tab = next;
    try { localStorage.setItem(TAB_KEY, next); } catch { /* ignore */ }
    if (next === 'console' || next === 'dashboard' || next === 'memory') {
      loadTasks();
      if (next === 'console' && selected) openTask(selected);
    }
    if (next === 'console' || next === 'dashboard') loadLinks();
    if (next === 'models') { loadModels(); loadAgents(); }
    if (next === 'memory') { loadMined(); loadKnowledgeBases(); }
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
      revealRail();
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
    if (tab === 'memory') { loadMined(); loadKnowledgeBases(); }
    // 用户滚轮/触摸接管时立刻停止圆点跳转动画并解除圆点锁定
    window.addEventListener('wheel', () => { cancelScrollAnim(); releasePin(); }, { capture: true, passive: true });
    window.addEventListener('touchstart', () => { cancelScrollAnim(); releasePin(); }, { capture: true, passive: true });
    refreshAll();
    tickTimer = setInterval(() => { nowTick = Date.now(); }, 1000);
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
      if (tab === 'console' || tab === 'dashboard' || tab === 'memory') loadTasks();
      if (tab === 'console' || tab === 'dashboard') {
        loadArtifacts();
        if (tab === 'console' && selected) openTask(selected);
      }
    }, 1500);
  });

  onDestroy(() => {
    if (timer) clearInterval(timer);
    if (tickTimer) clearInterval(tickTimer);
    if (pluginTimer) clearInterval(pluginTimer);
    cancelScrollAnim();
    if (railHideTimer) clearTimeout(railHideTimer);
  });
</script>


<header>
  <h1>Pans Agent OS</h1>
  <div class="tabs">
    <button class:active={tab === 'chat'} onclick={() => switchTab('chat')}>对话</button>
    <button class:active={tab === 'console'} onclick={() => switchTab('console')}>
      智能体{#if pendingApprovals.length}<span class="badge">{pendingApprovals.length}</span>{/if}
    </button>
    <button class:active={tab === 'memory'} onclick={() => switchTab('memory')}>记忆</button>
    <button class:active={tab === 'models'} onclick={() => switchTab('models')}>大模型</button>
    <button class:active={tab === 'plugins'} onclick={() => switchTab('plugins')}>插件</button>
    <button class:active={tab === 'dashboard'} onclick={() => switchTab('dashboard')}>纵览</button>
  </div>
</header>

{#snippet chatSidebar()}
    <div class="sidebar-head">
      <div class="sidebar-title">
        <b>对话</b>
        <span class="sidebar-caption">AGENT CHATS</span>
      </div>
      <button class="new-chat-btn" onclick={() => newSessionFor()} title="给当前 Agent 新建对话"><IconPlus class="size-4" /> 新建对话</button>
      <div class="sidebar-search">
        <IconSearch class="sidebar-search-icon" />
        <Input class="sidebar-search-input" placeholder="搜索对话…" bind:value={convSearch} />
      </div>
    </div>
    <div class="sidebar-scroll">
      <div class="sidebar-caption-row"><span class="sidebar-caption">AGENTS</span><i class="sidebar-caption-rule"></i></div>
      {#each filteredConversations as g (g.agent.id)}
        <div class="conv-group">
          <div class="conv-agent" role="button" tabindex="0" aria-expanded={!collapsedAgents[g.agent.id]} onclick={() => toggleAgentCollapse(g.agent.id)} onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggleAgentCollapse(g.agent.id); } }} title="点击展开/收起对话">
            <span class="conv-chevron">{#if collapsedAgents[g.agent.id]}<IconChevronRight class="size-3" />{:else}<IconChevronDown class="size-3" />{/if}</span>
            <span class="agent-icon sm kind-{g.agent.kind}">{kindIcon(g.agent.kind)}</span>
            <div class="conv-agent-info">
              <b>{g.agent.id} <span class="conv-count">({g.items.length})</span></b>
              <span class="muted">{kindLabel(g.agent.kind)}{#if g.agent.host} · <IconDeviceDesktop class="host-icon" /> {g.agent.host}{/if}</span>
            </div>
            <span class="status-dot" class:working={g.agent.status === 'working'} class:blocked={g.agent.status === 'blocked'} class:error={g.agent.status === 'error'} title={statusLabel(g.agent)}></span>
            <button class="ghost mini conv-add" onclick={(e) => { e.stopPropagation(); newSessionFor(g.agent.id); }} title={'给 ' + g.agent.id + ' 新建对话'}><IconPlus class="size-3.5" /></button>
          </div>
          {#if !collapsedAgents[g.agent.id]}
            <div class="conv-list">
              {#if !convSearch.trim() && chatAgent === g.agent.id && !hiddenNew[g.agent.id] && !sessions.some((s) => s.session_id === sessionId)}
                <div class="conv-row active">
                  <span class="conv-dot active" title="当前新对话"></span>
                  <button class="conv-open" onclick={() => {}}>
                    <span class="conv-title">新对话</span>
                    <span class="conv-meta"><span class="muted">待开始</span></span>
                  </button>
                  <button class="conv-del" onclick={(e) => { e.stopPropagation(); dismissNewConversation(g.agent.id); }} title="删除新对话"><IconX class="size-3.5" /></button>
                </div>
              {/if}
              {#each g.items as s (s.session_id)}
                <div class="conv-row" class:active={s.session_id === sessionId}>
                  {#if editingSessionId === s.session_id}
                    <form class="conv-rename" onsubmit={(e) => { e.preventDefault(); commitRename(s); }}>
                      <Input class="conv-rename-input" bind:value={renameValue} placeholder="对话名称" onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); cancelRename(); } }} />
                      <Button type="submit" size="xs" class="h-6 px-2 text-[11px]">保存</Button>
                      <Button type="button" variant="ghost" size="xs" class="h-6 px-2 text-[11px]" onclick={cancelRename}>取消</Button>
                    </form>
                  {:else}
                    <span class="conv-dot" class:active={s.session_id === sessionId} title={s.session_id === sessionId ? '当前对话' : '对话'}></span>
                    <button class="conv-open" onclick={() => openConversation(s)} title={sessionTitle(s)}>
                      <span class="conv-title">{sessionTitle(s)}</span>
                      <span class="conv-meta"><span class="pill mini-pill">{s.task_count}</span><span class="muted">{fmtTime(s.last_activity)}</span></span>
                    </button>
                    <DropdownMenu.Root>
                      <DropdownMenu.Trigger>
                        {#snippet child({ props })}
                          <button {...props} class="conv-more" title="更多操作" aria-label="更多操作"><IconDots class="size-3.5" /></button>
                        {/snippet}
                      </DropdownMenu.Trigger>
                      <DropdownMenu.Content align="end" class="w-32">
                        <DropdownMenu.Item onSelect={() => startRename(s)}><IconPencil class="size-3.5" /> 重命名</DropdownMenu.Item>
                        <DropdownMenu.Item variant="destructive" onSelect={() => deleteConversation(s)}><IconTrash class="size-3.5" /> 删除对话</DropdownMenu.Item>
                      </DropdownMenu.Content>
                    </DropdownMenu.Root>
                  {/if}
                </div>
              {/each}
              {#if g.items.length === 0 && !(chatAgent === g.agent.id && !sessions.some((s) => s.session_id === sessionId))}
                <div class="conv-empty muted">暂无对话</div>
              {/if}
            </div>
          {/if}
        </div>
      {/each}
      {#if filteredConversations.length === 0}
        <div class="conv-empty muted" style="padding:10px 6px">没有匹配的对话</div>
      {/if}
    </div>
  {/snippet}
{#if chatMounted}
  <div class="chat-shell" class:chat-hidden={tab !== 'chat'}>
    <aside class="chat-sidebar">
      {@render chatSidebar()}
    </aside>
    <Sheet.Root bind:open={mobileSidebarOpen}>
      <Sheet.Content side="left" class="chat-drawer gap-0 border-r border-[#333333] bg-[#222222] p-0">
        <Sheet.Title class="sr-only">对话列表</Sheet.Title>
        {@render chatSidebar()}
      </Sheet.Content>
    </Sheet.Root>

    <div class="chat-view">
      <div class="chat-head">
        <Button variant="ghost" size="icon-sm" class="chat-menu-btn" onclick={() => (mobileSidebarOpen = true)} title="对话列表" aria-label="打开对话列表">
          <IconMenu2 class="size-4" />
        </Button>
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
          <span class="agent-icon sm kind-{chatAgentObj.kind}">{kindIcon(chatAgentObj.kind)}</span>
          <span class="pill {statusClass(chatAgentObj)}">{statusLabel(chatAgentObj)}</span>
          {#if chatAgentObj.host}<span class="muted host-muted" style="font-size:12px"><IconDeviceDesktop class="host-icon" /> {chatAgentObj.host}</span>{/if}
        {/if}
        {#if chatDownstream.length}
          <span class="downstream-hint">下游 → {chatDownstream.join(' / ')}</span>
        {/if}
        <span class="muted chat-head-session">会话 {sessionId ? sessionId.slice(0, 8) : '…'}</span>
      </div>
      <div class="messages" onwheel={revealRail}>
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
                <div class="msg-actions user-actions">
                  <Tooltip.Root>
                    <Tooltip.Trigger>
                      {#snippet child({ props })}
                        <Button {...props} variant="ghost" size="icon-xs" class="msg-action-btn" onclick={() => copyTaskText(t, 'prompt')} aria-label="复制提问">
                          {#if copiedKey === 'prompt:' + t.id}<IconCheck class="size-3.5" />{:else}<IconCopy class="size-3.5" />{/if}
                        </Button>
                      {/snippet}
                    </Tooltip.Trigger>
                    <Tooltip.Content side="left">复制提问</Tooltip.Content>
                  </Tooltip.Root>
                </div>
                <div class="md-body ml-auto w-fit max-w-[82%] rounded-2xl rounded-br-md border border-gray-200 bg-gray-50 px-4 py-2.5 text-smd wrap-break-word text-gray-800 dark:border-gray-700 dark:bg-gray-800 dark:text-gray-100" onclick={handleCodeCopy}>{@html renderChatMarkdown(t.prompt)}</div>
              </div>
              {#if t.status === 'completed'}
                <div class="msg assistant">
                  <div>
                    <div class="work-dur"><IconClock class="size-3.5" /> 工作 {fmtWork(t.created_at, t.finished_at)}</div>
                    <div class="md-body min-w-0 max-w-full wrap-break-word rounded-2xl border border-gray-100 bg-transparent bg-linear-to-br from-gray-50 px-5 py-3.5 text-gray-600 prose-pre:my-2 dark:border-gray-800 dark:from-gray-800/80 dark:text-gray-300" onclick={handleCodeCopy}>{@html renderChatMarkdown(t.result || '(空回复)')}</div>
                    <div class="msg-foot">
                      <span class="meta">{t.agent_id} · {fmtTime(t.created_at)}</span>
                      <span class="msg-actions">
                        <Tooltip.Root>
                          <Tooltip.Trigger>
                            {#snippet child({ props })}
                              <Button {...props} variant="ghost" size="icon-xs" class="msg-action-btn" onclick={() => copyTaskText(t, 'result')} aria-label="复制回答">
                                {#if copiedKey === 'result:' + t.id}<IconCheck class="size-3.5" />{:else}<IconCopy class="size-3.5" />{/if}
                              </Button>
                            {/snippet}
                          </Tooltip.Trigger>
                          <Tooltip.Content>复制回答</Tooltip.Content>
                        </Tooltip.Root>
                        <Tooltip.Root>
                          <Tooltip.Trigger>
                            {#snippet child({ props })}
                              <Button {...props} variant="ghost" size="icon-xs" class="msg-action-btn" onclick={() => retryTask(t)} disabled={retrying} aria-label="重试">
                                <IconRefresh class="size-3.5" />
                              </Button>
                            {/snippet}
                          </Tooltip.Trigger>
                          <Tooltip.Content>重试（重新发送给 {t.agent_id}）</Tooltip.Content>
                        </Tooltip.Root>
                      </span>
                    </div>
                  </div>
                </div>
              {:else if t.status === 'failed' || t.status === 'cancelled' || t.status === 'interrupted'}
                <div class="msg assistant">
                  <div>
                    <div class="msg-error">{t.error || t.status}</div>
                    <div class="msg-foot">
                      <span class="meta">{t.agent_id} · {t.status}</span>
                      <span class="msg-actions">
                        <Tooltip.Root>
                          <Tooltip.Trigger>
                            {#snippet child({ props })}
                              <Button {...props} variant="ghost" size="icon-xs" class="msg-action-btn" onclick={() => retryTask(t)} disabled={retrying} aria-label="重试">
                                <IconRefresh class="size-3.5" />
                              </Button>
                            {/snippet}
                          </Tooltip.Trigger>
                          <Tooltip.Content>重试</Tooltip.Content>
                        </Tooltip.Root>
                        {#if t.status === 'interrupted' && t.resumable}
                          <Tooltip.Root>
                            <Tooltip.Trigger>
                              {#snippet child({ props })}
                                <Button {...props} variant="ghost" size="icon-xs" class="msg-action-btn" onclick={() => resumeTask(t)} disabled={resuming} aria-label="从断点继续">
                                  <IconPlayerPlay class="size-3.5" />
                                </Button>
                              {/snippet}
                            </Tooltip.Trigger>
                            <Tooltip.Content>从断点继续（保留已完成的工具调用）</Tooltip.Content>
                          </Tooltip.Root>
                        {/if}
                      </span>
                    </div>
                  </div>
                </div>
              {:else}
                <div class="msg assistant">
                  <div>
                    <div class="running-line">
                      <span class="breath-dot" aria-hidden="true"></span>
                      <span class="running-text">{t.status === 'queued' ? '排队中' : t.status === 'waiting_approval' ? '等待审批' : t.status === 'cancelling' ? '停止中' : '运行中'}</span>
                      <b class="running-elapsed">{elapsedLabel(t.created_at, nowTick)}</b>
                      <span class="typing"><i></i><i></i><i></i></span>
                    </div>
                    <div class="meta">{t.agent_id}{chatActivity ? ' · ' + chatActivity : ' · 正在处理'}</div>
                  </div>
                </div>
              {/if}
            {/snippet}
          </SvelteVirtualChat>
        {/if}
      </div>
      {#if chatTasks.length > 0 && !chatAtBottom}
        <button type="button" class="scroll-bottom-btn" onclick={scrollToBottomSmooth} title="回到底部" aria-label="回到底部">
          <IconArrowDown class="size-4" />
        </button>
      {/if}
      {#if chatTasks.length > 0}
        <div class="msg-rail" class:visible={railVisible} title="每个灰点代表一次提问，点击跳转">
          {#each chatTasks as t, i (t.id)}
            <button type="button" class={`rail-dot ${i === activeUserMsg ? 'active' : ''}`} onclick={() => scrollToUserMsg(i)} title={t.prompt.slice(0, 40)} aria-label={`第 ${i + 1} 次提问`}></button>
          {/each}
        </div>
      {/if}
      <div
        class="chat-composer relative flex items-center rounded-xl border bg-transparent transition-colors focus-within:border-gray-400 dark:border-gray-700 dark:focus-within:border-gray-500"
      >
        <textarea
          class="chat-input relative max-h-[8lh] w-full resize-none overflow-x-hidden overflow-y-auto rounded-none border-0 bg-transparent px-3 py-2.5 pr-12 leading-[22px] text-gray-900 outline-hidden placeholder:text-gray-400 focus:ring-0 focus-visible:ring-0 dark:text-gray-100"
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
                class="chat-stop-btn btn absolute bottom-2 right-2 size-8 self-end rounded-full p-0 transition-none focus:ring-0 focus-visible:ring-0 sm:size-7"
                onclick={stopChatTask}
                disabled={stopping}
                title={stopping ? '停止中…' : '停止当前任务'}
                aria-label="停止任务"
              >
                {#if stopping}
                  <span class="pans-spin" aria-hidden="true"></span>
                {:else}
                  <IconPlayerStopFilled class="size-3.5" />
                {/if}
              </button>
            {:else}
              <button
                type="button"
                onclick={() => { if (!chatActive) sendChat(); }}
                class="chat-send-btn btn absolute bottom-2 right-2 size-8 self-end rounded-full p-0 transition-none focus:ring-0 focus-visible:ring-0 sm:size-7"
                disabled={sending || !chatInput.trim()}
                title={sending ? '发送中…' : '发送'}
                aria-label="发送消息"
              >
                {#if sending}
                  <span class="pans-spin" aria-hidden="true"></span>
                {:else}
                  <IconArrowUp class="size-4" />
                {/if}
              </button>
            {/if}
      </div>
        <div class="hint session-row">
          <span class="hint-tail">Enter 发送, Shift+Enter 换行 · 发送给 <b>{chatAgent}</b></span>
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
          <span class="muted" style="font-size:12px">每 3 秒采样 · 保留最近 15 分钟 · 刷新 {hostMem?.sampled_at ? fmtClock(hostMem.sampled_at) : '…'}</span>
        </div>
        <div class="mem-grid">
          {#each hostMem.hosts || [] as host (host.name)}
            <div class="mem-card">
              <div class="mem-head">
                <div class="row" style="gap:7px">
                  <b><IconDeviceDesktop class="host-icon" /> {host.name}</b>
                  <span class="pill {host.online ? 'status-idle' : 'status-error'}">{host.online ? 'online' : 'offline'}</span>
                  {#if host.target}<span class="muted" style="font-size:12px">{host.target}</span>{/if}
                </div>
                <span class="muted" style="font-size:12px">{host.updated_at ? fmtClock(host.updated_at) : '—'}</span>
              </div>
              {#if host.online}
                <div class="mem-body">
                  <div class="mem-ring">
                    <Gauge percent={host.used_percent || 0} color={memColor(host.used_percent)} size={112} text={(host.used_percent || 0).toFixed(1) + '%'} sub="内存占用" />
                  </div>
                  <div class="mem-spark">
                    <div class="row" style="justify-content:space-between;font-size:12px">
                      <span><b style="color:{memColor(host.used_percent)}">{fmtBytes(host.used_bytes)}</b> <span class="muted">/ {fmtBytes(host.total_bytes)}</span></span>
                      <span class="muted">可用 {fmtBytes(host.available_bytes)}</span>
                    </div>
                    <Spark points={host.history || []} color={memColor(host.used_percent)} height={92} />
                    <div class="row" style="justify-content:space-between;font-size:12px;color:#c1c1c1">
                      <span>{(host.history || []).length > 0 ? fmtClock(host.history[0].t) : ''}</span>
                      <span>峰值 {(host.history || []).reduce((m, p) => Math.max(m, Number(p.used_percent || 0)), 0).toFixed(1)}%</span>
                      <span>现在 {fmtClock(host.updated_at)}</span>
                    </div>
                    {#if host.swap_total_bytes > 0}
                      <div class="row" style="margin-top:4px;font-size:12px;gap:6px">
                        <span class="muted">Swap</span>
                        <div class="hbar-track" style="flex:1"><div class="hbar-fill" style="width:{Math.min(100, host.swap_total_bytes ? host.swap_used_bytes / host.swap_total_bytes * 100 : 0)}%;background:{CHART_COLORS[3]}"></div></div>
                        <span class="muted">{fmtBytes(host.swap_used_bytes)} / {fmtBytes(host.swap_total_bytes)}</span>
                      </div>
                    {/if}
                  </div>
                </div>
              {:else}
                <div class="mem-offline">
                  <svg viewBox="0 0 100 100" width="90" height="90">
                    <circle cx="50" cy="50" r="40" fill="none" stroke="#333333" stroke-width="9" />
                    <text x="50" y="56" text-anchor="middle" fill={chartStatusColors().danger} font-size="22">!</text>
                  </svg>
                  <div class="muted" style="font-size:12px">离线：{host.error || '无法采样'}</div>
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
              <Donut segments={taskDonut} total={taskDonut.reduce((s, x) => s + x.value, 0)} label="任务" />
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
            <Donut segments={agentDonut} total={agents.length} label="Agent" />
            <div class="chart-legend">
              {#each agentDonut as seg (seg.label)}
                <div class="legend-row"><span class="legend-dot" style="background:{seg.color}"></span><span class="legend-label">{seg.label}</span><span class="legend-val">{seg.value}</span><span class="muted">{seg.pct}%</span></div>
              {/each}
            </div>
          </div>
          <div class="agent-dots">
            {#each agents as a (a.id)}
              <button class="agent-dot" onclick={() => dispatchTo(a)} title={a.name + ' · ' + kindLabel(a.kind) + ' · ' + statusLabel(a)}>
                <span class="agent-dot-ring" style="border-color:{a.status === 'working' ? chartStatusColors().info : a.status === 'blocked' ? chartStatusColors().warning : a.status === 'error' ? chartStatusColors().danger : chartStatusColors().success}">{kindIcon(a.kind)}</span>
                <span class="agent-dot-name">{a.id}</span>
                <span class="agent-dot-bar"><span style="width:{a.status === 'working' ? 100 : a.status === 'blocked' ? 65 : a.status === 'error' ? 100 : 25}%;background:{a.status === 'working' ? chartStatusColors().info : a.status === 'blocked' ? chartStatusColors().warning : a.status === 'error' ? chartStatusColors().danger : chartStatusColors().success}"></span></span>
              </button>
            {/each}
          </div>
        </section>

        <section class="chart-card">
          <h2>关键指标</h2>
          <Bars bars={metricBars} max={metricMax} />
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
              <Bars bars={agentContext.agents.map((a, i) => ({ label: a.name, value: Number(a.usage_pct) || 0, sub: a.model || '默认模型', color: a.status === 'critical' ? chartStatusColors().danger : a.status === 'warn' ? chartStatusColors().warning : CHART_COLORS[i % CHART_COLORS.length] }))} max={100} format={(v) => Math.round(v) + '%'} />
              <div class="chart-legend" style="margin-top:8px">
                {#each agentContext.agents as a (a.agent_id)}
                  <div class="legend-row"><span class="legend-dot" style="background:{a.status === 'critical' ? chartStatusColors().danger : a.status === 'warn' ? chartStatusColors().warning : chartStatusColors().success}"></span><span class="legend-label" title={a.model || '默认模型'}>{a.name}</span><span class="legend-val">{fmtCtx(a.used_tokens)} / {fmtCtx(a.context_limit)} · {a.messages} 条 · 约剩 {a.turns_left} 轮</span></div>
                {/each}
              </div>
            {/if}
          </section>
        <section class="chart-card">
          <h2>模型服务</h2>
          <div class="chart-row">
            <Donut segments={modelDonut} total={modelSummary.models} label="模型" />
            <div class="chart-legend">
              <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">端点数</span><span class="legend-val">{modelSummary.endpoints}</span></div>
              <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">在线</span><span class="legend-val">{modelSummary.online}</span></div>
              <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[4]}"></span><span class="legend-label">正在调用</span><span class="legend-val">{modelSummary.active}</span></div>
            </div>
          </div>
          <div style="margin-top:8px">
            <Bars bars={[{label:'端点',v:modelSummary.endpoints,c:CHART_COLORS[0]},{label:'在线',v:modelSummary.online,c:CHART_COLORS[1]},{label:'模型',v:modelSummary.models,c:CHART_COLORS[3]},{label:'调用中',v:modelSummary.active,c:CHART_COLORS[2]}].map((m) => ({ label: m.label, value: m.v, color: m.c }))} max={Math.max(1, modelSummary.endpoints + modelSummary.models)} />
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
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">网关</span><span class="legend-val" title={magpie?.url}>{magpie?.url}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">模型</span><span class="legend-val">{magpie?.model_count || 0}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[3]}"></span><span class="legend-label">30天调用</span><span class="legend-val">{magpie?.usage?.calls || 0}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">成本</span><span class="legend-val">${Number(magpie?.usage?.cost || 0).toFixed(2)}</span></div>
              </div>
              <div class="bars" style="flex:1;min-width:240px">
                <Bars bars={magpieUsageBars} max={magpieUsageMax} />
              </div>
            </div>
            <div style="margin-top:8px">
              {#if (magpie?.agents || []).length === 0}
                <span class="muted">暂无 Agent 接入</span>
              {:else}
                <Bars bars={(magpie?.agents || []).slice(0, 6).map((ag, i) => ({ label: ag.name, value: 100, sub: ag.model, color: CHART_COLORS[i % CHART_COLORS.length] }))} max={100} format={(v) => ''} labelWidth={116} />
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
            <Bars bars={tasksByAgentBars} max={tasksByAgentMax} />
          {/if}
        </section>

        <section class="chart-card">
          <h2>Agent 主机分布</h2>
          {#if hostBars.length === 0}
            <span class="muted">暂无 Agent</span>
          {:else}
            <Bars bars={hostBars} max={hostMax} />
          {/if}
        </section>

        <section class="chart-card">
          <h2>产物大小</h2>
          {#if artifactsBars.length === 0}
            <span class="muted">暂无产物</span>
          {:else}
            <Bars bars={artifactsBars} max={artifactsMax} format={(v) => fmtBytes(v)} />
          {/if}
        </section>

        <section class="chart-card">
          <h2>运行健康</h2>
          <div class="health-rings">
            {#each healthRings as r (r.label)}
              <div class="health-ring-card">
                <Gauge percent={r.ok ? 100 : 18} color={r.ok ? r.okColor : r.badColor} size={86} textColor={r.ok ? r.okColor : r.badColor}>
                  {#if r.ok}<IconCheck size={28} stroke={2.2} />{:else}<IconX size={28} stroke={2.2} />{/if}
                </Gauge>
                <span class="muted" style="font-size:12px">{r.label}</span>
                <b style="font-size:12px;color:{r.ok ? r.okColor : r.badColor}">{r.ok ? '正常' : '异常'}</b>
              </div>
            {/each}
            <div class="health-ring-card">
              <Gauge percent={pendingApprovals.length / Math.max(1, pendingApprovals.length + 1) * 100} color={chartStatusColors().warning} size={86} text={pendingApprovals.length} />
              <span class="muted" style="font-size:12px">待审批</span>
              <b style="font-size:12px">{pendingApprovals.length ? '需处理' : '无'}</b>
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
              <Donut segments={modelStatusDonut} total={modelSummary.endpoints} label="端点" />
              <div class="chart-legend">
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">在线</span><span class="legend-val">{modelSummary.online}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[4]}"></span><span class="legend-label">离线</span><span class="legend-val">{Math.max(0, modelSummary.endpoints - modelSummary.online)}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[3]}"></span><span class="legend-label">现存模型</span><span class="legend-val">{modelSummary.models}</span></div>
                <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">正在调用</span><span class="legend-val">{modelSummary.active}</span></div>
              </div>
            </div>
          </section>
          <section class="chart-card">
            <h2>分配概览</h2>
            <div class="chart-row">
              <Donut segments={modelAssignDonut} total={agents.length} label="Agent" />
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
              <Bars bars={endpointLatencyBars} max={endpointLatencyMax} format={(v) => Math.round(v) + ' ms'} />
            {/if}
          </section>
          <section class="chart-card">
            <h2>模型上下文窗口</h2>
            {#if modelCtxBars.length === 0}
              <span class="muted">暂无模型</span>
            {:else}
              <Bars bars={modelCtxBars} max={modelCtxMax} format={(v) => fmtCtx(v)} />
            {/if}
          </section>
        </div>
      </section>

      <section class="chart-card">
        <h2>正在调用（实时）</h2>
        {#if activeEndpointBars.length > 0}
          <div style="margin-bottom:10px">
            <Bars bars={activeEndpointBars} max={activeEndpointMax} />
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
              <span>Agent <b>{c.agent_id}</b>{#if c.agent_host} <span class="muted"><IconDeviceDesktop class="host-icon" /> {c.agent_host}</span>{/if}</span>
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
        <div class="muted" style="font-size:12px;margin-top:6px">扫描范围：本机局域网 /24 + 环境变量 MODEL_SCAN_HOSTS（Tailscale/指定主机）；端口列表来自 MODEL_SCAN_PORTS。</div>
      </section>

      <section class="chart-card">
        <h2>Agent 模型分配</h2>
        <Table.Root>
          <Table.Header>
            <Table.Row>
              <Table.Head>Agent</Table.Head>
              <Table.Head>状态</Table.Head>
              <Table.Head>分配模型</Table.Head>
              <Table.Head></Table.Head>
            </Table.Row>
          </Table.Header>
          <Table.Body>
            {#each agents as a (a.id)}
              <Table.Row>
                <Table.Cell>
                  <div class="assign-agent-cell">
                    <div class="agent-icon sm kind-{a.kind}">{kindIcon(a.kind)}</div>
                    <div>
                      <b>{a.id}</b>
                      <div class="muted" style="font-size:12px">{a.name} · {kindLabel(a.kind)}{#if a.host} · <IconDeviceDesktop class="host-icon" /> {a.host}{/if}{#if a.kind !== 'pi' && a.kind !== 'root'} · 记录用{/if}</div>
                    </div>
                  </div>
                </Table.Cell>
                <Table.Cell><span class="pill {statusClass(a)}">{statusLabel(a)}</span></Table.Cell>
                <Table.Cell>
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
                </Table.Cell>
                <Table.Cell>
                  {#if a.model_endpoint_id}
                    <Button variant="ghost" size="xs" class="h-6 px-2 text-[11px]" onclick={() => assignModel(a.id, '')}>清除</Button>
                  {/if}
                </Table.Cell>
              </Table.Row>
            {/each}
          </Table.Body>
        </Table.Root>
        <div class="muted" style="font-size:12px;margin-top:8px">`pi` 类 Agent 每次任务启动时注入所选模型（写入 pi-agent/models.json 的 pans-* provider 并传 --provider/--model）；White（root）分配模型后进入 LLM 工具循环（当前 qwen4，全权限工具），未分配模型时是确定性 shell/JSON 执行器；hermes / Herdr 的模型由各自 harness 配置管理，这里仅记录分配用于统计和后续编排。</div>
      </section>

      <section class="chart-card">
        <h2>局域网模型（现存 / 正在调用）</h2>
        {#if modelsEndpoints.length === 0}
          <span class="muted">还没有发现模型。点「扫描局域网」或手动添加端点。</span>
        {:else}
          <div class="chart-grid">
            {#each modelsEndpoints as ep (ep.id)}
              {@const totalActive = (ep.active_tasks || 0) + (ep.active_requests || 0)}
              <div class="mem-card" class:offline={ep.status !== 'online'}>
                <div class="mem-head">
                  <div class="row" style="gap:6px;flex-wrap:wrap">
                    {#if ep.machine}<span class="pill machine-pill"><IconDeviceDesktop class="host-icon" /> {ep.machine}</span>{/if}
                    <b>{ep.name || ep.base_url}</b>
                    <span class="pill {ep.status === 'online' ? 'status-idle' : 'status-error'}">{ep.status}</span>
                    {#if ep.latency_ms}<span class="muted" style="font-size:12px">{ep.latency_ms} ms</span>{/if}
                    <span class="pill">{ep.source}</span>
                  </div>
                  <div class="row" style="gap:5px">
                    <button class="ghost mini outline-btn" onclick={() => editEndpoint(ep)}>标注机器</button>
                    <button class="ghost mini outline-btn" onclick={() => deleteModelEndpoint(ep.id)}>移除</button>
                  </div>
                </div>
                <div class="row" style="gap:10px;align-items:center">
                  <Gauge percent={totalActive > 0 ? 100 : 30} color={totalActive > 0 ? chartStatusColors().info : chartStatusColors().success} size={86} text={totalActive} sub="正在调用" />
                  <div style="flex:1;min-width:150px">
                    <div class="muted" style="font-size:12px;word-break:break-all">{ep.base_url}</div>
                    <div class="muted" style="font-size:12px;margin-top:3px">内核任务 {ep.active_tasks || 0} · 服务端活跃 {ep.active_requests || 0}</div>
                    {#if (ep.assigned_agents || []).length}
                      <div class="muted" style="font-size:12px;margin-top:3px">已分配: {ep.assigned_agents.map((x) => x.id + (x.host ? '@' + x.host : '') + (x.status === 'working' ? ' (运行中)' : '')).join('、')}</div>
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
                          <span class="pill">{ag.id}{#if ag.status === 'working'}<IconBolt size={11} style="vertical-align:-1px" />{/if}</span>
                        {/each}
                        <div class="hbar-track" style="flex:1;min-width:52px"><div class="hbar-fill" style="width:{Math.min(100, m.context_length ? m.context_length / Math.max(1, modelCtxMax) * 100 : 0)}%;background:{CHART_COLORS[0]}"></div></div>
                      </div>
                    {/each}
                  </div>
                {:else}
                  <span class="muted" style="font-size:12px">该端点未返回模型列表</span>
                {/if}
                {#if ep.last_error}<div class="muted" style="font-size:12px;color:#f45a52">{ep.last_error}</div>{/if}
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
              <Gauge percent={herdrRingPct} color={herdrColor} size={92} text={herdr?.core_version || 'N/A'} sub="核心版本" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">类型</span><span class="legend-val">{herdrEntry?.manifest?.kind || 'terminal-agent-core'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">上游</span><span class="legend-val">{herdrEntry?.manifest?.upstream || 'herdrdev/herdr'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新版本</span><span class="legend-val">{herdr?.latest_version || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{herdrColor}"></span><span class="legend-label">状态</span><span class="legend-val">{herdr?.update_available ? '可更新' : herdr?.core_installed ? '正常' : '未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">核心路径：{herdr?.core_bin || '—'}{#if herdr?.checked_at} · 检查于 {fmtClock(Date.parse(herdr.checked_at))}{/if}</div>
                {#if herdr?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {herdr.last_error}</div>{/if}
                {#if pluginMsg.herdr}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg.herdr}</div>{/if}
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
              <Gauge percent={magpieRingPct} color={magpieColor} size={92} text={magpie?.cli_version || 'N/A'} sub="CLI 版本" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">网关</span><span class="legend-val" title={magpie?.url}>{magpie?.url || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">模型数</span><span class="legend-val">{magpie?.model_count || 0}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新版本</span><span class="legend-val">{magpie?.latest_version || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{magpieColor}"></span><span class="legend-label">状态</span><span class="legend-val">{magpie?.update_available ? '可更新' : magpie?.online ? '正常' : '离线'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">CLI：{magpie?.cli_bin || 'magpie'}{#if magpie?.checked_at} · 检查于 {fmtClock(Date.parse(magpie.checked_at))}{/if}</div>
                {#if magpie?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {magpie.last_error}</div>{/if}
                {#if pluginMsg.magpie}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg.magpie}</div>{/if}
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
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Obscura <span class="muted map-sub">· 无头浏览器引擎（Agent 网页渲染）</span></h2>
              <span class="pill {obscuraEntry?.enabled === false ? 'status-error' : (obscura?.cdp_online ? 'status-idle' : 'status-error')}">{obscuraEntry?.enabled === false ? '已停用' : obscura?.cdp_online ? 'CDP 在线' : 'CDP 离线'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <Gauge percent={obscuraRingPct} color={obscuraColor} size={92} text={obscura?.version || 'N/A'} sub="引擎版本" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">类型</span><span class="legend-val">{obscuraEntry?.manifest?.kind || 'headless-browser'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">上游</span><span class="legend-val">{obscuraEntry?.manifest?.upstream || 'h4ckf0r0day/obscura'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新版本</span><span class="legend-val">{obscura?.latest_version || '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{obscuraColor}"></span><span class="legend-label">状态</span><span class="legend-val">{obscura?.update_available ? '可更新' : obscura?.installed ? '正常' : '未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">引擎：{obscura?.bin || 'obscura'} · CDP：{obscura?.cdp_url || '—'}{#if obscura?.checked_at} · 检查于 {fmtClock(Date.parse(obscura.checked_at))}{/if}</div>
                {#if obscura?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {obscura.last_error}</div>{/if}
                {#if pluginMsg.obscura}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg.obscura}</div>{/if}
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('obscura')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('obscura')} disabled={pluginBusy}>升级引擎</button>
              <button class="ghost mini" onclick={() => togglePlugin('obscura', obscuraEntry?.enabled === false)} disabled={pluginBusy}>{obscuraEntry?.enabled === false ? '启用' : '停用'}</button>
            </div>
          </section>
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Nanochat <span class="muted map-sub">· Karpathy LLM 训练 harness</span></h2>
              <span class="pill {nanochatEntry?.enabled === false ? 'status-error' : (nanochat?.installed ? (nanochat?.update_available ? 'status-working' : 'status-idle') : 'status-error')}">{nanochatEntry?.enabled === false ? '已停用' : nanochat?.installed ? (nanochat?.update_available ? '可更新' : '已就绪') : '未安装'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <Gauge percent={nanochatRingPct} color={nanochatColor} size={92} text={nanochat?.commit ? String(nanochat.commit).slice(0, 7) : 'N/A'} sub="源码 commit" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">类型</span><span class="legend-val">{nanochatEntry?.manifest?.kind || 'llm-training-harness'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">上游</span><span class="legend-val">{nanochatEntry?.manifest?.upstream || 'karpathy/nanochat'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新提交</span><span class="legend-val" title={nanochat?.latest_commit || ''}>{nanochat?.latest_commit ? String(nanochat.latest_commit).slice(0, 7) : '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{nanochatColor}"></span><span class="legend-label">状态</span><span class="legend-val">{nanochat?.installed ? (nanochat?.update_available ? '源码可更新' : '源码已就绪') : '源码未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">源码目录：{nanochat?.dir || '—'} · uv：{nanochat?.uv_version || '未安装'} · venv：{nanochat?.venv ? '已创建' : '未创建'}{#if nanochat?.checked_at} · 检查于 {fmtClock(Date.parse(nanochat.checked_at))}{/if}</div>
                {#if nanochat?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {nanochat.last_error}</div>{/if}
                {#if pluginMsg.nanochat}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg.nanochat}</div>{/if}
                <div class="muted" style="font-size:12px;margin-top:4px">当前只做源码管理与版本检查；训练 / 推理接口后续接入。</div>
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('nanochat')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('nanochat')} disabled={pluginBusy}>{nanochat?.installed ? '同步源码' : '安装源码'}</button>
              <button class="ghost mini" onclick={() => togglePlugin('nanochat', nanochatEntry?.enabled === false)} disabled={pluginBusy}>{nanochatEntry?.enabled === false ? '启用' : '停用'}</button>
            </div>
          </section>
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Autoresearch <span class="muted map-sub">· Karpathy 自动研究 harness</span></h2>
              <span class="pill {autoresearchEntry?.enabled === false ? 'status-error' : (autoresearch?.installed ? (autoresearch?.update_available ? 'status-working' : 'status-idle') : 'status-error')}">{autoresearchEntry?.enabled === false ? '已停用' : autoresearch?.installed ? (autoresearch?.update_available ? '可更新' : '已就绪') : '未安装'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <Gauge percent={autoresearchRingPct} color={autoresearchColor} size={92} text={autoresearch?.commit ? String(autoresearch.commit).slice(0, 7) : 'N/A'} sub="源码 commit" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">类型</span><span class="legend-val">{autoresearchEntry?.manifest?.kind || 'autonomous-research-harness'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">上游</span><span class="legend-val">{autoresearchEntry?.manifest?.upstream || 'karpathy/autoresearch'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新提交</span><span class="legend-val" title={autoresearch?.latest_commit || ''}>{autoresearch?.latest_commit ? String(autoresearch.latest_commit).slice(0, 7) : '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{autoresearchColor}"></span><span class="legend-label">状态</span><span class="legend-val">{autoresearch?.installed ? (autoresearch?.update_available ? '源码可更新' : '源码已就绪') : '源码未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">源码目录：{autoresearch?.dir || '—'} · uv：{autoresearch?.uv_version || '未安装'} · venv：{autoresearch?.venv ? '已创建' : '未创建'}{#if autoresearch?.checked_at} · 检查于 {fmtClock(Date.parse(autoresearch.checked_at))}{/if}</div>
                {#if autoresearch?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {autoresearch.last_error}</div>{/if}
                {#if pluginMsg.autoresearch}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg.autoresearch}</div>{/if}
                <div class="muted" style="font-size:12px;margin-top:4px">当前只做源码管理与版本检查；实验 / 训练接口后续接入。</div>
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('autoresearch')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('autoresearch')} disabled={pluginBusy}>{autoresearch?.installed ? '同步源码' : '安装源码'}</button>
              <button class="ghost mini" onclick={() => togglePlugin('autoresearch', autoresearchEntry?.enabled === false)} disabled={pluginBusy}>{autoresearchEntry?.enabled === false ? '启用' : '停用'}</button>
            </div>
          </section>
          <section class="chart-card">
            <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
              <h2>Pi Web <span class="muted map-sub">· Pi coding agent Web UI</span></h2>
              <span class="pill {piWeb?.running ? 'status-idle' : (piWebEntry?.enabled === false ? 'status-error' : (piWeb?.installed ? (piWeb?.update_available ? 'status-working' : 'status-idle') : 'status-error'))}">{piWeb?.running ? '运行中' : piWebEntry?.enabled === false ? '已停用' : piWeb?.installed ? (piWeb?.update_available ? '可更新' : '已就绪') : '未安装'}</span>
            </div>
            <div class="row" style="gap:14px;align-items:center;flex-wrap:wrap">
              <Gauge percent={piWebRingPct} color={piWebColor} size={92} text={piWeb?.commit ? String(piWeb.commit).slice(0, 7) : 'N/A'} sub="源码 commit" />
              <div style="flex:1;min-width:220px">
                <div class="chart-legend">
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[0]}"></span><span class="legend-label">类型</span><span class="legend-val">{piWebEntry?.manifest?.kind || 'coding-agent-web-ui'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[1]}"></span><span class="legend-label">上游</span><span class="legend-val">{piWebEntry?.manifest?.upstream || 'agegr/pi-web'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{CHART_COLORS[2]}"></span><span class="legend-label">最新提交</span><span class="legend-val" title={piWeb?.latest_commit || ''}>{piWeb?.latest_commit ? String(piWeb.latest_commit).slice(0, 7) : '—'}</span></div>
                  <div class="legend-row"><span class="legend-dot" style="background:{piWebColor}"></span><span class="legend-label">状态</span><span class="legend-val">{piWeb?.installed ? (piWeb?.update_available ? '源码可更新' : '源码已就绪') : '源码未安装'}</span></div>
                </div>
                <div class="muted" style="font-size:12px;margin-top:6px;word-break:break-all">源码目录：{piWeb?.dir || '—'} · node_modules：{piWeb?.node_modules ? '已安装' : '未安装'}{#if piWeb?.checked_at} · 检查于 {fmtClock(Date.parse(piWeb.checked_at))}{/if}</div>
                {#if piWeb?.last_error}<div class="muted" style="font-size:12px;color:#f45a52">· {piWeb.last_error}</div>{/if}
                {#if pluginMsg['pi-web']}<div class="muted" style="font-size:12px;color:#56e3c2">· {pluginMsg['pi-web']}</div>{/if}
                <div class="muted" style="font-size:12px;margin-top:4px">
                  {#if piWeb?.running}
                    运行地址：<a href={piWeb?.url || ''} target="_blank" rel="noopener" style="color:#57a1f9">{piWeb?.url || ''}</a>
                  {:else if piWeb?.installed}
                    Web UI 未运行 · 端口 {piWeb?.url ? piWeb.url.split(':').pop() : '30141'}，点「启动 UI」运行
                  {:else}
                    源码未安装；安装后需在源码目录 npm install &amp;&amp; npm run build 才能启动
                  {/if}
                </div>
              </div>
            </div>
            <div class="row" style="gap:6px;margin-top:8px;flex-wrap:wrap">
              <button class="ghost mini" onclick={() => checkPlugin('pi-web')} disabled={pluginBusy}>检查更新</button>
              <button class="mini" onclick={() => updatePlugin('pi-web')} disabled={pluginBusy}>{piWeb?.installed ? '同步源码' : '安装源码'}</button>
              <button class="ghost mini" onclick={() => togglePlugin('pi-web', piWebEntry?.enabled === false)} disabled={pluginBusy}>{piWebEntry?.enabled === false ? '启用' : '停用'}</button>
              <button class="mini" onclick={startPiWeb} disabled={pluginBusy || !piWeb?.installed || piWeb?.running}>启动 UI</button>
              <button class="ghost mini" onclick={stopPiWeb} disabled={pluginBusy || !piWeb?.running}>停止 UI</button>
              {#if piWeb?.running}<a class="ghost mini" href={piWeb?.url || ''} target="_blank" rel="noopener">打开 Pi Web</a>{/if}
            </div>
          </section>
        </div>
      </section>
      <section style="margin-top:14px">
        <GitBestSection getToken={() => token} />
      </section>
    </div>
  </div>
{:else if tab === 'memory'}
  <div class="console-view">
    <div class="dash">
      <section>
        <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
          <h2>记忆 <span class="muted map-sub">· 本地 PostgreSQL · 向量 + 关键词混合检索（RRF 融合）</span></h2>
          <div class="row" style="gap:6px;flex-wrap:wrap">
            <span class="pill status-idle">共 {Number(stats?.memories || 0)} 条</span>
            <span class="pill">已向量化 {Number(stats?.memories_embedded || 0)}</span>
            <span class="pill">类型 {Object.keys(stats?.memory_types || {}).length}</span>
          </div>
        </div>
        <div class="chart-grid" style="margin-top:10px">
          <section class="chart-card kb-card" style="grid-column: 1 / -1">
            <div class="row" style="justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px">
              <h2 style="margin:0">知识库 <span class="muted map-sub">· 知识库 → 文档 → 分段：自动切分并向量化，Agent 可通过 memory_search 检索</span></h2>
              <span class="pill status-idle">{knowledgeBases.length} 个知识库</span>
            </div>
            <div class="kb-create-row">
              <Input bind:value={newKbName} placeholder="知识库名称（必填）" onkeydown={(e) => e.key === 'Enter' && createKnowledgeBase()} />
              <Input bind:value={newKbDesc} placeholder="描述（可选）" onkeydown={(e) => e.key === 'Enter' && createKnowledgeBase()} />
              <Button type="button" onclick={createKnowledgeBase} disabled={kbBusy || !newKbName.trim()}>{kbBusy ? '处理中…' : '新建知识库'}</Button>
            </div>
            {#if knowledgeBases.length === 0}
              <div class="mem-empty" style="margin-top:10px">先新建一个知识库，再添加文档；添加时会自动切分成段并写入向量库，Agent 也可通过 memory_search 检索。</div>
            {:else}
              <div class="kb-base-list">
                {#each knowledgeBases as b (b.id)}
                  <div class="kb-base-pill" class:active={b.id === selectedKbId} role="button" tabindex="0"
                       onclick={() => selectKnowledgeBase(b.id)}
                       onkeydown={(e) => (e.key === 'Enter' || e.key === ' ') && selectKnowledgeBase(b.id)}>
                    <b>{b.name}</b>
                    <span class="muted" style="font-size:12px">文档 {b.document_count || 0} · 分段 {b.segment_count || 0}</span>
                    <button type="button" class="ghost mini" onclick={(e) => { e.stopPropagation(); deleteKnowledgeBase(b.id); }}>删除</button>
                  </div>
                {/each}
              </div>
            {/if}
            {#if selectedKb}
              <div class="kb-selected">
                <div class="row" style="justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px">
                  <b style="font-size:var(--type-ui)">{selectedKb.name}</b>
                  <span class="muted" style="font-size:12px">
                    文档 {selectedKb.document_count || 0} · 分段 {selectedKb.segment_count || 0} · 检索 top_k {Number(selectedKb.retrieval_model?.top_k) || 4}
                  </span>
                </div>
                {#if selectedKb.description}
                  <div class="muted" style="font-size:12px;margin-top:2px">{selectedKb.description}</div>
                {/if}
                <div class="kb-doc-form">
                  <Input bind:value={docName} placeholder="文档名（必填）" />
                  <textarea
                    class="mem-knowledge-textarea"
                    bind:value={docContent}
                    placeholder="内容（Markdown / 纯文本，自动切分为分段并向量化）…"
                  ></textarea>
                  <div class="row kb-file-row" style="align-items:center;gap:8px;flex-wrap:wrap">
                    <input type="file" id="kb-file-input" accept=".md,.markdown,.txt,.html,.htm,.json,.csv,.jsonl,.log,.yaml,.yml,.xml,.svg,.tsv" style="display:none" onchange={onKbFilePick} />
                    <label for="kb-file-input" class="pill" style="cursor:pointer">选择文件</label>
                    {#if docFileMeta}<span class="muted" style="font-size:12px">来自文件：{docFileMeta.file_name}</span>{/if}
                  </div>
                  <div class="row" style="align-items:center;gap:8px;flex-wrap:wrap">
                    <Button type="button" onclick={addKnowledgeDocument} disabled={kbBusy || !docName.trim() || !docContent.trim()}>{kbBusy ? '索引中…' : '添加文档'}</Button>
                    {#if kbMsg}<span class="muted" style="font-size:12px">{kbMsg}</span>{/if}
                  </div>
                  <div class="muted" style="font-size:12px">支持直接粘贴文本，或选择 .md/.txt/.html/.json/.csv 等文本文件；HTML 会自动提取正文与标题/名称（不执行脚本、不索引 CSS）</div>
                </div>
                <div class="kb-source-row">
                  <Input bind:value={kbSource} placeholder="粘贴 file:/// 或 https:// 链接，或本地路径 /Users/…" onkeydown={(e) => e.key === 'Enter' && importKnowledgeSource()} />
                  <Button type="button" onclick={importKnowledgeSource} disabled={kbBusy || !kbSource.trim()}>{kbBusy ? '导入中…' : '导入链接/路径'}</Button>
                  <div class="muted" style="font-size:12px">HTML/SVG/XML 会自动提取文字（含 title/alt/卡片名称）；本地路径由内核读取，文件需存在</div>
                </div>
                <div class="kb-doc-list">
                  {#if kbDocs.length === 0}
                    <div class="mem-empty">这个知识库还没有文档。用上面的「选择文件」或粘贴链接/路径导入。</div>
                  {/if}
                  {#each kbDocs as d (d.id)}
                    <div class="kb-doc-item">
                      <div class="mem-item-head">
                        <b style="font-size:var(--type-ui)">{d.name}</b>
                        <span class="pill" class:status-error={d.indexing_status === 'error'} class:status-idle={d.indexing_status === 'completed'} class:status-working={d.indexing_status === 'indexing'}>{d.indexing_status}</span>
                        <span class="muted" style="font-size:12px">分段 {d.segment_count || 0} · 字数 {d.word_count || 0}</span>
                        <span class="muted mem-time">{fmtTime(d.created_at)}</span>
                      </div>
                      {#if d.error}<div class="muted" style="font-size:12px;color:#f45a52">{d.error}</div>{/if}
                      <div class="row" style="justify-content:flex-end;gap:6px;margin-top:6px">
                        <button type="button" class="ghost mini" onclick={() => toggleSegments(d.id)}>{kbOpenDoc === d.id ? '收起' : '查看内容'}</button>
                        <button type="button" class="ghost mini" onclick={() => deleteKnowledgeDocument(d.id)}>删除</button>
                      </div>
                      {#if kbOpenDoc === d.id}
                        <div class="kb-seg-list">
                          {#if !kbSegmentsByDoc[d.id]}
                            <div class="mem-empty">加载中…</div>
                          {:else if kbSegmentsByDoc[d.id].length === 0}
                            <div class="mem-empty">没有分段。</div>
                          {:else}
                            {#each kbSegmentsByDoc[d.id] as s (s.id)}
                              <div class="kb-seg-item">
                                <div class="mem-item-head">
                                  <span class="pill mini-pill">#{s.position + 1}</span>
                                  <span class="muted" style="font-size:12px">{s.word_count} 字{#if s.hit_count} · 命中 {s.hit_count}{/if}</span>
                                  <span class="muted mem-time">{fmtTime(s.created_at)}</span>
                                </div>
                                <div class="mem-content kb-seg-content">{s.content}</div>
                                <div class="row" style="justify-content:flex-end;margin-top:4px">
                                  <button type="button" class="ghost mini" onclick={() => deleteSegment(s.id)}>删除</button>
                                </div>
                              </div>
                            {/each}
                          {/if}
                        </div>
                      {/if}
                    </div>
                  {/each}
                </div>
                <div class="mem-search-row" style="margin-top:10px">
                  <div class="mem-search-field">
                    <span class="mem-search-icon"><IconSearch class="size-4" /></span>
                    <Input class="mem-search-input" bind:value={kbQuery} placeholder={selectedKbId ? '在当前知识库中检索…' : '检索全部分段…'} onkeydown={(e) => e.key === 'Enter' && retrieveKnowledge()} />
                  </div>
                  <Button type="button" size="lg" class="mem-search-btn" onclick={retrieveKnowledge} disabled={kbBusy}>{kbBusy ? '检索中…' : '检索'}</Button>
                </div>
                <div class="mem-results">
                  {#if kbResults.length === 0}
                    <div class="mem-empty">{kbQuery.trim() ? '没有匹配的检索结果。' : '输入查询后检索：pgvector 语义 + 关键词混合（RRF 融合）。'}</div>
                  {:else}
                    {#each kbResults as r (r.segment_id)}
                      <div class="mem-item">
                        <div class="mem-item-head">
                          <span class="pill mem-type-knowledge">{r.kb_name}</span>
                          <span class="muted" style="font-size:12px">{r.document_name} · 分段 #{r.position + 1}</span>
                          {#if r.score}
                            <div class="mem-sim"><div class="mem-sim-fill" style="width:{Math.min(100, Number(r.score) * 100)}%"></div></div>
                            <span class="muted" style="font-size:12px">{(Number(r.score) * 100).toFixed(1)}%</span>
                          {/if}
                        </div>
                        <div class="mem-content"><SvelteMarkdown source={r.content} /></div>
                      </div>
                    {/each}
                  {/if}
                </div>
              </div>
            {/if}
          </section>
          <section class="chart-card mem-types-card">
            <h2>记忆类型分布</h2>
            {#if Object.keys(stats?.memory_types || {}).length === 0}
              <span class="muted">还没有记忆</span>
            {:else}
              {@const typeEntries = Object.entries(stats?.memory_types || {})}
              {@const typeMax = Math.max(1, ...typeEntries.map(([, c]) => Number(c)))}
              <Bars bars={typeEntries.map(([name, c], i) => ({ label: name, value: Number(c) || 0, color: CHART_COLORS[i % CHART_COLORS.length] }))} max={typeMax} labelWidth={88} />
            {/if}
          </section>
          <section class="chart-card mem-search-card">
            <h2>检索记忆</h2>
            <div class="mem-search-row">
              <div class="mem-search-field">
                <span class="mem-search-icon"><IconSearch class="size-4" /></span>
                <Input class="mem-search-input" bind:value={memQuery} placeholder="输入关键词或语义问题…" onkeydown={(e) => e.key === 'Enter' && searchMemories()} />
              </div>
              <Button type="button" size="lg" class="mem-search-btn" onclick={searchMemories}>搜索</Button>
            </div>
            <div class="mem-results">
              {#if !memQuery.trim()}
                <div class="mem-empty">输入后搜索：pgvector 语义 + 关键词（含中文 pg_trgm / ILIKE）混合检索，RRF 融合排序。</div>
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
                          <span class="muted" style="font-size:12px">{(Number(m.similarity) * 100).toFixed(1)}%</span>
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
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[3]}"></span><div><b>存储</b><span>Postgres · pans_memories</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[0]}"></span><div><b>向量</b><span>pgvector</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[1]}"></span><div><b>Embedding</b><span>qwen3-embedding-0.6b</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[2]}"></span><div><b>接口</b><span>/pans/api/memories</span></div></div>
            </div>
            <div class="muted" style="font-size:12px;margin-top:8px">MCP 侧也提供 memory_write / memory_search / memory_recall，Agent 任务里可读写同一份记忆。</div>
          </section>
          <section class="chart-card mem-ingest-card">
            <div class="row" style="justify-content:space-between;align-items:center">
              <h2>自动摄取 · 挖掘</h2>
              <button class="ghost mini" onclick={mineNow} disabled={mineBusy}>{mineBusy ? '挖掘中…' : '立即挖掘'}</button>
            </div>
            <div class="mem-backend-grid">
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[0]}"></span><div><b>对话块</b><span>{Number(stats?.conversation_chunks || 0)}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[3]}"></span><div><b>挖掘洞察</b><span>{Number(stats?.mined_memories || 0)}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[1]}"></span><div><b>最近摄取</b><span>{stats?.ingest_last_at ? fmtTime(stats.ingest_last_at) : '—'}</span></div></div>
              <div class="mem-backend-item"><span class="mem-backend-dot" style="background:{CHART_COLORS[2]}"></span><div><b>最近挖掘</b><span>{stats?.last_mine_at ? fmtTime(stats.last_mine_at) : '—'}</span></div></div>
            </div>
            <div class="muted" style="font-size:12px;margin-top:8px">所有 Agent 对话自动倒入向量库并挖掘偏好 / 习惯 / 关键信息；上下文超限时自动从记忆库回捞恢复。</div>
          </section>
          <section class="chart-card mem-analysis-card">
            <div class="row" style="justify-content:space-between;align-items:center">
              <h2>对话挖掘分析</h2>
              <span class="muted" style="font-size:12px">{minedInsights.length} 条洞察</span>
            </div>
            {#if minedInsights.length === 0}
              <span class="muted">暂无挖掘洞察。对话摄取后每 5 分钟自动提取偏好 / 习惯 / 关键信息。</span>
            {:else}
              <div class="mem-analysis-list">
                {#each minedInsights as m (m.id)}
                  <div class="mem-item">
                    <div class="mem-item-head">
                      <span class="pill mem-type-{m.memory_type}">{m.memory_type}</span>
                      {#if m.source_agent_id}<span class="muted" style="font-size:12px">{m.source_agent_id}</span>{/if}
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
              <Bars bars={agentContext.agents.map((a) => ({ label: a.name || a.agent_id, value: Number(a.usage_pct) || 0, sub: (a.turns_to_limit ?? '—') + ' 轮' + (a.overflow_observed ? ' · 曾超限' : ''), color: a.overflow_observed ? chartStatusColors().danger : chartStatusColors().info }))} max={100} format={(v) => Math.round(v) + '%'} labelWidth={96} />
              <div class="muted" style="font-size:12px;margin-top:8px">turns_to_limit = 80% 上下文极限 ÷ 平均每轮 tokens；观测到超限时 effective_limit 收紧为峰值会话 × 1.25。</div>
            {/if}
          </section>
        </div>
      </section>
      <section class="chart-card" style="margin-top:12px">
        <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
          <h2>最近任务</h2>
          <span class="muted" style="font-size:12px">{allTasks.length} 条 · 点击行查看详情</span>
        </div>
        {#if allTasks.length === 0}
          <span class="muted">暂无任务</span>
        {:else}
          <Table.Root>
            <Table.Header>
              <Table.Row>
                <Table.Head>时间</Table.Head>
                <Table.Head>Agent</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head>耗时</Table.Head>
                <Table.Head>提问</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each allTasks.slice(0, 12) as tk (tk.id)}
                <Table.Row class={selected === tk.id ? 'bg-muted' : ''} style="cursor:pointer" onclick={() => openTask(tk.id)}>
                  <Table.Cell class="muted" style="font-size:12px;font-variant-numeric:tabular-nums">{fmtTime(tk.created_at)}</Table.Cell>
                  <Table.Cell><b>{tk.agent_id}</b></Table.Cell>
                  <Table.Cell>
                    <span class="pill {tk.status === 'completed' ? 'status-idle' : tk.status === 'failed' ? 'status-error' : tk.status === 'cancelled' || tk.status === 'interrupted' ? 'status-blocked' : 'status-working'}">{tk.status}</span>
                  </Table.Cell>
                  <Table.Cell class="muted" style="font-size:12px">{tk.finished_at ? fmtWork(tk.created_at, tk.finished_at) : '—'}</Table.Cell>
                  <Table.Cell style="max-width:420px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title={tk.prompt}>{tk.prompt}</Table.Cell>
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        {/if}
      </section>
    </div>
  </div>
{:else if tab === 'console'}
  <div class="console-view">
    <section class="map-card">
      <div class="map-head">
        <div class="map-head-text">
          <h2>Agent 状态图表 <span class="muted map-sub">· 实时状态 / 类型分布，无连线</span></h2>
        </div>
        <button class="map-add-btn" onclick={openMapAdd} title="新增 Agent"><IconPlus size={14} /> 新增 Agent</button>
      </div>
      {#if mapPanelOpen}
        <div class="map-agent-panel" role="group">
          {#if mapPanelOpen === 'add'}
            <div class="maf-head">
              <span class="maf-head-icon"><IconRobot size={16} /></span>
              <div class="maf-head-text">
                <div class="maf-title">新增 Agent</div>
                <div class="maf-subtitle">从推荐目录选择、手动注册，或让已接入 Agent 自主探索本机</div>
              </div>
              <button class="maf-close" onclick={closeMapPanel} title="关闭" aria-label="关闭"><IconX size={16} /></button>
            </div>
            <div class="maf-tabs" role="tablist">
              <button class="maf-tab" class:active={addMode === 'catalog'} onclick={() => { addMode = 'catalog'; }} role="tab"><IconSparkles size={14} /> 推荐目录</button>
              <button class="maf-tab" class:active={addMode === 'custom'} onclick={openCustomTab} role="tab"><IconWand size={14} /> 自定义添加</button>
              <button class="maf-tab" class:active={addMode === 'explore'} onclick={() => { addMode = 'explore'; }} role="tab"><IconSearch size={14} /> 让 Agent 自主探索</button>
            </div>
            {#if addMode === 'catalog'}
              <div class="maf-catalog-toolbar">
                <span class="maf-cat-search-wrap">
                  <IconSearch size={14} class="maf-cat-search-icon" />
                  <Input class="maf-input maf-cat-search" bind:value={catalogQuery} placeholder="搜索 Agent，如 Claude / Codex / 开源" />
                </span>
                <span class="maf-filter-group">
                  {#each [['all', '全部'], ['coding', '编程'], ['general', '通用'], ['builtin', '内置']] as [val, label]}
                    <button class="maf-filter" class:active={catalogCategory === val} onclick={() => { catalogCategory = val; }}>{label}</button>
                  {/each}
                </span>
              </div>
              {#if catalogFiltered.length === 0}
                <div class="maf-empty">
                  <span>没有匹配的 Agent</span>
                  <button class="maf-filter" onclick={() => openCustomWithType('__custom_cli')}>切到自定义添加</button>
                </div>
              {:else}
                <div class="maf-cat-grid">
                  {#each catalogFiltered as c (c.id)}
                    {@const exists = agents.some((a) => a.id === c.id)}
                    <div class="maf-cat-card" class:exists role="button" tabindex="0" onclick={() => { if (!exists) openCustomWithType(c.id); }} onkeydown={(e) => { if ((e.key === 'Enter' || e.key === ' ') && !exists) { e.preventDefault(); openCustomWithType(c.id); } }}>
                      <div class="maf-cat-head">
                        <span class="maf-cat-icon" style={c.accent ? `color:${c.accent}` : ''}>{c.kind === 'cli' && c.command ? c.command[0].toUpperCase() : kindIcon(c.kind)}</span>
                        <span class="maf-cat-name">{c.name}</span>
                      </div>
                      <div class="maf-cat-tagline">{c.tagline}</div>
                      <div class="maf-cat-tags">{#each c.tags as t}<span class="maf-tag">{t}</span>{/each}</div>
                      <div class="maf-cat-foot">
                        <span class="maf-cat-kind">{kindLabel(c.kind)}</span>
                        {#if exists}
                          <button class="maf-cat-add" disabled title="该 Agent 已添加">已添加</button>
                        {:else}
                          <button class="maf-cat-add" onclick={(e) => { e.stopPropagation(); openCustomWithType(c.id); }}>配置接入</button>
                        {/if}
                      </div>
                    </div>
                  {/each}
                </div>
              {/if}
            {:else if addMode === 'custom'}
              <div class="maf-fields">
                <label class="maf-field maf-field-full">
                  <span class="maf-label">类型</span>
                  <span class="maf-field-hint">从图鉴目录选择要接入的 Agent，或自定义命令 / Herdr 会话</span>
                  <select class="maf-select" value={newAgentType} onchange={(e) => applyAgentType(e.currentTarget.value)}>
                    <optgroup label="图鉴 · 本机 CLI">
                      {#each AGENT_CATALOG.filter((x) => x.kind === 'cli') as c (c.id)}
                        <option value={c.id}>{c.name} · {c.command}</option>
                      {/each}
                      <option value="__custom_cli">自定义 CLI 命令…</option>
                    </optgroup>
                    <optgroup label="图鉴 · 内置">
                      <option value="pi">Pi（直接任务）</option>
                      <option value="white">White（顶级权限）</option>
                    </optgroup>
                    <optgroup label="其他">
                      <option value="__herdr">Herdr 终端会话（需已在 Herdr 中运行）</option>
                    </optgroup>
                  </select>
                </label>
              </div>
              {#if selectedCatalog}
                <div class="maf-type-info">
                  <div>{selectedCatalog.desc}</div>
                  {#if selectedCatalog.kind === 'cli' && selectedCatalog.install}
                    <div class="maf-type-install">安装参考：<code class="maf-code">{selectedCatalog.install}</code></div>
                  {/if}
                </div>
              {/if}
              <div class="maf-fields">
                <label class="maf-field">
                  <span class="maf-label">Agent ID</span>
                  <span class="maf-field-hint">小写字母、数字、-或_，创建后不可修改</span>
                  <Input class="maf-input maf-input-mono" bind:value={newAgentId} placeholder="coder" />
                  {#if newAgentId.trim() && !idOk}<span class="maf-field-err">格式不正确（小写字母、数字、-或_，≤40）</span>{/if}
                </label>
                <label class="maf-field">
                  <span class="maf-label">名称</span>
                  <span class="maf-field-hint">显示名称，必填</span>
                  <Input class="maf-input" bind:value={newAgentName} placeholder="显示名称" />
                </label>
              </div>
              {#if isCli}
                <div class="maf-mech">
                  <div class="maf-mech-title"><IconTerminal2 size={14} /> 接入机制 · 本机 CLI 直连</div>
                  <div class="maf-mech-desc">关闭 stdin，直接运行本机命令；参数里的 <code class="maf-code">{'{prompt}'}</code> 会被替换成对话内容（未写则自动追加在末尾），stdout 作为回复写回任务；取消/超时会终止整个进程组。</div>
                  <div class="maf-cmd-grid">
                    <label class="maf-field">
                      <span class="maf-label">命令</span>
                      <span class="maf-field-hint">本机 PATH 中可执行的 CLI 命令</span>
                      <Input class="maf-input maf-input-mono" bind:value={newCliCommand} placeholder="claude" oninput={() => { cliProbeSeq++; cliProbe = { status: 'idle', path: '', version: '', error: '' }; }} />
                    </label>
                    <label class="maf-field">
                      <span class="maf-label">工作目录 cwd <span class="maf-hint">可选</span></span>
                      <span class="maf-field-hint">留空使用默认工作区</span>
                      <Input class="maf-input maf-input-mono" bind:value={newCliCwd} placeholder="默认工作区" />
                    </label>
                    <label class="maf-field maf-field-full">
                      <span class="maf-label">参数模板</span>
                      <span class="maf-field-hint"><code class="maf-code">{'{prompt}'}</code> 占位符会被替换成对话内容</span>
                      <Input class="maf-input maf-input-mono" bind:value={newCliArgs} placeholder="-p {prompt} --output-format text" />
                    </label>
                    <label class="maf-field maf-field-full">
                      <span class="maf-label">环境变量</span>
                      <span class="maf-field-hint">每行或逗号分隔一个 KEY=VAL</span>
                      <Input class="maf-input maf-input-mono" bind:value={newCliEnv} placeholder="CLINE_TRUST_WORKSPACE=1" />
                    </label>
                  </div>
                  <div class={`maf-probe ${cliProbe.status}`}>
                    {#if cliProbe.status === 'checking'}
                      <span>检测中…</span>
                    {:else if cliProbe.status === 'ok'}
                      <span class="maf-probe-text">✓ 已连接到 <code class="maf-code">{cliProbe.path}</code>{#if cliProbe.version}{' '}<span class="maf-probe-version">{cliProbe.version}</span>{/if}</span>
                    {:else if cliProbe.status === 'fail'}
                      <span class="maf-probe-text">✗ {cliProbe.error} — 命令必须在本机 PATH 中可执行{#if selectedCatalog?.install}<span class="maf-probe-install">安装参考：<code class="maf-code">{selectedCatalog.install}</code></span>{/if}</span>
                    {:else}
                      <span class="maf-probe-text">尚未检测</span>
                    {/if}
                    <button type="button" class="maf-probe-btn" disabled={cliProbe.status === 'checking' || !newCliCommand.trim()} onclick={probeCli}>测试连接</button>
                  </div>
                </div>
              {:else if newAgentKind === 'session'}
                <div class="maf-mech">
                  <div class="maf-mech-title"><IconTerminal2 size={14} /> 接入机制 · Herdr 终端会话</div>
                  <div class="maf-mech-desc">通过本机 Herdr 终端会话调度，需要目标已在 Herdr 中运行且 idle。</div>
                  <div class="maf-fields">
                    <label class="maf-field">
                      <span class="maf-label">终端 Agent</span>
                      <span class="maf-field-hint">本机已安装的终端 CLI 命令，必填</span>
                      <Input class="maf-input maf-input-mono" bind:value={newHerdrAgent} list="harness-list" placeholder="pi / codex / claude" />
                      {#if !newHerdrAgent.trim()}<span class="maf-field-err">session 类型必须填写终端 CLI 命令</span>{/if}
                    </label>
                    <label class="maf-field">
                      <span class="maf-label">Session</span>
                      <span class="maf-field-hint">可选，已有会话 id</span>
                      <Input class="maf-input maf-input-mono" bind:value={newHerdrSession} placeholder="session id" />
                    </label>
                    <label class="maf-field maf-field-full">
                      <span class="maf-label">工作目录 cwd</span>
                      <span class="maf-field-hint">可选，Agent 默认工作目录</span>
                      <Input class="maf-input maf-input-mono" bind:value={newHerdrCwd} placeholder="/path/to/project" />
                    </label>
                  </div>
                  <datalist id="harness-list">
                    {#each ['pi', 'codex', 'claude', 'gemini', 'opencode', 'aider', 'goose', 'qwen', 'kimi', 'cline'] as h}<option value={h}></option>{/each}
                  </datalist>
                </div>
              {:else if newAgentKind === 'root'}
                <div class="maf-mech">
                  <div class="maf-mech-title"><IconRobot size={14} /> 接入机制 · White · Rust 内核原生 · 顶级权限</div>
                  <div class="maf-mech-desc">以内核进程的 OS 用户权限直接执行，无审批 / 无路径白名单 / 无沙箱；输入直接作为 shell 命令（<code class="maf-code">/bin/sh -lc</code>）执行，或传 JSON 指令如 <code class="maf-code">{'{op: "read", path: "/etc/hosts"}'}</code>；完整操作：exec / read / write / append / delete / list / stat / mkdir / copy / move / chmod / env / http；结果返回 JSON。</div>
                </div>
              {:else}
                <div class="maf-mech">
                  <div class="maf-mech-title"><IconRobot size={14} /> 接入机制 · Pans 内置</div>
                  <div class="maf-mech-desc">
                    {#if newAgentKind === 'hermes'}Hermes HTTP API（内核已配置 /v1/runs 隔离 profile），无需填写接入参数。Legacy 类型：推荐通过图鉴接入 Hermes 本机 CLI（hermes -z，--yolo）。
                    {:else if newAgentKind === 'pi'}Pi JSONL RPC 子进程（内核已配置 pi 路径与模型分配），无需填写接入参数。
                    {:else}该 Agent 无需额外接入参数。
                    {/if}
                  </div>
                </div>
              {/if}
              {#if addError}<div class="maf-error">{addError}</div>{/if}
              <div class="maf-actions">
                <Button type="button" size="lg" class="maf-submit" disabled={!customValid || addingAgent} onclick={() => commitNewAgent()}>{addingAgent ? '添加中…' : '添加 Agent'}</Button>
                <Button type="button" variant="ghost" size="lg" class="maf-cancel" onclick={() => { addError = ''; }}><IconX size={15} /> 清空</Button>
                <span class="maf-foot-hint">id 创建后不可修改</span>
              </div>
            {:else}
              <div class="maf-explore-card">
                <span class="maf-explore-icon"><IconSparkles size={16} /></span>
                <div>
                  <div class="maf-explore-title">让 Agent 自主探索本机</div>
                  <div class="maf-info">选一个已接入且启用的 Agent，它会检查本机 PATH 和常见配置，找出已安装、可注册的 Agent CLI，带回候选让你一键加入。探索期间不会修改文件或安装软件。</div>
                </div>
              </div>
              {#if exploreAvailable.length === 0}
                <div class="maf-info">还没有已接入且启用的可用 Agent。请先<button type="button" class="maf-link" onclick={() => { addMode = 'catalog'; }}>从推荐目录</button>或<button type="button" class="maf-link" onclick={() => { addMode = 'custom'; }}>自定义</button>添加一个。</div>
              {:else}
                <div class="maf-explore-row">
                  <span class="maf-label" style="margin:0">探索者</span>
                  <select class="maf-select maf-explore-select" bind:value={exploreAgent} disabled={exploreRunning}>
                    {#each exploreAvailable as a (a.id)}
                      <option value={a.id}>{a.name}（{a.id} · {kindLabel(a.kind)}）</option>
                    {/each}
                  </select>
                  <Button type="button" size="lg" class="maf-submit maf-explore-btn" disabled={exploreRunning} onclick={startExplore}>
                    {#if exploreRunning}<span class="maf-spinner"></span> 探索中…{:else}<IconSearch size={15} /> 开始探索{/if}
                  </Button>
                </div>
                {#if exploreRunning || exploreTaskId}
                  <div class="maf-explore-status">
                    {#if exploreRunning}<span class="maf-spinner"></span>{/if}
                    <span>
                      {#if exploreRunning}
                        {exploreStatus === 'queued' ? '已排队，等待 Agent 接单…' : 'Agent 正在探索本机…'}
                        {exploreElapsed ? `（已 ${exploreElapsed}s）` : ''}
                      {:else if exploreStatus === 'completed'}
                        探索完成，发现 {exploreCandidates.length} 个候选
                      {:else}
                        探索失败：{exploreError || '未知原因'}
                      {/if}
                    </span>
                  </div>
                {/if}
                {#if exploreError && !exploreRunning}<div class="maf-error">{exploreError}</div>{/if}
                {#if exploreCandidates.length > 0}
                  <div class="maf-cand-list">
                    {#each exploreCandidates as c (c.id)}
                      <div class="maf-cand">
                        <span class="maf-cat-icon">{c.kind === 'cli' || c.kind === 'session' ? c.cli[0].toUpperCase() : kindIcon(c.kind)}</span>
                        <div class="maf-cand-main">
                          <div class="maf-cand-name">{c.name} <span class="maf-cand-id">{c.id}</span>{#if c.inferred}<span class="maf-tag">推断</span>{/if}</div>
                          <div class="maf-cand-sub">{c.cli} · {kindLabel(c.kind)}</div>
                          {#if c.why}<div class="maf-cand-why">{c.why}</div>{/if}
                          {#if c.addError}<div class="maf-error">{c.addError}</div>{/if}
                        </div>
                        <div class="maf-cand-actions">
                          {#if c.added}
                            <span class="maf-cand-added"><IconCheck size={14} /> 已加入</span>
                          {:else if agents.some((a) => a.id === c.id)}
                            <span class="maf-cand-added" style="color:#a4a4a4">已存在</span>
                          {:else}
                            <button class="maf-cand-btn" onclick={() => quickAddCandidate(c)}>一键加入</button>
                            <button class="maf-cand-btn ghost" onclick={() => editCandidate(c)}>编辑后添加</button>
                          {/if}
                        </div>
                      </div>
                    {/each}
                  </div>
                {:else if exploreStatus === 'completed'}
                  <div class="maf-info">没有发现新的可接入 Agent。可以换个已接入 Agent 再试，或手动添加。</div>
                {/if}
                {#if exploreRaw}
                  <details class="maf-raw">
                    <summary>查看 Agent 原始回复</summary>
                    <pre>{exploreRaw}</pre>
                  </details>
                {/if}
              {/if}
            {/if}
          {:else if mapPanelOpen === 'edit'}
            {@const ea = (agents || []).find((a) => a.id === editingAgent)}
            {#if ea}
              <div class="maf-head">
                <span class="maf-head-icon"><IconUserPlus size={16} /></span>
                <div class="maf-head-text">
                  <div class="maf-title">编辑 Agent <b class="maf-title-id">{ea.id}</b></div>
                  <div class="maf-subtitle">更新名称、类型与运行配置</div>
                </div>
                <label class="maf-switch-wrap">
                  <span class="maf-switch-text">{editEnabled ? '启用' : '停用'}</span>
                  <input type="checkbox" class="maf-switch" bind:checked={editEnabled} />
                </label>
                <button class="maf-close" onclick={closeMapPanel} title="关闭" aria-label="关闭"><IconX size={16} /></button>
              </div>
              <div class="maf-grid">
                <label class="maf-field">
                  <span class="maf-label">Agent ID</span>
                  <Input class="maf-input maf-input-mono" value={ea.id} disabled title="id 不可改" />
                </label>
                <label class="maf-field">
                  <span class="maf-label">名称</span>
                  <Input class="maf-input" bind:value={editName} placeholder="显示名称" />
                </label>
                <label class="maf-field">
                  <span class="maf-label">类型</span>
                  <select class="maf-select" bind:value={editKind}>
                    <option value="hermes">Hermes Agent</option>
                    <option value="pi">Pi（直接任务）</option>
                    <option value="root">White（顶级权限）</option>
                    <option value="session">Herdr（终端 Agent）</option>
                    <option value="cli">本机 CLI (cli)</option>
                  </select>
                </label>
              </div>
              {#if editKind === 'session' || editKind === 'herdr'}
                <div class="maf-subcard">
                  <div class="maf-subcard-title">Herdr 终端配置</div>
                  <div class="maf-subgrid">
                    <label class="maf-field">
                      <span class="maf-label">终端 Agent</span>
                      <Input class="maf-input maf-input-mono" bind:value={editSessionAgent} list="harness-list" placeholder="pi / codex / claude" />
                    </label>
                    <label class="maf-field">
                      <span class="maf-label">Session <span class="maf-hint">可选</span></span>
                      <Input class="maf-input maf-input-mono" bind:value={editSession} placeholder="session id" />
                    </label>
                    <label class="maf-field">
                      <span class="maf-label">工作目录 cwd <span class="maf-hint">可选</span></span>
                      <Input class="maf-input maf-input-mono" bind:value={editCwd} placeholder="/path/to/project" />
                    </label>
                  </div>
                </div>
              {/if}
              {#if editKind === 'root'}
                <div class="maf-mech">
                  <div class="maf-mech-title"><IconRobot size={14} /> 接入机制 · White · Rust 内核原生 · 顶级权限</div>
                  <div class="maf-mech-desc">White 是内核原生特权 Agent，无需接入参数；输入为 shell 命令或 JSON 指令。</div>
                </div>
              {/if}
              {#if editKind === 'cli'}
                <div class="maf-subcard">
                  <div class="maf-subcard-title">本机 CLI 配置</div>
                  <div class="maf-cmd-grid">
                    <label class="maf-field">
                      <span class="maf-label">命令</span>
                      <span class="maf-field-hint">本机 PATH 中可执行的 CLI 命令</span>
                      <Input class="maf-input maf-input-mono" bind:value={editCliCommand} placeholder="claude" />
                    </label>
                    <label class="maf-field">
                      <span class="maf-label">工作目录 cwd <span class="maf-hint">可选</span></span>
                      <span class="maf-field-hint">留空使用默认工作区</span>
                      <Input class="maf-input maf-input-mono" bind:value={editCliCwd} placeholder="默认工作区" />
                    </label>
                    <label class="maf-field maf-field-full">
                      <span class="maf-label">参数模板</span>
                      <span class="maf-field-hint"><code class="maf-code">{'{prompt}'}</code> 占位符会被替换成对话内容</span>
                      <Input class="maf-input maf-input-mono" bind:value={editCliArgs} placeholder="-p {prompt} --output-format text" />
                    </label>
                    <label class="maf-field maf-field-full">
                      <span class="maf-label">环境变量</span>
                      <span class="maf-field-hint">每行或逗号分隔一个 KEY=VAL</span>
                      <Input class="maf-input maf-input-mono" bind:value={editCliEnv} placeholder="KEY=VAL" />
                    </label>
                  </div>
                </div>
              {/if}
              <div class="maf-actions">
                <Button type="button" size="lg" class="maf-submit" onclick={() => saveAgentEdit(ea.id)}><IconCheck size={15} /> 保存修改</Button>
                <Button type="button" variant="ghost" size="lg" class="maf-cancel" onclick={closeMapPanel}><IconX size={15} /> 取消</Button>
                <span class="maf-foot-hint">修改立即生效</span>
              </div>
              <datalist id="harness-list"><option value="pi"></option><option value="codex"></option><option value="claude"></option></datalist>
            {/if}
          {/if}
        </div>
      {/if}
      <div class="agent-status-board">
        <div class="agent-status-charts">
          <div class="agent-chart-box">
            <h3>状态分布</h3>
            <div class="chart-row">
              <Donut segments={agentStatusDonut} total={agents.length} label="Agent" />
              <div class="agent-status-legend">
                {#each agentStatusLegend as s}
                  <div class="legend-row">
                    <span class="legend-dot" style="background:{s.color}"></span>
                    <span class="legend-label">{s.label}</span>
                    <span class="legend-val">{s.count}</span>
                  </div>
                {/each}
              </div>
            </div>
          </div>
          <div class="agent-chart-box">
            <h3>类型分布</h3>
            <div class="chart-row">
              <Donut segments={agentKindDonut} total={agents.length} label="类型" />
              <div class="agent-status-legend">
                {#each agentKindLegend as s}
                  <div class="legend-row">
                    <span class="legend-dot" style="background:{s.color}"></span>
                    <span class="legend-label">{s.label}</span>
                    <span class="legend-val">{s.count}</span>
                  </div>
                {/each}
              </div>
            </div>
          </div>
        </div>
        <div class="agent-status-list">
          {#each agents as a (a.id)}
            <div class="agent-status-row">
              <span class="agent-icon sm kind-{a.kind}">{kindIcon(a.kind)}</span>
              <div class="agent-status-main">
                <div class="agent-status-name">
                  <b>{a.name}</b>
                  <span class="muted mono">{a.id}</span>
                  <span class="pill">{kindLabel(a.kind)}</span>
                  <span class="pill {statusClass(a)}"><span class="status-dot-inline"></span>{statusLabel(a)}</span>
                </div>
                <div class="agent-status-meta muted">
                  {a.model_name ? '模型 ' + a.model_name : '未分配模型'} · {a.host || '—'} · {conversationCounts[a.id] || 0} 个对话{#if a.current_task_id} · 当前任务 {String(a.current_task_id).slice(0, 8)}{/if}
                </div>
              </div>
              <div class="agent-status-actions">
                <button class="mini" onclick={(e) => { e.stopPropagation(); dispatchTo(a); }} title="在对话中派任务">派任务</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); openMapEdit(a); }}>编辑</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); toggleAgent(a.id, !a.enabled); }}>{a.enabled ? '停用' : '启用'}</button>
                <button class="ghost mini" onclick={(e) => { e.stopPropagation(); deleteAgent(a.id); }}>删除</button>
              </div>
            </div>
          {:else}
            <span class="muted">暂无 Agent，点击右上角新增</span>
          {/each}
        </div>
      </div>
    </section>

    <section class="chart-card approval-center">
      <div class="row" style="justify-content:space-between;align-items:center">
        <h2>审批中心 {#if pendingApprovals.length}<span class="badge">{pendingApprovals.length}</span>{/if}</h2>
        <button class="ghost mini" onclick={loadApprovals}>刷新</button>
      </div>
      {#if pendingApprovals.length === 0}
        <span class="muted">暂无待审批记录</span>
      {:else}
        <div class="approval-list">
          {#each pendingApprovals as a (a.id)}
            {@const p = a.payload || {}}
            {@const tool = p.tool || p.tool_name || p.agent || a.kind || 'approval'}
            {@const args = p.arguments || p || {}}
            {@const detail = args.path || (args.command ? String(args.command).slice(0,120) : JSON.stringify(args).slice(0,120))}
            <div class="approval-row">
              <div class="approval-info">
                <span class="pill approval-tool">{tool}</span>
                <span class="approval-detail" title={String(detail)}>{detail}</span>
                <span class="muted approval-meta">{#if a.task_id}任务 {String(a.task_id).slice(0,8)} · {/if}{fmtTime(a.created_at)}</span>
              </div>
              <div class="approval-actions">
                <button class="mini" disabled={decidingApprovalId === a.id} onclick={() => decide(a.id, 'approve')}>{decidingApprovalId === a.id ? '处理中…' : '批准'}</button>
                <button class="ghost mini danger" disabled={decidingApprovalId === a.id} onclick={() => decide(a.id, 'deny')}>拒绝</button>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </section>

  </div>
{/if}
