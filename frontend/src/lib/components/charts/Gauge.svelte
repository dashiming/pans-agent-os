<script>
  import EChart from './EChart.svelte';
  import { cssToken, chartPalette } from '$lib/chartTheme.js';

  let { percent = 0, color = null, size = 112, text = '', sub = '', textColor = null, thickness = 7, children } = $props();

  const resolvedColor = $derived(color || chartPalette()[0]);
  const resolvedTextColor = $derived(textColor || cssToken('--foreground', '#dde0e7'));

  const option = $derived({
    animationDuration: 350,
    series: [
      {
        type: 'gauge',
        startAngle: 90,
        endAngle: -270,
        radius: '92%',
        center: ['50%', '50%'],
        pointer: { show: false },
        progress: { show: true, overlap: false, roundCap: true, clip: false, itemStyle: { color: resolvedColor } },
        axisLine: { lineStyle: { width: thickness, color: [[1, cssToken('--chart-surface', '#4a4b5d')]] } },
        splitLine: { show: false },
        axisTick: { show: false },
        axisLabel: { show: false },
        data: [{ value: Math.max(0, Math.min(100, Number(percent) || 0)) }],
        detail: { show: false },
        title: { show: false },
      },
    ],
  });
</script>

<div class="chart-gauge-wrap" style={`width:${size}px;height:${size}px`}>
  <EChart {option} height={size} />
  <div class="chart-gauge-center" style={`color:${resolvedTextColor}`}>
    {#if children}{@render children()}{:else}<b>{text}</b>{/if}
    {#if sub}<span>{sub}</span>{/if}
  </div>
</div>
