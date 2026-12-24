const PALETTE_FALLBACK = ['#2787f8', '#8a48cf', '#fc2a97', '#f7b74e', '#56e3c2', '#f53f33', '#57a1f9', '#a4a4a4'];
const STATUS_FALLBACK = { success: '#56e3c2', warning: '#f7b74e', danger: '#f53f33', info: '#2787f8' };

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
  const border = cssToken('--border', '#333333');
  const axis = cssToken('--chart-axis', '#a4a4a4');
  const popover = cssToken('--popover', '#222222');
  const popoverFg = cssToken('--popover-foreground', '#fcfcfc');
  const fg = cssToken('--muted-foreground', '#c1c1c1');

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