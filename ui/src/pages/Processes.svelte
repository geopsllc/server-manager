<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Icon from '../lib/Icon.svelte';
  import ProcDrawer from '../lib/ProcDrawer.svelte';
  import { bytes, heatColor, rate } from '../lib/format';
  import { ICON, KIND, KINDS, kindOf, programs, used } from '../lib/programs';
  import type { Me, Proc, ProcGroup as Group, ProcOverview } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<ProcOverview | null>(null);
  let loadErr = $state('');
  let query = $state('');
  let kindFilter = $state<string | null>(null);
  let paused = $state(false);
  let open = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);

  type Key = 'pid' | 'title' | 'user' | 'count' | 'cpu' | 'mem' | 'io' | 'start_time' | 'group';
  let sortKey = $state<Key>('cpu');
  let desc = $state(true);

  const load = () =>
    api<ProcOverview>('/processes')
      .then((o) => {
        ov = o;
        loadErr = '';
      })
      .catch((e) => (loadErr = e.message));

  onMount(() => {
    if (!admin) return;
    load();
    const t = setInterval(() => !paused && !document.hidden && load(), 2000);
    return () => clearInterval(t);
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 8000 : 4000);
  }

  async function run(key: string, path: string, body?: unknown, sure?: string) {
    if (sure && !confirm(sure)) return;
    busy = key;
    try {
      const r = await post<{ message?: string }>(path, body);
      if (r?.message) flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  let groups = $derived(programs(ov?.procs ?? []));

  function sortBy(k: Key) {
    if (sortKey === k) desc = !desc;
    else {
      sortKey = k;
      // Numbers that matter most when big start high; names start at A.
      desc = ['cpu', 'mem', 'io', 'count', 'start_time'].includes(k);
    }
  }

  const val = (g: Group, k: Key): string | number => (k === 'pid' ? g.p.pid : k === 'user' ? g.p.user : k === 'start_time' ? g.p.start_time : k === 'group' ? g.group_kind : g[k]);
  const cmp = (a: Group, b: Group) => {
    if (a.kernel !== b.kernel) return a.kernel ? 1 : -1;
    const x = val(a, sortKey);
    const y = val(b, sortKey);
    const r = typeof x === 'string' ? x.localeCompare(y as string, undefined, { numeric: true }) : (x as number) - (y as number);
    return (desc ? -r : r) || a.p.pid - b.p.pid;
  };

  const matches = (p: Proc, q: string) => String(p.pid) === q || p.name.toLowerCase().includes(q) || p.cmd.toLowerCase().includes(q) || p.user.toLowerCase().includes(q) || p.group.toLowerCase().includes(q);
  let visible = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return groups.filter((g) => (!kindFilter || kindOf(g) === kindFilter) && (!q || g.title.toLowerCase().includes(q) || matches(g.p, q) || g.members.some((m) => matches(m, q))));
  });

  // Numbers refresh every 2 s, but rows only change places every 10 s (or at once
  // when you change the sort or filter), so a line stays put long enough to read.
  // While the pointer is over the rows they don't move at all.
  const RESORT_MS = 10_000;
  let hold = $state(false);
  let lastOrder = new Map<string, number>();
  let lastSort = { at: 0, sig: '' };
  let rows = $derived.by(() => {
    const fresh = [...visible].sort(cmp);
    const sig = `${sortKey}:${desc}:${query}:${kindFilter}`;
    const now = Date.now();
    const keep = lastOrder.size && (hold || (sig === lastSort.sig && now - lastSort.at < RESORT_MS));
    if (keep) {
      const at = (k: string) => (k === 'kernel' ? 2e9 : (lastOrder.get(k) ?? 1e9));
      return fresh.sort((a, b) => at(a.key) - at(b.key));
    }
    lastOrder = new Map(fresh.map((g, i) => [g.key, i]));
    lastSort = { at: now, sig };
    return fresh;
  });

  let procCount = $derived((ov?.procs ?? []).filter((p) => !p.kernel).length);
  let cpuTotal = $derived((ov?.procs ?? []).reduce((s, p) => s + p.cpu, 0));
  let memTotal = $derived((ov?.procs ?? []).reduce((s, p) => s + used(p), 0));
  let openGroup = $derived(groups.find((g) => g.key === open) ?? null);

  let kindCounts = $derived(groups.reduce((m, g) => m.set(kindOf(g), (m.get(kindOf(g)) ?? 0) + 1), new Map<string, number>()));

  /** CPU as a share of one core: a program keeping a core busy is "hot". */
  const cpuHeat = (v: number) => (ov ? Math.min(100, v * ov.cpus) : 0);
  const cpuColor = (v: number) => (v < 0.05 ? 'var(--faint)' : cpuHeat(v) >= 60 ? heatColor(cpuHeat(v)) : undefined);
  const memPct = (v: number) => (ov?.mem_total ? (v / ov.mem_total) * 100 : 0);
  /** 1/4 of the memory in one program is a lot; scale so that reads hot. */
  const memColor = (v: number) => (!v ? 'var(--faint)' : memPct(v) * 3 >= 60 ? heatColor(memPct(v) * 3) : undefined);
  /** Short form of the main command: drop the path of the program. */
  const shortCmd = (g: Group) => {
    const c = g.p.cmd || '';
    const [exe, ...rest] = c.split(' ');
    const base = exe.split('/').pop() ?? exe;
    const s = [base, ...rest].join(' ');
    return s === g.title ? '' : s;
  };
  let loadPct = $derived(ov ? Math.min(100, (ov.load[0] / ov.cpus) * 100) : 0);

  function started(t: number) {
    const d = new Date(t * 1000);
    const today = new Date();
    return d.toDateString() === today.toDateString()
      ? d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
      : d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  }
  const w = (pct: number) => (pct > 0 ? Math.min(100, Math.max(2, pct)) : 0);
  const cpuText = (v: number) => (v >= 10 ? v.toFixed(0) : v.toFixed(1));
  // Fixed widths (px; 0 = the rest) so columns don't shift as numbers change.
  const cols: [Key, string, string, number][] = [
    ['pid', 'PID', 'num', 72],
    ['title', 'Process', '', 0],
    ['user', 'User', '', 130],
    ['count', 'Procs', 'num', 64],
    ['cpu', 'CPU', 'num', 92],
    ['mem', 'Memory', 'num', 100],
    ['io', 'Disk I/O', 'num', 112],
    ['start_time', 'Started', 'num', 80],
    ['group', 'Kind', '', 124],
  ];
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Processes</h1>
      <p>Everything running on the server, one line per program.</p>
    </div>
  </div>

  {#if !admin}
    <p class="muted">Only administrators can see the process list.</p>
  {:else if ov === null}
    <p class={loadErr ? 'bad-text' : 'muted'}>{loadErr || 'Loading…'}</p>
  {:else}
    <div class="tiles">
      <div class="tile">
        <div class="t-head"><Icon name="cpu" size={14} /> CPU</div>
        <div class="t-val" style:color={heatColor(cpuTotal)}>{cpuText(cpuTotal)}<small>%</small></div>
        <div class="t-bar"><span class="heat-x" style:width="{w(cpuTotal)}%" style:--p={Math.max(cpuTotal, 1)}></span></div>
        <div class="t-sub">{ov.cpus} cores · {ov.threads} threads</div>
      </div>
      <div class="tile">
        <div class="t-head"><Icon name="memory" size={14} /> Memory</div>
        <div class="t-val" style:color={heatColor(memPct(memTotal))}>{bytes(memTotal)}</div>
        <div class="t-bar"><span class="heat-x" style:width="{w(memPct(memTotal))}%" style:--p={Math.max(memPct(memTotal), 1)}></span></div>
        <div class="t-sub">of {bytes(ov.mem_total)} · {memPct(memTotal).toFixed(0)}%</div>
      </div>
      <div class="tile">
        <div class="t-head"><Icon name="activity" size={14} /> Load</div>
        <div class="t-val" style:color={heatColor(loadPct)}>{ov.load[0].toFixed(2)}</div>
        <div class="t-bar"><span class="heat-x" style:width="{w(loadPct)}%" style:--p={Math.max(loadPct, 1)}></span></div>
        <div class="t-sub">5 min {ov.load[1].toFixed(2)} · 15 min {ov.load[2].toFixed(2)}</div>
      </div>
      <div class="tile kinds">
        <div class="t-head"><Icon name="dashboard" size={14} /> {groups.length - (kindCounts.get('kernel') ? 1 : 0)} programs <span class="faint">· {procCount} processes</span></div>
        <div class="chips">
          {#each KINDS as [k, icon, label]}
            {#if kindCounts.get(k)}
              <button class="chip k-{k}" class:on={kindFilter === k} title={kindFilter === k ? 'Show everything' : `Show only ${label.toLowerCase()}`} onclick={() => (kindFilter = kindFilter === k ? null : k)}>
                <Icon name={icon} size={12} /> {label} <b>{kindCounts.get(k)}</b>
              </button>
            {/if}
          {/each}
        </div>
      </div>
    </div>

    <div class="toolbar">
      <div class="search">
        <Icon name="search" size={15} />
        <input placeholder="Filter by name, command, user, PID or service…" bind:value={query} spellcheck="false" />
      </div>
      {#if kindFilter}<button class="sm" onclick={() => (kindFilter = null)}>Show all kinds</button>{/if}
      <span class="grow"></span>
      <button class="sm" class:on={paused} onclick={() => (paused = !paused)} title="Stop refreshing so rows hold still">{paused ? 'Resume' : 'Pause'}</button>
    </div>
    {#if loadErr}<p class="bad-text">{loadErr}</p>{/if}

    <div class="panel">
      <table>
        <colgroup>{#each cols as c}<col style:width={c[3] ? `${c[3]}px` : undefined} />{/each}</colgroup>
        <thead>
          <tr>
            {#each cols as [k, label, cls]}
              <th class={cls} class:sorted={sortKey === k}>
                <button class="th" onclick={() => sortBy(k)}>{label}{#if sortKey === k}<span class="arrow">{desc ? '▼' : '▲'}</span>{/if}</button>
              </th>
            {/each}
          </tr>
        </thead>
        <tbody onmouseenter={() => (hold = true)} onmouseleave={() => (hold = false)}>
          {#each rows as g (g.key)}
            <tr class:sel={open === g.key} class:kern={g.kernel} class:stopped={g.p.state === 'T'} onclick={() => (open = g.key)}>
              <td class="num mono small pid">{g.kernel ? '' : g.p.pid}</td>
              <td class="cmd" title={g.kernel ? 'Threads the kernel runs for itself (disk, memory, network work)' : `${g.p.name}: ${g.p.cmd || g.p.name}`}>
                <div class="name">
                  <span class="ico k-{kindOf(g)}"><Icon name={ICON[kindOf(g)]} size={14} /></span>
                  <strong>{g.title}</strong>{#if g.p.state === 'T'}<span class="paused">paused</span>{/if}
                  {#if !g.kernel && shortCmd(g)}<span class="sub">{shortCmd(g)}</span>{/if}
                </div>
              </td>
              <td class="small nowrap user" class:root={g.p.user === 'root'}>{g.kernel ? '' : g.p.user}</td>
              <td class="num small">{#if g.count > 1}<span class="count">{g.count}</span>{:else}<span class="faint">1</span>{/if}</td>
              <td class="num">
                <div class="meter"><span style:color={cpuColor(g.cpu)}>{cpuText(g.cpu)}%</span><i class="bar"><b style:width="{w(g.cpu)}%" style:background={cpuHeat(g.cpu) >= 60 ? heatColor(cpuHeat(g.cpu)) : undefined}></b></i></div>
              </td>
              <td class="num">
                <div class="meter"><span style:color={memColor(g.mem)}>{g.mem ? bytes(g.mem) : '—'}</span><i class="bar mem"><b style:width="{w(memPct(g.mem))}%"></b></i></div>
              </td>
              <td class="num small io" title={g.io ? `read ${rate(g.read_bps)} · write ${rate(g.write_bps)}` : ''}>
                {#if !g.io}<span class="faint">—</span>{:else}
                  {#if g.read_bps}<span class="rd">↓ {rate(g.read_bps)}</span>{/if}
                  {#if g.write_bps}<span class="wr">↑ {rate(g.write_bps)}</span>{/if}
                {/if}
              </td>
              <td class="num small faint">{g.kernel ? '' : started(g.p.start_time)}</td>
              <td class="small nowrap">{#if g.group_kind}<span class="grp k-{g.group_kind}">{KIND[g.group_kind]}</span>{/if}</td>
            </tr>
          {:else}
            <tr><td colspan={cols.length} class="muted">No processes match.</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="foot faint">One line per program: everything in a service, container, VM or login, added up. Memory is what the program really uses: pages its processes share with each other or with other programs are counted once. CPU and memory bars are shares of the whole server ({ov.cpus} cores, {bytes(ov.mem_total)}); numbers turn yellow to red as a program keeps a core busy or holds a large share of memory. ↓ read, ↑ write. Refreshed every 2 seconds.</p>
  {/if}
</div>

{#if openGroup && ov}
  <ProcDrawer g={openGroup} {busy} memTotal={ov.mem_total} onclose={() => (open = null)} {run} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; margin-bottom: 14px; }
  .toolbar { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; flex-wrap: wrap; }
  .search { display: flex; align-items: center; gap: 8px; background: var(--bg-2); border: 1px solid var(--border-strong); border-radius: var(--radius-sm); padding: 0 10px; color: var(--faint); flex: 1; min-width: 240px; max-width: 420px; }
  .search input { border: none; background: transparent; padding: 7px 0; flex: 1; box-shadow: none; }
  .grow { flex: 1; }
  button.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: auto; }
  table { table-layout: fixed; min-width: 1000px; }
  tbody tr { height: 37px; }
  .panel td { padding: 5px 10px; }
  .panel th { padding: 0 10px; white-space: nowrap; }
  .th { all: unset; cursor: pointer; padding: 7px 0; display: inline-flex; gap: 4px; align-items: center; }
  th.sorted .th { color: var(--text); }
  .arrow { font-size: 8px; color: var(--accent); }
  tbody tr { cursor: pointer; }
  tr.sel td { background: var(--accent-dim) !important; }
  tr.stopped strong { color: var(--warn); }
  .paused { margin-left: 6px; font-size: 11px; color: var(--warn); border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent); border-radius: 4px; padding: 0 5px; }
  tr.kern strong { color: var(--muted); font-weight: 500; }
  .cmd { overflow: hidden; white-space: nowrap; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .meter { display: inline-flex; flex-direction: column; align-items: flex-end; gap: 3px; min-width: 64px; }
  .bar { display: block; width: 64px; height: 3px; border-radius: 2px; background: var(--surface-2); overflow: hidden; }
  .bar b { display: block; height: 100%; background: var(--accent); }
  .bar.mem b { background: var(--accent-2); }
  /* One color per kind, used by the row icon, the Kind pill and the filter chip. */
  .k-service { --k: var(--accent); }
  .k-container { --k: var(--accent-2); }
  .k-vm { --k: var(--ok); }
  .k-session { --k: var(--warn); }
  .k-user { --k: var(--orange); }
  .k-other { --k: var(--muted); }
  .k-kernel { --k: var(--faint); }
  .grp { font-size: 12px; padding: 1px 8px; border-radius: 99px; color: var(--k); background: color-mix(in srgb, var(--k) 13%, transparent); }

  .tiles { display: grid; grid-template-columns: repeat(3, minmax(150px, 1fr)) minmax(300px, 2.2fr); gap: 10px; margin-bottom: 14px; }
  .tile { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 11px 14px 12px; display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  .t-head { display: flex; align-items: center; gap: 6px; font-size: 12px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.04em; font-weight: 600; }
  .t-head .faint { text-transform: none; letter-spacing: 0; font-weight: 400; }
  .t-val { font-size: 22px; font-weight: 600; font-variant-numeric: tabular-nums; line-height: 1.1; }
  .t-val small { font-size: 13px; margin-left: 1px; opacity: 0.8; }
  .t-bar { height: 4px; border-radius: 2px; background: var(--surface-2); overflow: hidden; }
  .t-bar span { display: block; height: 100%; border-radius: 2px; }
  .t-sub { font-size: 11.5px; color: var(--faint); }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 2px; }
  .chip { all: unset; cursor: pointer; display: inline-flex; align-items: center; gap: 5px; font-size: 12px; padding: 3px 9px; border-radius: 99px; color: var(--k); background: color-mix(in srgb, var(--k) 11%, transparent); border: 1px solid transparent; }
  .chip b { color: var(--text); font-weight: 600; font-variant-numeric: tabular-nums; }
  .chip:hover { background: color-mix(in srgb, var(--k) 20%, transparent); }
  .chip.on { border-color: var(--k); background: color-mix(in srgb, var(--k) 22%, transparent); }
  @media (max-width: 1100px) { .tiles { grid-template-columns: repeat(3, 1fr); } .tile.kinds { grid-column: 1 / -1; } }

  .name { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .name strong { flex: none; max-width: 80%; overflow: hidden; text-overflow: ellipsis; }
  .name .paused { flex: none; }
  .user { overflow: hidden; text-overflow: ellipsis; }
  .ico { flex: none; width: 24px; height: 24px; border-radius: 7px; display: grid; place-items: center; color: var(--k); background: color-mix(in srgb, var(--k) 14%, transparent); }
  .sub { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--mono); font-size: 11.5px; color: var(--faint); }
  .pid { color: var(--faint); }
  .user { color: var(--accent); }
  .user.root { color: var(--muted); }
  .count { display: inline-block; min-width: 18px; padding: 0 6px; border-radius: 99px; background: var(--surface-2); color: var(--text); text-align: center; font-size: 11.5px; }
  .io { line-height: 1.1; font-size: 11.5px; }
  .io span { display: block; }
  .rd { color: var(--rx); }
  .wr { color: var(--tx); }
  tbody tr:hover td { background: color-mix(in srgb, var(--surface-2) 55%, transparent); }
  .foot { font-size: 12px; margin: 10px 2px 0; }
  .bad-text { color: var(--bad); }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
