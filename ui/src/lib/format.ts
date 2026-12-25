const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];

export function bytes(n: number, digits = 1): string {
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  const i = Math.min(UNITS.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  const v = n / 1024 ** i;
  return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(digits)} ${UNITS[i]}`;
}

/** Decimal units, as drives are sold. */
export function capacity(n: number): string {
  const u = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  if (n <= 0) return '0 B';
  const i = Math.min(u.length - 1, Math.floor(Math.log10(n) / 3));
  const v = n / 1000 ** i;
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
}

export function rate(bytesPerSec: number): string {
  if (bytesPerSec < 1) return '0 B/s';
  return bytes(bytesPerSec) + '/s';
}

export function duration(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

export function pct(v: number, digits = 0): string {
  return `${(Number.isFinite(v) ? v : 0).toFixed(digits)}%`;
}

export function time(ms: number): string {
  return new Date(ms).toLocaleString(undefined, {
    month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit',
  });
}

/** Severity class for a usage percentage. */
export function level(p: number, warn = 75, bad = 90): '' | 'warn' | 'bad' {
  return p >= bad ? 'bad' : p >= warn ? 'warn' : '';
}

/** Power-on hours as a friendly age. */
export function age(hours: number | null | undefined): string {
  if (hours == null) return '—';
  if (hours < 48) return `${hours} h`;
  const days = hours / 24;
  if (days < 60) return `${Math.round(days)} days`;
  const years = days / 365.25;
  return years < 1 ? `${Math.round(days / 30.4)} months` : `${years.toFixed(1)} years`;
}

export function ago(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} d ago`;
}

export const healthCls = (h: string) => ({ ok: 'ok', warn: 'warn', bad: 'bad', unknown: '' })[h] ?? '';
export const healthLabel = (h: string) => ({ ok: 'Healthy', warn: 'Warning', bad: 'Failing', unknown: 'Unknown' })[h] ?? h;

/** "HDD · 7200 rpm", "SATA SSD", "NVMe". */
export function diskKind(d: { transport: string; rotational: boolean }): string {
  if (d.transport === 'nvme') return 'NVMe SSD';
  const t = d.transport === 'unknown' ? '' : d.transport.toUpperCase() + ' ';
  return t + (d.rotational ? 'HDD' : 'SSD');
}

// Model-number patterns → product names people recognise. Checked in order; the
// first match wins. Anything unknown falls back to a tidied model number.
const FAMILIES: [RegExp, string][] = [
  // Seagate: ST<capacity><series><variant>-<firmware/region>
  [/^ST\d+NM\d/i, 'Seagate Exos'],
  [/^ST\d+NE\d/i, 'Seagate IronWolf Pro'],
  [/^ST\d+NT\d/i, 'Seagate IronWolf Pro'],
  [/^ST\d+VN\d/i, 'Seagate IronWolf'],
  [/^ST\d+VX\d/i, 'Seagate SkyHawk'],
  [/^ST\d+DM\d/i, 'Seagate BarraCuda'],
  [/^ST\d+LM\d/i, 'Seagate BarraCuda'],
  // WD hard drives: WDC WD<capacity><series>-<variant>
  [/^(WDC )?WD\d+EF(Z|P|B)X/i, 'WD Red Plus'],
  [/^(WDC )?WD\d+EFZZ/i, 'WD Red Plus'],
  [/^(WDC )?WD\d+EFAX/i, 'WD Red (SMR)'],
  [/^(WDC )?WD\d+EFRX/i, 'WD Red'],
  [/^(WDC )?WD\d+(FFBX|FFWX|KFBX)/i, 'WD Red Pro'],
  [/^(WDC )?WD\d+PUR/i, 'WD Purple'],
  [/^(WDC )?WD\d+FZ/i, 'WD Black'],
  [/^(WDC )?WD\d+(EZ|AZ)/i, 'WD Blue'],
  [/^(WDC )?WD\d+(EDAZ|EMAZ|EDBZ)/i, 'WD (white label)'],
  [/^(WDC |HGST )?(WUH|WUS|HUH|HUS)\d/i, 'WD Ultrastar'],
  [/^TOSHIBA MG\d/i, 'Toshiba MG Enterprise'],
  [/^TOSHIBA HDWG/i, 'Toshiba N300'],
  [/^TOSHIBA HDW[DQRT]/i, 'Toshiba'],
  // WD SSDs: WDS<capacity><gen><line><form>
  [/^WDS\d+T?\d?T1X0E/i, 'WD Black SN850'],
  [/^WDS\d+T?\d?T2X0E/i, 'WD Black SN850X'],
  [/^WDS\d+T?\d?T3X0E/i, 'WD Black SN770'],
  [/^WDS\d+T?\d?T3X0C/i, 'WD Black SN750'],
  [/^WDS\d+T?\d?T2B0C/i, 'WD Blue SN550'],
  [/^WDS\d+T?\d?T3B0C/i, 'WD Blue SN570'],
  [/^WDS\d+T?\d?T3B0E/i, 'WD Blue SN580'],
  [/^WDS\d+T?\d?T\dB0A/i, 'WD Blue SATA SSD'],
  [/^WD_?BLACK\s*(SN\w+)/i, 'WD Black $1'],
  [/^WD (Blue|Red|Green) (SN\w+)/i, 'WD $1 $2'],
  // Others
  [/SX8200PN/i, 'ADATA XPG SX8200 Pro'],
  [/SX8100NP/i, 'ADATA XPG SX8100'],
  [/^SHPP41/i, 'SK hynix Platinum P41'],
  [/^SHGP31/i, 'SK hynix Gold P31'],
  [/SDSSDHII|Ultra II/i, 'SanDisk Ultra II'],
  [/SDSSDH3|Ultra 3D/i, 'SanDisk Ultra 3D'],
  [/SDSSDA/i, 'SanDisk SSD Plus'],
  [/^CT\d+MX500/i, 'Crucial MX500'],
  [/^CT\d+BX500/i, 'Crucial BX500'],
  [/^CT\d+(P\d+\w*?)SSD/i, 'Crucial $1'],
  [/^KINGSTON SA400/i, 'Kingston A400'],
  [/^KINGSTON SNV2S/i, 'Kingston NV2'],
  [/^KINGSTON SKC3000/i, 'Kingston KC3000'],
  [/^Samsung SSD (\d+\s?(EVO|PRO|QVO)(\s?Plus)?)/i, 'Samsung $1'],
  [/^(INTEL )?SSDPE[KX]/i, 'Intel NVMe SSD'],
  [/^(INTEL )?SSDSC/i, 'Intel SATA SSD'],
];

