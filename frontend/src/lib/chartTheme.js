const PALETTE_FALLBACK = ['#8a9efd', '#ee83d2', '#2ca2a5', '#e49f39', '#dd4466', '#52ad41', '#a1b5ff', '#9d9fad'];
const STATUS_FALLBACK = { success: '#52ad41', warning: '#f0c073', danger: '#dd4466', info: '#8a9efd' };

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
  const border = cssToken('--border', '#4a4b5d');
  const axis = cssToken('--chart-axis', '#acafbd');
  const popover = cssToken('--popover', '#343546');
  const popoverFg = cssToken('--popover-foreground', '#dde0e7');
  const fg = cssToken('--muted-foreground', '#bbc0ce');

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