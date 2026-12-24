<script>
  import EChart from './EChart.svelte';

  let { percent = 0, color = '#58a6ff', size = 112, text = '', sub = '', textColor = '#e6edf3', thickness = 7, children } = $props();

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
        progress: { show: true, overlap: false, roundCap: true, clip: false, itemStyle: { color } },
        axisLine: { lineStyle: { width: thickness, color: [[1, '#1c2a38']] } },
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
  <div class="chart-gauge-center" style={`color:${textColor}`}>
    {#if children}{@render children()}{:else}<b>{text}</b>{/if}
    {#if sub}<span>{sub}</span>{/if}
  </div>
</div>