/** Short, recognisable product name for a drive model string. */
export function shortModel(model: string): string {
  const m = model.trim().replace(/_/g, ' ').replace(/\s+/g, ' ');
  for (const [re, name] of FAMILIES) {
    const hit = m.match(re) ?? model.match(re);
    if (hit) return name.replace(/\$(\d)/g, (_, i) => hit[+i] ?? '');
  }
  // Unknown: drop capacity suffixes and the firmware/region tail ("-2TV103").
  return m.replace(/\s?\d+(\.\d+)?\s?(GB|TB|G|T)\b/gi, '').replace(/-[A-Z0-9]{4,}$/i, '').trim() || model;
}

const KINDS: Record<string, string> = {
  ethernet: 'Ethernet', wifi: 'Wi-Fi', bridge: 'Bridge', bond: 'Bond', vlan: 'VLAN', veth: 'veth',
  tun: 'Tunnel', wireguard: 'WireGuard', loopback: 'Loopback', virtual: 'Virtual',
};
export const linkKind = (k: string) => KINDS[k] ?? k;

export function linkSpeed(mbps: number | null | undefined): string | null {
  if (!mbps) return null;
  return mbps >= 1000 ? `${+(mbps / 1000).toFixed(1)} Gb/s` : `${mbps} Mb/s`;
}

/** "10 Gb/s · Full · Fiber" (physical) or "Bridge" (virtual, no speed). */
export function linkSummary(l: { kind: string; speed_mbps: number | null; duplex: string | null; media: string | null } | null | undefined): string {
  if (!l) return '';
  const parts = [
    linkSpeed(l.speed_mbps),
    l.duplex ? l.duplex[0].toUpperCase() + l.duplex.slice(1) : null,
    l.media,
  ].filter(Boolean);
  if (l.kind !== 'ethernet') parts.unshift(linkKind(l.kind));
  return parts.join(' · ');
}

/** Text color matching the heat fill (`.heat-x` / `.heat-y`) at p% of its scale. */
export function heatColor(p: number): string {
  return p >= 92 ? 'var(--bad)' : p >= 80 ? 'var(--orange)' : p >= 60 ? 'var(--warn)' : 'var(--ok)';
}

/** Temperatures on the same scale: 20 °C → 0%, 65 °C → 60% (yellow), 80 °C → 80% (orange), 95 °C → 100%. */
export function tempPct(c: number): number {
  return Math.min(100, Math.max(3, ((c - 20) / 75) * 100));
}

/** Whether a version ("4.10", "0.1.2") is `min` or newer. */
export function atLeast(version: string, min: string): boolean {
  const [a, b] = [version, min].map((v) => v.split('.').map((x) => parseInt(x) || 0));
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    if ((a[i] ?? 0) !== (b[i] ?? 0)) return (a[i] ?? 0) > (b[i] ?? 0);
  }
  return true;
}
