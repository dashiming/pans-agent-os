<script>
  import { onMount, onDestroy } from 'svelte';
  import { registerChartTheme } from '$lib/chartTheme.js';

  let { option = {}, height = 180, class: className = '' } = $props();
  let el = $state(null);
  let chart = null;
  let ro = null;

  onMount(async () => {
    const echarts = await import('echarts');
    if (!el) return;
    registerChartTheme(echarts);
    chart = echarts.init(el, 'pans', { renderer: 'canvas' });
    chart.setOption(option);
    ro = new ResizeObserver(() => {
      try { chart?.resize(); } catch { /* ignore */ }
    });
    ro.observe(el);
  });

  $effect(() => {
    const opt = option;
    if (chart && opt) {
      try { chart.setOption(opt, { notMerge: true }); } catch { /* ignore */ }
    }
  });

  onDestroy(() => {
    if (ro) ro.disconnect();
    if (chart) { chart.dispose(); chart = null; }
  });
</script>

<div bind:this={el} class={`echart-box ${className}`} style={`height:${typeof height === 'number' ? height + 'px' : height}`}></div>
