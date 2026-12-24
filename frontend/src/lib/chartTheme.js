const PALETTE_FALLBACK = ['#ffbd38', '#34d399', '#38bdf8', '#c084fc', '#fb2c36', '#2dd4bf', '#f97316', '#ffe6cb'];
const STATUS_FALLBACK = { success: '#4ade80', warning: '#ffbd38', danger: '#fb2c36', info: '#38bdf8' };

let _palette = null;

export function cssToken(name, fallback = '') {
  if (typeof document === 'undefined') return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

export function chartPalette() {
  if (_palette) return _palette;
  if (typeof document === 'undefined') { _palette = [...PALETTE_FALLBACK]; return _palette; }
  _palette = Array.from({ length: 8 }, (_, i) => cssToken(`--chart-${i + 1}`, PALETTE_FALLBACK[i]));
  return _palette;
}

export function chartStatusColors() {
  return {
    success: cssToken('--chart-success', STATUS_FALLBACK.success),
    warning: cssToken('--chart-warning', STATUS_FALLBACK.warning),
    danger: cssToken('--chart-danger', STATUS_FALLBACK.danger),
    info: cssToken('--chart-info', STATUS_FALLBACK.info),
  };
}

export function echartTheme() {
  const palette = chartPalette();
  const border = cssToken('--border', '#2a3a36');
  const axis = cssToken('--chart-axis', '#a79f8e');
  const popover = cssToken('--popover', '#0e2423');
  const popoverFg = cssToken('--popover-foreground', '#ffe6cb');
  const fg = cssToken('--muted-foreground', '#c9b39e');

  const axisCommon = {
    axisLine: { lineStyle: { color: border } },
    axisTick: { show: false },
    splitLine: { lineStyle: { color: border } },
    axisLabel: { color: axis },
  };

  return {
    color: palette,
    backgroundColor: 'transparent',
    textStyle: { fontFamily: 'inherit', color: fg },
    tooltip: {
      backgroundColor: popover,
      borderColor: border,
      borderWidth: 1,
      borderRadius: 8,
      padding: [8, 10],
      textStyle: { color: popoverFg, fontSize: 12 },
      extraCssText: 'box-shadow:0 8px 24px rgba(0,0,0,.45);',
    },
    legend: { textStyle: { color: axis } },
    categoryAxis: axisCommon,
    valueAxis: axisCommon,
  };
}

let _registered = false;

export function registerChartTheme(echarts) {
  if (_registered) return;
  _registered = true;
  echarts.registerTheme('pans', echartTheme());
}