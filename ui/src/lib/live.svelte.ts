import { ApiError, api } from './api';
import type { Point, Snapshot } from './types';

const HISTORY_MS = 3_600_000; // 1 h
const IFACE_HISTORY_MS = 600_000; // 10 min per interface

/**
 * Live metrics. Snapshots arrive every 250 ms, so the history arrays are kept
 * outside Svelte's deep reactivity and mutated in place; reading them
 * subscribes to `version`, which bumps on every update.
 */
class Live {
  snap = $state.raw<Snapshot | null>(null);
  connected = $state(false);
  version = $state(0);
  #history: Point[] = [];
  #ifaces: Record<string, { t: number[]; rx: number[]; tx: number[] }> = {};
  /** Server clock minus local clock (ms), so charts can scroll in server time. */
  offset = 0;

  get history(): Point[] {
    void this.version;
    return this.#history;
  }
  /** Per-interface rx/tx history collected since the page loaded. */
  get ifaces() {
    void this.version;
    return this.#ifaces;
  }

  setHistory(h: Point[]) {
    this.#history = h;
    this.version++;
  }

  push(s: Snapshot) {
    const now = Date.now();
    // Messages arrive after they were stamped, so the largest (snap.t - now) is
    // the best estimate of the clock offset; decay slowly to follow drift.
    this.offset = this.version === 0 ? s.t - now : Math.max(s.t - now, this.offset - 1);

    const h = this.#history;
    h.push({ t: s.t, cpu: s.cpu, mem: s.mem_total ? (s.mem_used / s.mem_total) * 100 : 0, rx: s.rx_bps, tx: s.tx_bps });
    dropBefore(h, s.t - HISTORY_MS, (p) => p.t);
    for (const n of s.net) {
      const e = (this.#ifaces[n.name] ??= { t: [], rx: [], tx: [] });
      e.t.push(s.t);
      e.rx.push(n.rx_bps);
      e.tx.push(n.tx_bps);
      let i = 0;
      while (i < e.t.length && e.t[i] < s.t - IFACE_HISTORY_MS) i++;
      if (i) {
        e.t.splice(0, i);
        e.rx.splice(0, i);
        e.tx.splice(0, i);
      }
      // New wrapper (same arrays) so consumers see a changed value.
      this.#ifaces[n.name] = { t: e.t, rx: e.rx, tx: e.tx };
    }
    this.snap = s;
    this.version++;
  }
}

function dropBefore<T>(a: T[], cut: number, t: (x: T) => number) {
  let i = 0;
  while (i < a.length && t(a[i]) < cut) i++;
  if (i) a.splice(0, i);
}

export const live = new Live();

/** Current time on the server's clock (ms). */
export const serverNow = () => Date.now() + live.offset;

/** Points from the last `ms` milliseconds (history is sorted by time). */
export function lastMs(points: Point[], ms: number): Point[] {
  if (!points.length) return points;
  const cut = points[points.length - 1].t - ms;
  let lo = 0;
  let hi = points.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (points[mid].t < cut) lo = mid + 1;
    else hi = mid;
  }
  return points.slice(lo);
}

let ws: WebSocket | null = null;
let wanted = false;
let retry: ReturnType<typeof setTimeout> | undefined;

export async function connectLive() {
  wanted = true;
  try {
    live.setHistory(await api<Point[]>('/metrics/history'));
  } catch {
    /* graphs start empty */
  }
  open();
}

export function disconnectLive() {
  wanted = false;
  clearTimeout(retry);
  ws?.close();
  ws = null;
  live.connected = false;
}

function open() {
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  ws = new WebSocket(`${proto}://${location.host}/api/live`);
  ws.onopen = () => (live.connected = true);
  ws.onmessage = (e) => live.push(JSON.parse(e.data) as Snapshot);
  ws.onclose = () => {
    live.connected = false;
    ws = null;
    // Check the session before reconnecting: a 401 here signs the UI out
    // (via the api() handler), anything else just retries later.
    if (wanted) retry = setTimeout(reconnect, 3000);
  };
}

async function reconnect() {
  if (!wanted) return;
  try {
    await api('/me');
    if (wanted) open();
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) onExpired?.();
    else if (wanted) retry = setTimeout(reconnect, 3000);
  }
}

let onExpired: (() => void) | null = null;
/** Called when the live connection finds the session has ended. */
export function onLiveExpired(h: () => void) {
  onExpired = h;
}
