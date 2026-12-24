<script>
  import EChart from './EChart.svelte';

  let { bars = [], max = 0, format = (v) => v, height = 0, labelWidth = 104 } = $props();

  const h = $derived(height || Math.max(56, bars.length * 27 + 8));

  const option = $derived({
    animationDuration: 350,
    grid: { left: labelWidth, right: 52, top: 4, bottom: 4, containLabel: false },
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'shadow', shadowStyle: { color: 'rgba(88,166,255,0.08)' } },
      backgroundColor: '#0e161f',
      borderColor: '#243244',
      borderWidth: 1,
      textStyle: { color: '#d7e0ea', fontSize: 12 },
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
      axisLabel: { color: '#9fb0c2', fontSize: 11, width: labelWidth - 12, overflow: 'truncate' },
    },
    series: [
      {
        type: 'bar',
        barWidth: 10,
        showBackground: true,
        backgroundStyle: { color: '#16212c', borderRadius: 5 },
        data: bars.map((b) => ({ value: b.value, itemStyle: { color: b.color || '#58a6ff', borderRadius: [0, 5, 5, 0] } })),
        label: {
          show: true,
          position: 'right',
          color: '#e6edf3',
          fontSize: 11,
          fontWeight: 600,
          formatter: (p) => format(bars[p.dataIndex]?.value ?? p.value),
        },
      },
    ],
  });
</script>

<EChart {option} height={h} />
