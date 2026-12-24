<script>
  import EChart from './EChart.svelte';
  import { cssToken } from '$lib/chartTheme.js';

  let { segments = [], total = '', label = '', size = 132, height = size } = $props();

  const option = $derived({
    animationDuration: 350,
    tooltip: {
      trigger: 'item',
      formatter: (p) => `${p.name}: ${p.value} (${p.percent}%)`,
    },
    series: [
      {
        type: 'pie',
        radius: ['64%', '86%'],
        center: ['50%', '50%'],
        avoidLabelOverlap: false,
        label: { show: false },
        labelLine: { show: false },
        emphasis: { scale: true, scaleSize: 4 },
        itemStyle: { borderColor: cssToken('--card', '#184f5c'), borderWidth: 2, borderRadius: 4 },
        data: segments.map((s) => ({ name: s.label, value: s.value, itemStyle: { color: s.color } })),
      },
    ],
  });
</script>

<div class="chart-donut-wrap" style={`width:${size}px;height:${height}px`}>
  <EChart {option} height={height} />
  <div class="chart-donut-center">
    <b>{total}</b>
    <span>{label}</span>
  </div>
</div>
