<script lang="ts">
  /** Transfer cards: server-side copy/move jobs and browser uploads. */
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import { bytes } from './format';
  import { baseOf } from './fileUtil';
  import { uploads, pause as upPause, resume as upResume, stop as upStop, dismiss as upDismiss } from './uploads.svelte';
  import type { FsJob } from './types';

  let {
    jobs,
    onaction,
    mine,
  }: {
    jobs: FsJob[];
    onaction: (id: number, action: 'pause' | 'resume' | 'cancel' | 'dismiss') => void;
    /** Shown in this pane? Gets the destination folder and the first source (empty for uploads). */
    mine: (dest: string, source: string) => boolean;
  } = $props();

  type Card = {
    key: string;
    kind: 'job' | 'upload';
    id: number;
    title: string;
    state: string;
    done: number;
    total: number;
    files: string;
    current: string;
    errors: string[];
  };

  const OPS: Record<string, string> = { copy: 'Copying', move: 'Moving' };
  const DONE: Record<string, string> = { copy: 'Copied', move: 'Moved' };
  const what = (n: number, first: string) => (n === 1 ? `“${baseOf(first)}”` : `${n} items`);

  let cards = $derived.by((): Card[] => {
    const out: Card[] = jobs.filter((j) => mine(j.dest, j.sources[0] ?? '')).map((j) => ({
      key: `j${j.id}`,
      kind: 'job',
      id: j.id,
      title: `${['done', 'stopped'].includes(j.state) ? DONE[j.op] : OPS[j.op]} ${what(j.sources.length, j.sources[0])} to ${baseOf(j.dest)}`,
      state: j.state,
      done: j.done_bytes,
      total: j.total_bytes,
      files: `${j.done_files.toLocaleString()} of ${j.total_files.toLocaleString()} files${j.skipped ? ` · ${j.skipped} skipped` : ''}`,
      current: j.current ? baseOf(j.current) : '',
      errors: j.errors,
    }));
    for (const u of uploads.list.filter((u) => mine(u.dir, ''))) {
      out.push({
        key: `u${u.id}`,
        kind: 'upload',
        id: u.id,
        title: `${u.state === 'done' ? 'Uploaded' : 'Uploading'} ${u.items.length === 1 ? `“${u.items[0].file.name}”` : `${u.items.length} files`} to ${baseOf(u.dir)}`,
        state: u.state,
        done: u.doneBefore + u.current,
        total: u.total,
        files: `${Math.min(u.index + (u.state === 'done' ? 0 : 1), u.items.length)} of ${u.items.length} files${u.skipped ? ` · ${u.skipped} skipped` : ''}`,
        current: u.currentName,
        errors: u.error ? [u.error] : [],
      });
    }
    return out.filter((c) => !gone.has(c.key));
  });

  // A finished card goes 4 s after it shows Finished; one with problems stays until closed.
  // It hides here at once; the server's copy is dismissed in the background.
  let gone = $state(new Set<string>());
  const timers = new Map<string, ReturnType<typeof setTimeout>>();
  $effect(() => {
    for (const c of cards) {
      if (['done', 'stopped'].includes(c.state) && !c.errors.length && !timers.has(c.key)) {
        timers.set(c.key, setTimeout(() => close(c), 4000));
      }
    }
  });
  let now = $state(Date.now());
  // Numbers refresh once a second; speed and ETA are a 10 s running average.
  const samples = new Map<string, { t: number; b: number }[]>();
  let stats = $state<Record<string, { speed: number; eta: number; done: number }>>({});

  onMount(() => {
    const tick = () => {
      now = Date.now();
      const next: typeof stats = {};
      for (const c of cards) {
        const s = samples.get(c.key) ?? [];
        s.push({ t: now, b: c.done });
        while (s.length > 1 && now - s[0].t > 10_000) s.shift();
        samples.set(c.key, s);
        const speed = s.length > 1 && c.state === 'running' ? (s.at(-1)!.b - s[0].b) / ((s.at(-1)!.t - s[0].t) / 1000) : 0;
        next[c.key] = { speed, eta: speed > 0 ? (c.total - c.done) / speed : 0, done: c.done };
      }
      stats = next;
    };
    tick();
    const t = setInterval(tick, 1000);
    return () => {
      clearInterval(t);
      timers.forEach(clearTimeout);
    };
  });

  function close(c: Card) {
    clearTimeout(timers.get(c.key));
    gone = new Set(gone).add(c.key);
    samples.delete(c.key);
    if (c.kind === 'job') onaction(c.id, 'dismiss');
    else upDismiss(c.id);
  }

  function eta(s: number) {
    if (!s || !Number.isFinite(s)) return '';
    if (s < 60) return `${Math.ceil(s)} s left`;
    if (s < 3600) return `${Math.ceil(s / 60)} min left`;
    return `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min left`;
  }

  const pctOf = (c: Card) => (c.total ? Math.min(100, (c.done / c.total) * 100) : c.state === 'done' ? 100 : 0);
  const splitBytes = (n: number) => {
    const [v, u] = bytes(n).split(' ');
    return { v, u };
  };
  const STATE: Record<string, string> = { planning: 'Counting files…', paused: 'Paused', conflict: 'Waiting for your answer…', failed: 'Failed', stopped: 'Stopped', interrupted: 'Interrupted by a restart of the agent' };
  let expanded = $state<string | null>(null);
</script>

