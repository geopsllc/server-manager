<script lang="ts">
  /** Side drawer for one program: its main process and everything under it, with
   * controls that act on the whole group. */
  import { untrack } from 'svelte';
  import { api } from './api';
  import { bytes, rate } from './format';
  import type { ProcDetail, ProcGroup } from './types';

  let {
    g,
    busy,
    memTotal,
    onclose,
    run,
  }: {
    g: ProcGroup;
    busy: string | null;
    memTotal: number;
    onclose: () => void;
    run: (key: string, path: string, body?: unknown, sure?: string) => Promise<void>;
  } = $props();

  let p = $derived(g.p);
  let d = $state<ProcDetail | null>(null);
  let err = $state('');
  let nice = $state(0);
  let tab = $state<'files' | 'sockets'>('sockets');

  // Reload the details for a different process, and every few seconds while open.
  let pid = $derived(p.pid);
  $effect(() => {
    const id = pid;
    d = null;
    err = '';
    tab = 'sockets';
    untrack(() => (nice = p.nice));
    const get = () =>
      // The rest of the program too: a container's listener is often a child of its init.
      api<ProcDetail>(`/processes/${id}${untrack(() => (g.members.length && !g.kernel ? `?with=${g.members.slice(0, 1000).map((m) => m.pid).join(',')}` : ''))}`)
        .then((x) => {
          if (id !== pid) return;
          d = x;
        })
        .catch((e) => (err = e.message));
    get();
    const t = setInterval(get, 5000);
    return () => clearInterval(t);
  });

  const KIND: Record<string, string> = { service: 'systemd service', container: 'container', vm: 'Incus VM', session: 'login session', user: 'user manager of' };
  const STATES: Record<string, string> = { R: 'Running', S: 'Sleeping', D: 'Waiting on I/O (uninterruptible)', Z: 'Zombie: exited, parent hasn’t collected it', T: 'Stopped (paused)', t: 'Stopped by a debugger', I: 'Idle kernel thread', X: 'Dead' };
  let stopped = $derived(p.state === 'T');
  let protectedProc = $derived(g.kernel || p.kernel || p.pid <= 2);
  /** `tree`: the master and every process under it. */
  // A group with a unit is signalled through its cgroup (everything in the service /
  // container / session); one without, by process tree.
  const sig = (signal: string, tree: boolean, sure?: string) =>
    tree && g.units.length
      ? run(`${p.pid}:${signal}`, '/processes/unit/signal', { units: g.units, signal }, sure)
      : run(`${p.pid}:${signal}`, `/processes/${p.pid}/signal`, { signal, started: p.started, tree }, sure);
  let kids = $derived(g.members.length);
  let label = $derived(`${g.title} (PID ${p.pid}${kids ? ` and ${kids} child process${kids === 1 ? '' : 'es'}` : ''})`);
  let showAll = $state(false);
  let showAllSocks = $state(false);
  /** Rows shown before "Show all". */
  const FEW = 5;

  // Busiest first, but rows only change places every 10 s (never while the
  // pointer is over them), so a line stays put long enough to read.
  let hold = $state(false);
  let order = new Map<number, number>();
  let orderFor = '';
  let orderAt = 0;
  let rows = $derived.by(() => {
    const list = [p, ...g.members];
    const now = Date.now();
    if (orderFor === g.key && order.size && (hold || now - orderAt < 10_000)) {
      const at = (pid: number) => order.get(pid) ?? 1e9;
      return list.sort((a, b) => at(a.pid) - at(b.pid) || a.pid - b.pid);
    }
    // The main process first, then by CPU.
    const fresh = [p, ...[...g.members].sort((a, b) => b.cpu - a.cpu || a.pid - b.pid)];
    order = new Map(fresh.map((m, i) => [m.pid, i]));
    orderFor = g.key;
    orderAt = now;
    return fresh;
  });
  const when = (t: number) => new Date(t * 1000).toLocaleString();
  const NICE = Array.from({ length: 40 }, (_, i) => i - 20);
  const niceHint = (n: number) => (n < 0 ? 'higher priority' : n > 0 ? 'lower priority' : 'normal');

  /** tcp → "TCP v4", tcp6 → "TCP v6", tcp46 (dual-stack) → "TCP v4+v6". */
  function protoLabel(p: string) {
    const m = /^(tcp|udp)(46|6)?$/.exec(p);
    if (!m) return p;
    return `${m[1].toUpperCase()} ${m[2] === '46' ? 'v4+v6' : m[2] === '6' ? 'v6' : 'v4'}`;
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="drawer">
  <header>
    <div class="title">
      <h2>{g.title} <span class="faint pid">{g.kernel ? `${g.count} threads` : `PID ${p.pid}${kids ? ` · ${g.count} processes` : ''}`}</span></h2>
      <p class="muted">{p.user}{#if p.group}{' · '}{p.group_kind === 'service' && p.unit.startsWith('/user.slice/') ? 'user service' : (KIND[p.group_kind] ?? '')} <strong>{p.group}</strong>{/if}{' · '}started {when(p.start_time)}</p>
    </div>
    <button class="ghost sm" onclick={onclose} title="Close">✕</button>
  </header>

  <div class="details">
    <section class="stats">
      <div><span class="k">CPU</span><span class="v">{g.cpu.toFixed(1)}%</span><span class="faint small">{kids ? 'all together' : 'of the server'}</span></div>
      <div><span class="k">Memory</span><span class="v">{bytes(g.mem)}</span><span class="faint small">{memTotal ? ((g.mem / memTotal) * 100).toFixed(1) : 0}% of the server</span></div>
      <div><span class="k">Disk read</span><span class="v">{rate(g.read_bps)}</span></div>
      <div><span class="k">Disk write</span><span class="v">{rate(g.write_bps)}</span></div>
    </section>

    {#if kids}
      <section>
        <h3>Processes in this group</h3>
        <table class="kids">
          <colgroup><col style="width: 64px" /><col /><col style="width: 104px" /><col style="width: 64px" /><col style="width: 84px" /></colgroup>
          <thead><tr><th class="num">PID</th><th>Process</th><th>User</th><th class="num">CPU</th><th class="num">Memory</th></tr></thead>
          <tbody onmouseenter={() => (hold = true)} onmouseleave={() => (hold = false)}>
            {#each rows.slice(0, showAll ? undefined : FEW) as m (m.pid)}
              <tr class:master={m.pid === p.pid}>
                <td class="num mono small">{m.pid}</td>
                <td class="small cmdcell" title={m.cmd || m.name}><strong>{m.name}</strong>{#if m.pid === p.pid}<span class="tag">main</span>{/if}{#if m.cmd}<span class="faint mono argl">{m.cmd}</span>{/if}</td>
                <td class="small ell">{m.user}</td>
                <td class="num small">{m.cpu.toFixed(1)}%</td>
                <td class="num small">{m.pss || m.mem ? bytes(m.pss || m.mem) : '—'}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if g.count > FEW}<button class="link small" onclick={() => (showAll = !showAll)}>{showAll ? 'Show fewer' : `Show all ${g.count}`}</button>{/if}
      </section>
    {/if}

    <section>
      <h3>{kids ? 'Main process' : 'Details'}</h3>
      <dl>
        <dt>State</dt><dd>{STATES[p.state] ?? p.state}{#if p.nice}{' · '}nice {p.nice}{/if}</dd>
        <dt>Parent</dt><dd>PID {p.ppid}{#if d}{' · '}{d.children} child process{d.children === 1 ? '' : 'es'}{/if}{' · '}{p.threads} thread{p.threads === 1 ? '' : 's'}</dd>
        {#if d}
          <dt>Command</dt><dd class="mono">{d.cmdline.length ? d.cmdline.join(' ') : `[${p.name}]`}</dd>
          {#if d.exe}<dt>Program</dt><dd class="mono">{d.exe}</dd>{/if}
          {#if d.cwd}<dt>Working dir</dt><dd class="mono">{d.cwd}</dd>{/if}
          <dt>Virtual memory</dt><dd>{bytes(d.virt)}{#if d.swap}{' · '}{bytes(d.swap)} swapped out{/if}</dd>
          {#if d.cgroup}<dt>cgroup</dt><dd class="mono small">{d.cgroup}</dd>{/if}
        {:else if err}
          <dt>Details</dt><dd class="bad-text">{err}</dd>
        {/if}
      </dl>
    </section>

    {#if d && (d.sockets.length || d.files.length)}
      <section>
        <div class="tabs">
          <div class="seg">
            <button class:on={tab === 'sockets'} onclick={() => (tab = 'sockets')}>Network ({d.sockets.length})</button>
            <button class:on={tab === 'files'} onclick={() => (tab = 'files')}>Open files ({d.files.length})</button>
          </div>
          <span class="faint small">{d.fd_count} descriptors{#if d.other_fds}{' · '}{d.other_fds} pipes, devices and others{/if}</span>
        </div>
        {#if tab === 'sockets'}
          {#if d.sockets.length}
            <table class="socks">
              <thead><tr><th>Proto</th><th>Local</th><th>Remote</th><th>State</th>{#if kids}<th>Process</th>{/if}</tr></thead>
              <tbody>
                {#each d.sockets.slice(0, showAllSocks ? undefined : 50) as s}
                  <tr>
                    <td class="small" title={s.proto.endsWith('46') ? 'One IPv6 socket that also accepts IPv4' : ''}>{protoLabel(s.proto)}</td>
                    <td class="mono small">{s.local}</td>
                    <td class="mono small faint">{s.state === 'LISTEN' || s.state === 'OPEN' ? '—' : s.remote}</td>
                    <td class="small" class:listen={s.state === 'LISTEN'}>{s.state === 'LISTEN' ? 'Listening' : s.state === 'ESTABLISHED' ? 'Connected' : s.state.toLowerCase().replace('_', ' ')}</td>
                    {#if kids}<td class="small faint nowrap" title="PID {s.pid}">{s.name || '—'}</td>{/if}
                  </tr>
                {/each}
              </tbody>
            </table>
            {#if d.sockets.length > 50}<button class="link small" onclick={() => (showAllSocks = !showAllSocks)}>{showAllSocks ? 'Show fewer' : `Show all ${d.sockets.length}`}</button>{/if}
          {:else}
            <p class="note faint">No TCP or UDP sockets{kids ? ' in any of its processes' : ''}.</p>
          {/if}
        {:else}
          <ul class="files mono">
            {#each d.files as f}<li>{f}</li>{:else}<li class="faint">No regular files open.</li>{/each}
          </ul>
        {/if}
      </section>
    {/if}

    <section>
      <h3>Control</h3>
      {#if protectedProc}
        <p class="note faint">Kernel threads and init can't be signalled or reniced here.</p>
      {:else}
        {#if g.group_kind === 'service' && g.units[0]?.startsWith('/user.slice/')}<p class="note faint">This is <strong>{p.user}</strong>'s own <strong>{g.group}</strong> service (<span class="mono">systemctl --user</span>): their systemd may start it again after it exits. To stop it for good, run <span class="mono">systemctl --user stop {g.group}</span> as {p.user}.</p>
        {:else if g.group_kind === 'service'}<p class="note faint">This is the <strong>{g.group}</strong> service: systemd may start it again after it exits. To stop it for good, use Services.</p>{/if}
        {#if g.group_kind === 'container'}<p class="note faint">This is the <strong>{g.group}</strong> container: ending it stops the container, which may then be restarted by its restart policy.</p>{/if}
        {#if g.group_kind === 'vm'}<p class="note faint">This is the <strong>{g.group}</strong> VM: ending it pulls the plug on the VM. Use VMs to shut it down cleanly.</p>{/if}
        <div class="ctl">
          <button class="sm" disabled={!!busy} onclick={() => sig('term', true, `End ${label}?\n\nSends SIGTERM to all of them at once, so they can save their work and clean up.`)}>{kids ? 'End all' : 'End'}</button>
          <button class="sm danger" disabled={!!busy} onclick={() => sig('kill', true, `Kill ${label} immediately?\n\nSends SIGKILL to all of them at once: nothing can clean up, so unsaved data is lost.`)}>{kids ? 'Kill all' : 'Kill'}</button>
          {#if stopped}
            <button class="sm" disabled={!!busy} onclick={() => sig('cont', true)}>Resume</button>
          {:else}
            <button class="sm" disabled={!!busy} onclick={() => sig('stop', true, `Pause ${label}?\n\nSends SIGSTOP: they stop running until you resume them.`)}>Pause</button>
          {/if}
          <button class="sm" disabled={!!busy} title="Many daemons reload their configuration on SIGHUP" onclick={() => sig('hup', false, `Send SIGHUP to the main process of ${g.title}?\n\nMany daemons reload their settings; some programs exit.`)}>Reload (HUP)</button>
        </div>
        <div class="nicerow">
          <label for="nice">Priority (nice)</label>
          <select id="nice" bind:value={nice}>
            {#each NICE as n}<option value={n}>{n}{n === 0 ? ' (normal)' : n === -20 ? ' (highest)' : n === 19 ? ' (lowest)' : ''}</option>{/each}
          </select>
          <button class="sm" disabled={!!busy || nice === p.nice} onclick={() => run(`${p.pid}:nice`, `/processes/${p.pid}/nice`, { nice, started: p.started })}>{busy === `${p.pid}:nice` ? 'Setting…' : 'Set'}</button>
          <span class="faint small">{niceHint(nice)}; the main process{kids ? ' (new children inherit it)' : ''}</span>
        </div>
      {/if}
    </section>
  </div>
</div>

<style>
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(720px, 94vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.4); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  header { flex: none; display: flex; justify-content: space-between; gap: 12px; padding: 16px 20px 12px; border-bottom: 1px solid var(--border); }
  h2 { margin: 0; font-size: 17px; }
  .pid { font-size: 13px; font-weight: 400; margin-left: 6px; }
  .title p { margin: 3px 0 0; font-size: 12.5px; }
  .details { flex: 1; overflow: auto; padding: 4px 20px 20px; }
  section { padding: 12px 0; border-bottom: 1px solid var(--border); }
  section:last-child { border-bottom: none; }
  h3 { margin: 0 0 10px; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
  .stats { display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px; }
  .stats div { display: flex; flex-direction: column; gap: 2px; }
  .k { font-size: 11.5px; color: var(--muted); }
  .v { font-size: 17px; font-variant-numeric: tabular-nums; }
  dl { display: grid; grid-template-columns: minmax(110px, max-content) 1fr; gap: 5px 16px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; word-break: break-all; }
  .small { font-size: 12px; }
  .tabs { display: flex; align-items: center; justify-content: space-between; gap: 10px; margin-bottom: 10px; }
  .seg { display: flex; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 4px 12px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .socks td, .socks th { padding: 4px 8px; }
  .listen { color: var(--accent); }
  .files { list-style: none; margin: 0; padding: 0; font-size: 12px; max-height: 260px; overflow: auto; display: flex; flex-direction: column; gap: 3px; word-break: break-all; }
  .note { margin: 0 0 10px; font-size: 12.5px; }
  .ctl { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 12px; }
  .nicerow { display: flex; align-items: center; gap: 8px; font-size: 13px; }
  .nicerow label { color: var(--muted); }
  .nicerow select { padding: 4px 8px; font-size: 13px; }
  .kids td, .kids th { padding: 4px 8px; }
  .kids .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .kids { table-layout: fixed; }
  .cmdcell { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .ell { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .nowrap { white-space: nowrap; }
  tr.master strong { color: var(--accent); }
  .argl { margin-left: 8px; }
  .tag { margin-left: 6px; font-size: 10.5px; color: var(--accent); border: 1px solid color-mix(in srgb, var(--accent) 40%, transparent); border-radius: 4px; padding: 0 4px; }
  .link { all: unset; cursor: pointer; color: var(--accent); margin-top: 8px; display: inline-block; }
  .bad-text { color: var(--bad); }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
