<script>
  import { onMount } from 'svelte';

  let { getToken = () => 'pans-dev-api-token' } = $props();

  let categories = $state([]);
  let projects = $state([]);
  let category = $state('');
  let q = $state('');
  let sort = $state('stars');
  let order = $state('desc');
  let loading = $state(false);
  let error = $state('');
  let registering = $state({});
  let msg = $state('');
  // Finding #8: request sequence guard — loadProjects can be re-entered
  // (search, sort, category switches, refresh) while earlier fetches are
  // still in flight; only the newest response may write state.
  let reqSeq = 0;

  async function api(path, opts = {}) {
    const headers = { 'Content-Type': 'application/json', 'Authorization': 'Bearer ' + getToken().trim(), ...(opts.headers || {}) };
    const r = await fetch('/pans/api' + path, { ...opts, headers });
    const text = await r.text();
    let data;
    try { data = JSON.parse(text); } catch { data = text; }
    if (!r.ok) throw new Error(typeof data === 'string' ? data : (data.error || JSON.stringify(data)));
    return data;
  }

  async function loadCategories() {
    try {
      const d = await api('/gitbest/categories');
      categories = d.categories || [];
    } catch (e) {
      // Never clobber a fresher error set by loadProjects (finding #8).
      if (!error) error = e.message;
    }
  }

  async function loadProjects() {
    const mySeq = ++reqSeq;
    loading = true; error = '';
    try {
      const params = new URLSearchParams();
      if (category) params.set('category', category);
      if (q.trim()) params.set('q', q.trim());
      params.set('sort', sort);
      params.set('order', order);
      const d = await api('/gitbest/projects?' + params.toString());
      // A newer request superseded this one: drop the stale result instead
      // of overwriting the fresher state it raced with.
      if (mySeq !== reqSeq) return;
      projects = d.projects || [];
    } catch (e) {
      if (mySeq !== reqSeq) return;
      error = e.message; projects = [];
    } finally {
      if (mySeq === reqSeq) loading = false;
    }
  }

  async function registerPlugin(p) {
    registering = { ...registering, [p.id]: true };
    msg = '';
    try {
      const r = await api('/plugins', { method: 'POST', body: JSON.stringify({ repo_url: p.repo_url }) });
      msg = r.message || `已登记 ${p.id}`;
    } catch (e) {
      msg = '并入失败: ' + e.message;
    } finally {
      registering = { ...registering, [p.id]: false };
    }
  }

  function fmtStars(n) {
    const v = Number(n || 0);
    if (v >= 1000) return (v / 1000).toFixed(1).replace(/\.0$/, '') + 'k';
    return String(v);
  }

  onMount(() => { loadCategories(); loadProjects(); });
</script>

<section>
  <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px">
    <h2>GitBest 开源目录 <span class="muted map-sub">· 高分开源项目精选 · 星标每日刷新</span></h2>
    <div class="row" style="gap:6px">
      <button class="ghost mini" onclick={() => { loadCategories(); loadProjects(); }}>刷新</button>
    </div>
  </div>

  <div class="row" style="gap:6px;margin-top:10px;flex-wrap:wrap">
    <input
      type="text"
      placeholder="搜索项目名 / 简介 / 语言…"
      bind:value={q}
      onkeydown={(e) => { if (e.key === 'Enter') loadProjects(); }}
      style="flex:1;min-width:180px;max-width:320px"
    />
    <select bind:value={sort} onchange={loadProjects}>
      <option value="stars">按星标</option>
      <option value="name">按名称</option>
    </select>
    <select bind:value={order} onchange={loadProjects}>
      <option value="desc">降序</option>
      <option value="asc">升序</option>
    </select>
    <button class="ghost mini" onclick={loadProjects}>搜索</button>
  </div>

  <div class="row" style="gap:5px;margin-top:8px;flex-wrap:wrap">
    <button class:ghost={category !== ''} class={category === '' ? 'mini' : 'ghost mini'} onclick={() => { category = ''; loadProjects(); }}>全部</button>
    {#each categories as c (c.id)}
      <button class:ghost={category !== c.id} class={category === c.id ? 'mini' : 'ghost mini'} onclick={() => { category = c.id; loadProjects(); }}>
        {c.name}<span class="muted" style="font-size:11px"> ({c.project_count})</span>
      </button>
    {/each}
  </div>

  {#if error}<div class="muted" style="color:#f45a52;font-size:12px;margin-top:8px">{error}</div>{/if}
  {#if msg}<div class="muted" style="color:#56e3c2;font-size:12px;margin-top:8px">{msg}</div>{/if}
  {#if loading}<div class="muted" style="font-size:12px;margin-top:8px">加载中…</div>{/if}

  <div class="gitbest-grid" style="margin-top:10px">
    {#each projects as p (p.id)}
      <div class="gitbest-card">
        <div class="row" style="justify-content:space-between;gap:6px">
          <b style="font-size:13px">{p.name}</b>
          <span class="pill" title="星标数">★ {fmtStars(p.stars)}</span>
        </div>
        <div class="muted" style="font-size:12px;margin-top:4px;min-height:32px">{p.description}</div>
        <div class="row" style="gap:5px;margin-top:6px;flex-wrap:wrap">
          {#if p.language}<span class="pill status-idle">{p.language}</span>{/if}
          <span class="pill">{p.category_name}</span>
          {#if p.featured}<span class="badge">精选</span>{/if}
        </div>
        <div class="row" style="gap:6px;margin-top:8px">
          <a href={p.repo_url} target="_blank" rel="noopener" style="text-decoration:none">
            <button class="ghost mini">仓库</button>
          </a>
          <button class="mini" disabled={registering[p.id]} onclick={() => registerPlugin(p)}>
            {registering[p.id] ? '登记中…' : '并入插件'}
          </button>
        </div>
        {#if p.install_hint}
          <div class="muted" style="font-size:11px;margin-top:6px;word-break:break-all">{p.install_hint}</div>
        {/if}
      </div>
    {/each}
  </div>

  {#if !loading && projects.length === 0 && !error}
    <div class="muted" style="font-size:12px;margin-top:10px">没有匹配的项目</div>
  {/if}
</section>

<style>
  .gitbest-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
    gap: 10px;
  }
  .gitbest-card {
    border: 1px solid #333333;
    border-radius: 10px;
    background: #222222;
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
  }
  .gitbest-card:hover { border-color: #454545; }
</style>