<script>
  import EChart from './EChart.svelte';
  import { chartPalette } from '$lib/chartTheme.js';

  let { points = [], color = null, height = 92 } = $props();

  const fmtClock = (ms) => {
    const d = new Date(ms);
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}`;
  };

  const option = $derived({
    animation: false,
    grid: { left: 2, right: 2, top: 4, bottom: 2 },
    tooltip: {
      trigger: 'axis',
      formatter: (ps) => `${ps[0].axisValue} · ${Number(ps[0].value).toFixed(1)}%`,
    },
    xAxis: { type: 'category', show: false, boundaryGap: false, data: points.map((p) => fmtClock(p.t)) },
    yAxis: { type: 'value', min: 0, max: 100, show: false },
    series: [
      {
        type: 'line',
        smooth: 0.25,
        symbol: 'none',
        data: points.map((p) => Number(p.used_percent || 0)),
        lineStyle: { color: color || chartPalette()[1], width: 2 },
        areaStyle: {
          color: {
            type: 'linear', x: 0, y: 0, x2: 0, y2: 1,
            colorStops: [
              { offset: 0, color: (color || chartPalette()[1]) + '55' },
              { offset: 1, color: (color || chartPalette()[1]) + '05' },
            ],
          },
        },
      },
    ],
  });
</script>

<EChart {option} {height} />