{#if cards.length}
  <div class="stack">
    {#each cards as c (c.key)}
      {@const p = pctOf(c)}
      {@const st = stats[c.key]}
      {@const d = splitBytes(st?.done ?? c.done)}
      {@const t = splitBytes(c.total)}
      {#if c.state === 'queued'}
        <div class="qline">
          <span class="ico"><Icon name={c.title.startsWith('Mov') ? 'cut' : 'copy'} size={14} /></span>
          <span class="title" title={c.title}>{c.title}</span>
          <span class="qtag">Queued</span>
          <button class="ib" title="Remove from the queue" onclick={() => onaction(c.id, 'cancel')}><Icon name="x" size={14} /></button>
        </div>
      {:else}
      <div class="card" class:bad={c.state === 'failed'}>
        <div class="top">
          <span class="ico"><Icon name={c.kind === 'upload' ? 'upload' : c.title.startsWith('Mov') ? 'cut' : 'copy'} size={16} /></span>
          <span class="title" title={c.title}>{c.title}</span>
          {#if c.state === 'running' || c.state === 'planning'}
            <button class="ib" title="Pause" onclick={() => (c.kind === 'job' ? onaction(c.id, 'pause') : upPause(c.id))}><Icon name="pause" size={15} /></button>
          {:else if c.state === 'paused' || c.state === 'interrupted' || (c.state === 'failed' && c.kind === 'upload')}
            <button class="ib" title="Resume" onclick={() => (c.kind === 'job' ? onaction(c.id, 'resume') : upResume(c.id))}><Icon name="play" size={15} /></button>
          {/if}
          {#if ['done', 'stopped', 'failed'].includes(c.state)}
            <button class="ib" title="Close" onclick={() => close(c)}><Icon name="x" size={15} /></button>
          {:else}
            <button class="ib" title="Stop" onclick={() => (c.kind === 'job' ? onaction(c.id, 'cancel') : upStop(c.id))}><Icon name="x" size={15} /></button>
          {/if}
        </div>
        <div class="bar"><i style:width="{p}%"></i></div>
        <div class="nums">
          <span class="pct">{p.toFixed(0)}<small>%</small></span>
          <span class="slot w"><b>{d.v}</b><small>{d.u}</small> of <b>{t.v}</b><small>{t.u}</small></span>
          {#if c.state === 'running' && st?.speed}
            {@const sp = splitBytes(st.speed)}
            <span class="slot s"><b>{sp.v}</b><small>{sp.u}/s</small></span>
            <span class="slot e">{eta(st.eta)}</span>
          {:else}
            <span class="state">{STATE[c.state] ?? (c.state === 'done' ? 'Finished' : '')}</span>
          {/if}
        </div>
        <div class="sub">
          <span class="files">{c.files}</span>
          {#if c.current && c.state !== 'done'}<span class="cur" title={c.current}>{c.current}</span>{/if}
        </div>
        {#if c.errors.length}
          <button class="errs" onclick={() => (expanded = expanded === c.key ? null : c.key)}>{c.errors.length} problem{c.errors.length === 1 ? '' : 's'} {expanded === c.key ? '▾' : '▸'}</button>
          {#if expanded === c.key}<ul class="errlist">{#each c.errors as e}<li>{e}</li>{/each}</ul>{/if}
        {/if}
      </div>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .stack { flex: none; display: flex; flex-direction: column; gap: 8px; padding: 8px; max-height: 45%; overflow: auto; border-top: 1px solid var(--border); background: var(--bg-2); }
  .card { background: var(--surface-2); border: 1px solid var(--border-strong); border-radius: 10px; padding: 13px 15px; animation: pop 0.2s ease; }
  .qline { display: flex; align-items: center; gap: 8px; padding: 4px 8px 4px 15px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); font-size: 13px; color: var(--muted); animation: pop 0.2s ease; }
  .qline .title { font-size: 13px; }
  .qtag { font-size: 11.5px; color: var(--faint); flex: none; }
  .card.bad { border-color: color-mix(in srgb, var(--bad) 50%, transparent); }
  .top { display: flex; align-items: center; gap: 8px; }
  .ico { color: var(--accent); display: grid; place-items: center; }
  .title { flex: 1; font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ib { all: unset; cursor: pointer; width: 26px; height: 26px; display: grid; place-items: center; border-radius: 5px; color: var(--muted); }
  .ib:hover { background: var(--surface); color: var(--text); }
  .bar { height: 7px; background: var(--bg); border-radius: 4px; overflow: hidden; margin: 10px 0 8px; }
  .bar i { display: block; height: 100%; border-radius: 4px; background: var(--ok); transition: width 0.9s linear; }
  .nums { display: flex; align-items: baseline; gap: 12px; font-size: 13px; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; overflow: hidden; }
  .pct { color: var(--accent); font-size: 16px; font-weight: 600; min-width: 48px; }
  .pct small { font-size: 12px; font-weight: 500; }
  .slot b { color: var(--text); font-weight: 500; display: inline-block; text-align: right; }
  .slot small { margin-left: 2px; margin-right: 2px; }
  .w b { min-width: 38px; }
  .s { min-width: 88px; }
  .s b { min-width: 38px; }
  .e { margin-left: auto; }
  .state { margin-left: auto; color: var(--muted); }
  .sub { display: flex; gap: 10px; font-size: 12.5px; color: var(--faint); margin-top: 4px; }
  .files { white-space: nowrap; }
  .cur { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .errs { all: unset; cursor: pointer; margin-top: 7px; font-size: 13px; color: var(--bad); }
  .errlist { margin: 4px 0 0; padding-left: 16px; font-size: 12.5px; color: var(--muted); max-height: 140px; overflow: auto; overflow-wrap: anywhere; }
  @keyframes pop { from { transform: translateY(8px); opacity: 0; } }
</style>
