<script lang="ts">
  /** A node's logs, live, with a source filter: Heartwood's units by default, or any
   * endpoint that answers { lines, cursor } the same way. */
  import { onMount, untrack } from 'svelte';
  import { api, ApiError } from './api';
  import Icon from './Icon.svelte';
  import type { IceLogLine } from './types';

  let {
    user,
    network,
    onclose,
    url = '/iceroot/logs',
    sources = [
      { id: 'relay', label: 'relay' },
      { id: 'forger', label: 'forger' },
      { id: 'forger-first', label: 'first start' },
    ],
    selected,
    from = 'from the systemd journal',
  }: {
    user: string;
    network: string;
    onclose: () => void;
    url?: string;
    sources?: { id: string; label: string }[];
    /** The sources shown at first (default: all). */
    selected?: string[];
    /** What the footer says the lines come from. */
    from?: string;
  } = $props();

  const ROLES = untrack(() => sources);
  const MAX = 3000;

  let roles = $state<string[]>(untrack(() => selected ?? ROLES.map((r) => r.id)));
  let lines = $state<IceLogLine[]>([]);
  let cursor = '';
  let err = $state('');
  let paused = $state(false);
  let filter = $state('');
  let follow = $state(true);
  let box = $state<HTMLElement>();
  let gen = 0;

  async function fetchMore(g: number) {
    try {
      const q = new URLSearchParams({ user, network, roles: roles.join(','), sources: roles.join(','), cursor, lines: cursor ? '1000' : '400' });
      const r = await api<{ lines: IceLogLine[]; cursor: string }>(`${url}?${q}`);
      if (g !== gen) return;
      err = '';
      cursor = r.cursor;
      if (r.lines.length) {
        lines = [...lines, ...r.lines].slice(-MAX);
        if (follow) requestAnimationFrame(() => box && (box.scrollTop = box.scrollHeight));
      }
    } catch (e) {
      if (g === gen) err = e instanceof ApiError ? e.message : String(e);
    }
  }

  function restart() {
    gen++;
    cursor = '';
    lines = [];
    fetchMore(gen);
  }

  onMount(() => {
    restart();
    let t: ReturnType<typeof setTimeout>;
    const tick = () => {
      t = setTimeout(async () => {
        if (!paused && document.visibilityState === 'visible') await fetchMore(gen);
        tick();
      }, 2000);
    };
    tick();
    return () => clearTimeout(t);
  });

  function toggle(id: string) {
    roles = roles.includes(id) ? roles.filter((r) => r !== id) : [...roles, id];
    if (roles.length) restart();
    else lines = [];
  }

  function onScroll() {
    if (!box) return;
    follow = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  }

  const shown = $derived(filter ? lines.filter((l) => l.msg.toLowerCase().includes(filter.toLowerCase())) : lines);
  const time = (t: number) => (t ? new Date(t).toLocaleTimeString([], { hour12: false }) : '');
  const cls = (m: string) => (/\b(ERROR|CRITICAL|ALERT|EMERGENCY|error|panic)\b/.test(m) ? 'bad' : /\b(WARN|WARNING|warning)\b/.test(m) ? 'warn' : /\bDEBUG\b/.test(m) ? 'dim' : '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="panel">
    <div class="head">
      <span class="title"><Icon name="activity" size={16} /> Logs <span class="faint">· {user} · {network}</span></span>
      <div class="chips">
        {#each ROLES as r}
          <button class="chip {r.id}" class:on={roles.includes(r.id)} onclick={() => toggle(r.id)}>{r.label}</button>
        {/each}
      </div>
      <input class="search" placeholder="Filter" bind:value={filter} spellcheck="false" />
      <button class="ghost sm" onclick={() => (paused = !paused)}><Icon name={paused ? 'play' : 'pause'} size={14} /> {paused ? 'Resume' : 'Pause'}</button>
      <button class="ghost sm" onclick={onclose}><Icon name="x" size={15} /> Close</button>
    </div>
    <div class="body" bind:this={box} onscroll={onScroll}>
      {#if err}<div class="bad">{err}</div>{/if}
      {#if !roles.length}
        <div class="faint">Pick a service above.</div>
      {:else if !shown.length && !err}
        <div class="faint">{filter ? 'No line matches the filter.' : 'No log lines yet.'}</div>
      {/if}
      {#each shown as l}
        <div class="line {cls(l.msg)}"><span class="t">{time(l.t)}</span><span class="role {l.role}">{l.role === 'forger-first' ? 'first' : l.role}</span><span class="msg">{l.msg}</span></div>
      {/each}
    </div>
    <div class="foot faint">
      {shown.length} line{shown.length === 1 ? '' : 's'}{paused ? ' · paused' : follow ? ' · following' : ' · scroll to the bottom to follow'} · {from}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .panel { width: min(1200px, calc(100vw - 40px)); height: min(760px, calc(100vh - 60px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; display: flex; flex-direction: column; overflow: hidden; }
  .head { display: flex; align-items: center; gap: 10px; padding: 10px 14px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .title { display: flex; align-items: center; gap: 7px; font-weight: 600; font-size: 14px; margin-right: auto; }
  .title :global(svg) { color: var(--accent); }
  .faint { color: var(--faint); font-weight: 400; }
  .chips { display: flex; gap: 6px; }
  .chip { font-size: 12px; padding: 3px 10px; border-radius: 99px; background: transparent; border: 1px solid var(--border-strong); color: var(--faint); }
  .chip.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); background: var(--accent-dim); }
  .chip.forger.on { color: var(--ok); border-color: color-mix(in srgb, var(--ok) 50%, transparent); background: color-mix(in srgb, var(--ok) 12%, transparent); }
  .chip.errors.on, .role.errors { color: var(--bad); }
  .chip.errors.on { border-color: color-mix(in srgb, var(--bad) 50%, transparent); background: color-mix(in srgb, var(--bad) 12%, transparent); }
  .chip.ark-tbw.on { color: var(--ok); border-color: color-mix(in srgb, var(--ok) 50%, transparent); background: color-mix(in srgb, var(--ok) 12%, transparent); }
  .role.ark-tbw { color: var(--ok); }
  .chip.forger-first.on { color: var(--warn); border-color: color-mix(in srgb, var(--warn) 50%, transparent); background: color-mix(in srgb, var(--warn) 12%, transparent); }
  .search { width: 180px; font-size: 12.5px; }
  .body { flex: 1; min-height: 0; overflow: auto; padding: 8px 14px; font-family: var(--mono); font-size: 12px; line-height: 1.55; background: var(--bg-2); }
  .line { display: grid; grid-template-columns: auto 52px 1fr; gap: 10px; color: var(--muted); }
  .t { color: var(--faint); }
  .role { color: var(--accent); text-align: right; }
  .role.forger { color: var(--ok); }
  .role.forger-first { color: var(--warn); }
  .msg { white-space: pre-wrap; overflow-wrap: anywhere; }
  .line.bad .msg, .bad { color: var(--bad); }
  .line.warn .msg { color: var(--warn); }
  .line.dim .msg { color: var(--faint); }
  .foot { padding: 6px 14px; font-size: 11.5px; border-top: 1px solid var(--border); }
</style>
