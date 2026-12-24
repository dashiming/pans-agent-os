<script>
  import { onMount, onDestroy } from 'svelte';
  import { registerChartTheme, cssToken } from '$lib/chartTheme.js';

  let {
    agents = [],
    links = [],
    positions = {},
    pendingFrom = null,
    connectTarget = null,
    selectedAgent = null,
    onselect = () => {},
    onedge = () => {},
    onmove = () => {},
    onconnect = () => {},
    onbackground = () => {},
  } = $props();

  const W = 900, H = 460;
  // ECharts 内置 roundRect 的圆角是 min(w,h)/4 再按 symbol 非等比缩放（宽节点会拉成胶囊形），
  // 这里用 200x56、圆角 12 的自定义 path，缩放后仍是正常圆角矩形。
  const NODE_PATH = 'path://M 12 0 H 188 Q 200 0 200 12 V 44 Q 200 56 188 56 H 12 Q 0 56 0 44 V 12 Q 0 0 12 0 Z';
  // Catppuccin kind colors — darker tones keep white node labels readable
  function kindColor(k) {
    const map = {
      echo: cssToken('--kind-echo', '#0f9299'),
      native: cssToken('--kind-echo', '#0f9299'),
      hermes: cssToken('--kind-hermes', '#6476d1'),
      pi: cssToken('--kind-pi', '#df8e1c'),
      session: cssToken('--kind-session', '#b25a9b'),
      herdr: cssToken('--kind-session', '#b25a9b'),
    };
    return map[k] || cssToken('--kind-hermes', '#6a7bde');
  }
  const kindLabel = (k) => ({ echo: '测试回声', native: '测试回声', hermes: 'Hermes Agent', pi: 'Pi（直接任务）', session: 'Herdr（终端 Agent）', herdr: 'Herdr（终端 Agent）' })[k] || k;
  const statusLabel = (a) => {
    if (!a.enabled) return '停用';
    return ({ idle: '空闲', working: '执行中', blocked: '阻塞', error: '异常', offline: '离线' })[a.status] || (a.status || '空闲');
  };

  let el = $state(null);
  let size = $state({ w: W, h: H });
  let chart = null;
  let ro = null;
  let drag = null;
  let nodePos = {};

  const posOf = (id) => positions[id] || { x: 450, y: 230 };

  function toPixel(x, y) {
    try {
      const pt = chart.convertToPixel({ seriesIndex: 0 }, [x, y]);
      if (Array.isArray(pt) && Number.isFinite(pt[0])) return { x: pt[0], y: pt[1] };
    } catch { /* ignore */ }
    return { x: (x / W) * (size.w || W), y: (y / H) * (size.h || H) };
  }
  function fromPixel(px, py) {
    try {
      const pt = chart.convertFromPixel({ seriesIndex: 0 }, [px, py]);
      if (Array.isArray(pt) && Number.isFinite(pt[0])) return { x: pt[0], y: pt[1] };
    } catch { /* ignore */ }
    return { x: (px / (size.w || W)) * W, y: (py / (size.h || H)) * H };
  }

  function nodeSize() {
    const w = size.w || W;
    return [Math.min(216, Math.max(112, w * 0.17)), 54];
  }

  function buildOption() {
    const [nw, nh] = nodeSize();
    nodePos = {};
    const nodes = agents.map((a) => {
      const p = posOf(a.id);
      nodePos[a.id] = { x: p.x, y: p.y, w: nw, h: nh };
      const isPending = pendingFrom === a.id;
      const isTarget = connectTarget === a.id;
      const isSel = selectedAgent === a.id;
      return {
        name: a.id,
        x: p.x,
        y: p.y,
        symbol: NODE_PATH,
        symbolSize: [nw, nh],
        draggable: true,
        cursor: 'grab',
        itemStyle: {
          color: a.enabled ? kindColor(a.kind) : '#606275',
          opacity: a.enabled ? 0.94 : 0.55,
          borderColor: isTarget ? cssToken('--chart-success', '#52ad41') : isPending ? cssToken('--chart-warning', '#f0c073') : isSel ? cssToken('--chart-info', '#8a9efd') : 'rgba(255,255,255,.22)',
          borderWidth: isTarget ? 3 : isPending || isSel ? 2 : 1,
          shadowBlur: 14,
          shadowColor: 'rgba(0,0,0,.45)',
        },
        label: {
          show: true,
          position: 'inside',
          formatter: `{t|${String(a.id).slice(0, 16)}}\n{s|${kindLabel(a.kind)} · ${statusLabel(a)}}`,
          rich: {
            t: { fontSize: 12, fontWeight: 700, color: '#fff', lineHeight: 18 },
            s: { fontSize: 9.5, color: 'rgba(255,255,255,.84)', lineHeight: 14 },
          },
        },
      };
    });
    // 固定坐标边界（不可见），让 900x460 的逻辑坐标稳定映射到画布，拖动节点时不会整体缩放
    nodes.push(
      { name: '__b0', x: 0, y: 0, symbol: 'none', silent: true, draggable: false, itemStyle: { opacity: 0 }, label: { show: false }, tooltip: { show: false } },
      { name: '__b1', x: W, y: H, symbol: 'none', silent: true, draggable: false, itemStyle: { opacity: 0 }, label: { show: false }, tooltip: { show: false } }
    );
    const edgeLinks = links
      .filter((l) => positions[l.from_agent] && positions[l.to_agent])
      .map((l) => ({
        source: l.from_agent,
        target: l.to_agent,
        rawId: l.id,
        rawLabel: l.label || '',
        label: l.label ? { show: true, formatter: l.label, fontSize: 11, color: cssToken('--chart-info', '#8a9efd'), backgroundColor: 'rgba(30,30,46,.7)', padding: [1, 4], borderRadius: 3 } : { show: false },
      }));
    return {
      animationDuration: 200,
      tooltip: {
        trigger: 'item',
        formatter: (p) => {
          if (p.dataType === 'edge') {
            return `${p.data.source} → ${p.data.target}${p.data.rawLabel ? '（' + p.data.rawLabel + '）' : ''}<br/><span style="color:#bbc0ce">点击删除连线</span>`;
          }
          const a = agents.find((x) => x.id === p.data.name);
          if (!a) return p.data.name;
          const hostIcon = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#bbc0ce" stroke-width="2" style="vertical-align:-2px"><rect x="3" y="4" width="18" height="12" rx="1"/><path d="M7 20h10M12 16v4"/></svg> ';
          return `<b>${a.id}</b> ${a.name ? '· ' + a.name : ''}<br/>${kindLabel(a.kind)} · ${statusLabel(a)}${a.host ? ' · ' + hostIcon + a.host : ''}<br/><span style="color:#bbc0ce">点击选择/连线 · 拖动调整位置</span>`;
        },
      },
      series: [
        {
          type: 'graph',
          layout: 'none',
          coordinateSystem: 'view',
          left: 30, right: 30, top: 30, bottom: 30,
          edgeSymbol: ['none', 'arrow'],
          edgeSymbolSize: [4, 8],
          lineStyle: { color: cssToken('--chart-info', '#8a9efd'), width: 2.2, opacity: 0.9, curveness: 0.1 },
          emphasis: { focus: 'none', lineStyle: { color: cssToken('--chart-info', '#8a9efd'), width: 3 } },
          blur: { itemStyle: { opacity: 0.45 }, lineStyle: { opacity: 0.22 } },
          data: nodes,
          links: edgeLinks,
        },
        // 透明加宽连线层：只用于悬停提示与点击删除（ECharts 细线命中区太小）
        ...(edgeLinks.length
          ? [{
              type: 'graph',
              layout: 'none',
              coordinateSystem: 'view',
              left: 30, right: 30, top: 30, bottom: 30,
              silent: false,
              edgeSymbol: ['none', 'none'],
              lineStyle: { color: 'rgba(0,0,0,0)', width: 18, opacity: 0, curveness: 0.1 },
              emphasis: { disabled: true },
              data: nodes.map((n) => ({ ...n, symbol: 'none', silent: true, tooltip: { show: false }, label: { show: false }, emphasis: { disabled: true } })),
              links: edgeLinks,
            }]
          : []),
      ],
    };
  }

  function sync() {
    if (chart) chart.setOption(buildOption(), { notMerge: true });
  }

  onMount(async () => {
    const echarts = await import('echarts');
    if (!el) return;
    registerChartTheme(echarts);
    chart = echarts.init(el, 'pans', { renderer: 'canvas' });
    if (typeof window !== 'undefined') window.__agentMap = chart;
    size = { w: el.clientWidth || W, h: el.clientHeight || H };
    sync();

    chart.on('click', (p) => {
      if (p.dataType === 'edge') {
        if (p.data?.rawId) onedge(p.data.rawId);
        return;
      }
      if (p.dataType === 'node') onselect(p.data.name);
    });

    chart.on('mousedown', (p) => {
      drag = null;
      if (p.dataType !== 'node') return;
      const name = p.data?.name;
      const np = name && nodePos[name];
      if (!np || !p.event) return;
      const px = toPixel(np.x, np.y);
      drag = { id: name, dx: p.event.offsetX - px.x, dy: p.event.offsetY - px.y, moved: false, sx: p.event.offsetX, sy: p.event.offsetY };
    });
    chart.getZr().on('mousemove', (e) => {
      if (drag && (Math.abs(e.offsetX - drag.sx) > 2 || Math.abs(e.offsetY - drag.sy) > 2)) drag.moved = true;
    });
    chart.getZr().on('mouseup', (e) => {
      if (!drag) return;
      const d = drag;
      drag = null;
      if (!d.moved) return;
      // 落点是否压在其它 Agent 上 → 建立连线
      let targetId = null;
      for (const [id, np] of Object.entries(nodePos)) {
        if (id === d.id) continue;
        const px = toPixel(np.x, np.y);
        if (Math.abs(e.offsetX - px.x) <= np.w / 2 && Math.abs(e.offsetY - px.y) <= np.h / 2) { targetId = id; break; }
      }
      if (targetId) {
        onconnect(d.id, targetId);
        sync(); // 节点弹回原位
        return;
      }
      const cx = fromPixel(e.offsetX - d.dx, e.offsetY - d.dy);
      onmove(d.id, { x: Math.max(70, Math.min(830, Math.round(cx.x))), y: Math.max(55, Math.min(405, Math.round(cx.y))) });
    });

    chart.getZr().on('click', (e) => {
      if (!e.target) onbackground();
    });

    ro = new ResizeObserver(() => {
      if (!el || !chart) return;
      const w = el.clientWidth || W, h = el.clientHeight || H;
      if (w !== size.w || h !== size.h) {
        size = { w, h };
        chart.resize();
      }
    });
    ro.observe(el);
  });

  $effect(() => {
    // 依赖：agents / links / positions / pendingFrom / connectTarget / selectedAgent / size
    const opt = buildOption();
    if (chart) chart.setOption(opt, { notMerge: true });
  });

  onDestroy(() => {
    if (ro) ro.disconnect();
    if (chart) { chart.dispose(); chart = null; }
  });
</script>

<div class="agent-map-canvas" bind:this={el}></div>
