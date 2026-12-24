<script>
  import EChart from './EChart.svelte';
  import { cssToken, chartPalette } from '$lib/chartTheme.js';

  let { bars = [], max = 0, format = (v) => v, height = 0, labelWidth = 104 } = $props();

  const h = $derived(height || Math.max(56, bars.length * 27 + 8));

  const option = $derived({
    animationDuration: 350,
    grid: { left: labelWidth, right: 52, top: 4, bottom: 4, containLabel: false },
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'shadow', shadowStyle: { color: 'rgba(164,164,164,0.10)' } },
      formatter: (ps) => {
        const p = ps[0];
        const b = bars[p.dataIndex] || {};
        return `${b.sub ? b.sub + ' · ' : ''}${p.name}: ${format(b.value)}`;
      },
    },
    xAxis: { type: 'value', max: max || null, show: false },
    yAxis: {
      type: 'category',
      inverse: true,
      data: bars.map((b) => b.label),
      axisLine: { show: false },
      axisTick: { show: false },
      axisLabel: { color: cssToken('--chart-axis', '#a4a4a4'), fontSize: 11, width: labelWidth - 12, overflow: 'truncate' },
    },
    series: [
      {
        type: 'bar',
        barWidth: 10,
        showBackground: true,
        backgroundStyle: { color: cssToken('--chart-surface', '#333333'), borderRadius: 5 },
        data: bars.map((b) => ({ value: b.value, itemStyle: { color: b.color || chartPalette()[0], borderRadius: [0, 5, 5, 0] } })),
        label: {
          show: true,
          position: 'right',
          color: cssToken('--foreground', '#fcfcfc'),
          fontSize: 11,
          fontWeight: 600,
          formatter: (p) => format(bars[p.dataIndex]?.value ?? p.value),
        },
      },
    ],
  });
</script>

<EChart {option} height={h} />
