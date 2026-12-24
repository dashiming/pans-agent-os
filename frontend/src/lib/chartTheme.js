const PALETTE_FALLBACK = ['#8dd2ce', '#00e6a1', '#eae557', '#ff5a25', '#d34445', '#6c7991', '#5ea3a3', '#81c7c6'];
const STATUS_FALLBACK = { success: '#00e6a1', warning: '#eae557', danger: '#d34445', info: '#8dd2ce' };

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
  const border = cssToken('--border', '#115d65');
  const axis = cssToken('--chart-axis', '#60b1ac');
  const popover = cssToken('--popover', '#184f5c');
  const popoverFg = cssToken('--popover-foreground', '#cbf1f7');
  const fg = cssToken('--muted-foreground', '#81c7c6');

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