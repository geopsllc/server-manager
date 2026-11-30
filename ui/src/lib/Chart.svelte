<script lang="ts">
  /**
   * Lightweight SVG area chart with a value axis (left) and a time axis (bottom).
   * One or more series share the y-axis; the scale picks "nice" round ticks
   * from the data unless `max` fixes the top.
   */
  import { serverNow } from './live.svelte';

  interface Series {
    values: number[];
    color: string;
    label?: string;
  }
  let {
    series,
    t,
    window: windowMs,
    height = 64,
    max,
    zero = true,
    minTop = 0,
    base = 1000,
    capacity,
    format = (v: number) => String(+v.toFixed(2)),
    axes = true,
    yTicks = 4,
    xTicks = 5,
    smooth = false,
  }: {
    series: Series[];
    /** Timestamps (ms) for each value; enables the time axis. */
    t?: number[];
    /** Width of the time window in ms, ending at the last timestamp (defaults to the data's span). */
    window?: number;
    height?: number;
    /** Fixed y max (e.g. 100 for percentages); auto-scales when omitted. */
    max?: number;
    /** Start the y axis at 0 (false: fit to the data, e.g. temperatures). */
    zero?: boolean;
    /** Smallest auto-scaled top, so a quiet series doesn't fill the chart with noise. */
    minTop?: number;
    /** 1024 for byte values, so ticks land on round KiB/MiB. */
    base?: number;
    /** Number of x slots when there are no timestamps; defaults to the longest series. */
    capacity?: number;
    format?: (v: number) => string;
    axes?: boolean;
    yTicks?: number;
    xTicks?: number;
    /** Live chart: scroll continuously with the clock instead of jumping per update. */
    smooth?: boolean;
  } = $props();

  /** Smooth charts trail real time slightly so the newest point is always drawn. */
  const LAG = 500;
  /** At most this many points per series are drawn; denser data is averaged into time buckets. */
  const MAX_POINTS = 600;

  const W = 1000;
  const id = Math.random().toString(36).slice(2);

  // ---- y scale -------------------------------------------------------------
  function niceStep(range: number, count: number): number {
    const scale = base === 1024 && range >= 1024 ? 1024 ** Math.floor(Math.log(range) / Math.log(1024)) : 1;
    const raw = range / scale / count;
    const mag = 10 ** Math.floor(Math.log10(raw));
    const n = raw / mag;
    return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 2.5 ? 2.5 : n <= 5 ? 5 : 10) * mag * scale;
  }

  // Average into buckets aligned to absolute time, so buckets don't shift as data scrolls.
  let data = $derived.by(() => {
    const len = Math.max(0, ...series.map((s) => s.values.length));
    if (!t || t.length < 2) return { t, series };
    const span = windowMs ?? t[t.length - 1] - t[0];
    // Keep a little data beyond the left edge for smooth scrolling.
    const cut = t[t.length - 1] - span * 1.1;
    let start = 0;
    while (start < t.length && t[start] < cut) start++;
    const visible = t.length - start;
    // With a fixed window, always bucket so the line looks the same from the first point
    // to a full window (no sudden smoothing once the data gets dense).
    if (!windowMs && visible <= MAX_POINTS) {
      return start ? { t: t.slice(start), series: series.map((s) => ({ ...s, values: s.values.slice(Math.max(0, start - (t.length - s.values.length))) })) } : { t, series };
    }
    const bucket = span / MAX_POINTS;
    const bt: number[] = [];
    const sums = series.map(() => [] as number[]);
    let cur = -1;
    let n = 0;
    for (let i = start; i < t.length; i++) {
      const b = Math.floor(t[i] / bucket);
      if (b !== cur) {
        if (n) for (const a of sums) a[a.length - 1] /= n;
        cur = b;
        n = 0;
        bt.push((b + 0.5) * bucket);
        for (const a of sums) a.push(0);
      }
      n++;
      series.forEach((s, k) => (sums[k][sums[k].length - 1] += s.values[i - (len - s.values.length)] ?? 0));
    }
    if (n) for (const a of sums) a[a.length - 1] /= n;
    // The last bucket's centre may lie in the future; pin it to the newest sample.
    bt[bt.length - 1] = Math.min(bt[bt.length - 1], t[t.length - 1]);
    return { t: bt, series: series.map((s, k) => ({ ...s, values: sums[k] })) };
  });

  let scale = $derived.by(() => {
    // Scale to what is on screen only: data kept past the left edge for scrolling
    // must not hold the axis up after a peak has scrolled away.
    const tt = data.t;
    const cut = windowMs && tt?.length ? tt[tt.length - 1] - windowMs : -Infinity;
    const vals = data.series
      .flatMap((s) => (tt ? s.values.filter((_, i) => tt[tt.length - s.values.length + i] >= cut) : s.values))
      .filter(Number.isFinite);
    let hi = max ?? Math.max(minTop, ...vals, 0);
    let lo = zero ? 0 : Math.min(...(vals.length ? vals : [0]));
    if (hi <= lo) hi = lo + (lo === 0 ? 1 : Math.abs(lo) * 0.1 || 1);
    const step = niceStep(hi - lo, yTicks);
    if (max === undefined) hi = Math.ceil(hi / step) * step;
    if (!zero) lo = Math.floor(lo / step) * step;
    if (hi <= lo) hi = lo + step;
    const ticks: number[] = [];
    for (let v = lo; v <= hi + step * 1e-6; v += step) ticks.push(+v.toPrecision(12));
    return { lo, hi, ticks };
  });
  const yPos = (v: number) => height - ((Math.min(Math.max(v, scale.lo), scale.hi) - scale.lo) / (scale.hi - scale.lo)) * height;
  const tickLabel = (v: number) => format(v).replace(/\.0(?=\D|$)/, '');

  // ---- x scale -------------------------------------------------------------
  let n = $derived(Math.max(2, capacity ?? Math.max(0, ...series.map((s) => s.values.length))));
  let dom = $derived.by(() => {
    const tt = data.t;
    if (!tt?.length) return null;
    const end = tt[tt.length - 1];
    const start = windowMs ? end - windowMs : tt[0];
    return end > start ? { start, end } : null;
  });

  function xAt(values: number[], i: number): number {
    const tt = data.t;
    if (dom && tt) {
      const ti = tt[tt.length - values.length + i];
      return ((ti - dom.start) / (dom.end - dom.start)) * W;
    }
    return ((n - values.length + i) / (n - 1)) * W;
  }

  function path(values: number[], close: boolean) {
    if (values.length < 2) return '';
    const pts = values.map((v, i) => `${xAt(values, i).toFixed(1)},${yPos(v).toFixed(1)}`);
    const line = 'M' + pts.join('L');
    if (!close) return line;
    return `${line}L${xAt(values, values.length - 1).toFixed(1)},${height}L${xAt(values, 0).toFixed(1)},${height}Z`;
  }

  const MIN = 60_000;
  const HOUR = 60 * MIN;
  const DAY = 24 * HOUR;
  const STEPS = [10_000, 15_000, 30_000, MIN, 2 * MIN, 5 * MIN, 10 * MIN, 15 * MIN, 30 * MIN, HOUR, 2 * HOUR, 3 * HOUR, 6 * HOUR, 12 * HOUR, DAY, 2 * DAY, 7 * DAY, 14 * DAY, 30 * DAY];

  let xt = $derived.by(() => {
    if (!dom) return [];
    const span = dom.end - dom.start;
    const step = STEPS.find((s) => span / s <= xTicks) ?? STEPS[STEPS.length - 1];
    // Align ticks to local wall-clock boundaries (whole minutes, hours, days).
    const off = -new Date(dom.end).getTimezoneOffset() * MIN;
    const fmt: Intl.DateTimeFormatOptions =
      step >= DAY ? { month: 'short', day: 'numeric' } : step < MIN ? { hour: '2-digit', minute: '2-digit', second: '2-digit' } : { hour: '2-digit', minute: '2-digit' };
    const out: { x: number; label: string }[] = [];
    // Smooth charts scroll, so also lay out ticks just past both edges.
    const from = smooth ? dom.start - span * 0.25 : dom.start;
    const to = smooth ? dom.end + span * 0.25 : dom.end;
    for (let v = Math.ceil((from + off) / step) * step - off; v <= to; v += step) {
      const x = (v - dom.start) / span;
      if (smooth || (x > 0.04 && x < 0.96)) out.push({ x, label: new Date(v).toLocaleString([], fmt) });
    }
    return out;
  });

  let g = $state<SVGGElement>();
  let xa = $state<HTMLDivElement>();
  $effect(() => {
    if (!smooth || !windowMs) return;
    let raf = 0;
    const frame = () => {
      if (dom) {
        // How far the clock has moved past the newest drawn point, as a fraction of the window.
        const shift = (serverNow() - LAG - dom.end) / windowMs;
        g?.setAttribute('transform', `translate(${(-shift * W).toFixed(2)},0)`);
        if (xa) xa.style.transform = `translateX(${(-shift * 100).toFixed(3)}%)`;
      }
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(raf);
  });
</script>

<div class="chart" class:axes>
  {#if axes}
    <div class="yaxis" style:height="{height}px">
      {#each scale.ticks as v}
        <span style:top="{(yPos(v) / height) * 100}%">{tickLabel(v)}</span>
      {/each}
      <div class="sizer" aria-hidden="true">{#each scale.ticks as v}<div>{tickLabel(v)}</div>{/each}</div>
    </div>
  {/if}
  <div class="plot" class:clip={smooth} style:height="{height}px">
    <svg viewBox="0 0 {W} {height}" preserveAspectRatio="none" aria-hidden="true">
      <defs>
        {#each series as s, i}
          <linearGradient id="g{id}{i}" x1="0" x2="0" y1="0" y2="1">
            <stop offset="0%" stop-color={s.color} stop-opacity="0.28" />
            <stop offset="100%" stop-color={s.color} stop-opacity="0" />
          </linearGradient>
        {/each}
      </defs>
      {#each scale.ticks as v, i}
        <line x1="0" x2={W} y1={yPos(v)} y2={yPos(v)} class={i === 0 ? 'base' : 'grid'} />
      {/each}
      <g bind:this={g}>
        {#each xt as x}
          <line x1={x.x * W} x2={x.x * W} y1="0" y2={height} class="grid" />
        {/each}
        {#each data.series as s, i}
          <path d={path(s.values, true)} fill="url(#g{id}{i})" />
          <path d={path(s.values, false)} fill="none" stroke={s.color} stroke-width="1.6" vector-effect="non-scaling-stroke" stroke-linejoin="round" />
        {/each}
      </g>
    </svg>
  </div>
  {#if axes && xt.length}
    <div></div>
    <div class="xaxis" class:clip={smooth}>
      <div class="xin" bind:this={xa}>
        {#each xt as x}<span style:left="{x.x * 100}%">{x.label}</span>{/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .chart { position: relative; width: 100%; }
  .chart.axes { display: grid; grid-template-columns: auto 1fr; column-gap: 8px; padding-top: 6px; }
  .plot { position: relative; min-width: 0; }
  svg { width: 100%; height: 100%; display: block; overflow: visible; }
  .grid { stroke: var(--border); stroke-width: 1; vector-effect: non-scaling-stroke; stroke-dasharray: 2 4; }
  .base { stroke: var(--border-strong); stroke-width: 1; vector-effect: non-scaling-stroke; }
  .yaxis { position: relative; font-size: 10.5px; color: var(--faint); font-variant-numeric: tabular-nums; }
  .yaxis span { position: absolute; right: 0; transform: translateY(-50%); white-space: nowrap; line-height: 1; }
  .sizer { visibility: hidden; height: 0; overflow: hidden; white-space: nowrap; }
  .xaxis { position: relative; height: 16px; font-size: 10.5px; color: var(--faint); font-variant-numeric: tabular-nums; }
  /* Clip sideways without creating layout overflow (labels past the edges would widen the page). */
  .clip { overflow-x: clip; overflow-y: visible; }
  .xin { position: absolute; inset: 0; will-change: transform; }
  .xaxis span { position: absolute; top: 4px; transform: translateX(-50%); white-space: nowrap; line-height: 1; }
</style>
