<script>
  import EChart from './EChart.svelte';

  let { segments = [], total = '', label = '', size = 132, height = size } = $props();

  const option = $derived({
    animationDuration: 350,
    tooltip: {
      trigger: 'item',
      backgroundColor: '#0e161f',
      borderColor: '#243244',
      borderWidth: 1,
      textStyle: { color: '#d7e0ea', fontSize: 12 },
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
        itemStyle: { borderColor: '#0b1016', borderWidth: 2, borderRadius: 4 },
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
