export const AGENT_KINDS = {
  echo:    { label: '测试回声', icon: 'E', color: '#0662d3', gradient: 'linear-gradient(135deg,#0662d3,#2787f8)' },
  hermes:  { label: 'Hermes Agent', icon: 'H', color: '#0052b4', gradient: 'linear-gradient(135deg,#0052b4,#57a1f9)' },
  pi:      { label: 'Pi（直接任务）', icon: 'π', color: '#c37827', gradient: 'linear-gradient(135deg,#c37827,#f7b74e)' },
  session: { label: 'Herdr（终端 Agent）', icon: '◉', color: '#6a22b5', gradient: 'linear-gradient(135deg,#6a22b5,#8a48cf)' },
  cli:     { label: '本机 CLI', icon: '>_', color: '#0f766e', gradient: 'linear-gradient(135deg,#0f766e,#2dd4bf)' },
  root:    { label: '顶级权限', icon: 'W', color: '#dc2626', gradient: 'linear-gradient(135deg,#991b1b,#f97316)' },
};

const ALIASES = { native: 'echo', herdr: 'session' };

export function canonicalKind(k) {
  const n = String(k || '').toLowerCase();
  if (ALIASES[n]) return ALIASES[n];
  return AGENT_KINDS[n] ? n : 'echo';
}

export function kindMeta(k) {
  return AGENT_KINDS[canonicalKind(k)] || AGENT_KINDS.echo;
}

export function kindLabel(k) {
  return kindMeta(k).label;
}

export function kindIcon(k) {
  return kindMeta(k).icon;
}

export function kindColor(k) {
  return kindMeta(k).color;
}