<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Chart from '../lib/Chart.svelte';
  import Gauge from '../lib/Gauge.svelte';
  import RaidArray from '../lib/RaidArray.svelte';
  import SelfUpdatePill from '../lib/SelfUpdate.svelte';
  import DiskTile from '../lib/DiskTile.svelte';
  import Icon from '../lib/Icon.svelte';
  import { ICON, KIND, kindOf, programs } from '../lib/programs';
  import { ago, bytes, capacity, duration, heatColor, linkSummary, pct, rate, tempPct } from '../lib/format';
  import { lastMs, live } from '../lib/live.svelte';
  import type { Container, Disk, DockerOverview, PodmanOverview, MdArray, SoftwareOverview, ProcOverview, SystemInfo, Unit, VmOverview, WgOverview, WgPeer } from '../lib/types';

  let { info, admin = false }: { info: SystemInfo | null; admin?: boolean } = $props();

  let arrays = $state<MdArray[] | null>(null);
  let units = $state<Unit[] | null>(null);
  let disks = $state<Disk[] | null>(null);
  let software = $state<SoftwareOverview | null>(null);
  let docker = $state<DockerOverview | null>(null);
  let podman = $state<PodmanOverview | null>(null);
  let vms = $state<VmOverview | null | false>(null);
  let procs = $state<ProcOverview | null | false>(null);
  let wg = $state<WgOverview | null | false>(null);

  onMount(() => {
    const load = () => {
      api<MdArray[]>('/raid').then((a) => (arrays = a)).catch(() => {});
      api<Unit[]>('/services').then((u) => (units = u)).catch(() => {});
      api<Disk[]>('/disks').then((d) => (disks = d)).catch(() => {});
      api<DockerOverview>('/docker').then((d) => (docker = d)).catch(() => {});
      api<PodmanOverview>('/podman').then((p) => (podman = p)).catch(() => {});
      api<VmOverview>('/vms').then((v) => (vms = v)).catch(() => (vms = false));
      api<ProcOverview>('/processes').then((p) => (procs = p)).catch(() => (procs = false));
      api<WgOverview>('/wireguard').then((w) => (wg = w)).catch(() => (wg = false));
    };
    const loadSoftware = () => api<SoftwareOverview>('/software').then((o) => (software = o)).catch(() => {});
    load();
    loadSoftware();
    const t = setInterval(load, 10_000);
    const t2 = setInterval(loadSoftware, 60_000);
    return () => {
      clearInterval(t);
      clearInterval(t2);
    };
  });

  let s = $derived(live.snap);
  // Graphs show the last 10 minutes on the dashboard.
  let recent = $derived(lastMs(live.history, 132_000));
  let recentT = $derived(recent.map((p) => p.t));
  let memPct = $derived(s && s.mem_total ? (s.mem_used / s.mem_total) * 100 : 0);
  let services = $derived(units?.filter((u) => u.name.endsWith('.service') && u.load_state === 'loaded') ?? []);
  let failed = $derived(services.filter((u) => u.active_state === 'failed'));
  let running = $derived(services.filter((u) => u.sub_state === 'running').length);
  let badArrays = $derived(arrays?.filter((a) => a.degraded > 0 || a.state === 'inactive').length ?? 0);
  const isGlobal6 = (a: string) => a.includes(':') && !/^(fe[89ab]|f[cd]|::1\/)/i.test(a);
  let physical = $derived(
    (s?.net ?? []).filter(
      (n) => n.addrs.some((a) => (a.includes('.') && !a.startsWith('127.')) || isGlobal6(a)) && !/^(lo|veth|docker|br-|virbr)/.test(n.name),
    ),
  );
  let allTemps = $derived([
    ...(s?.cpu_temps ?? []).flatMap((c) => [c.package, c.core_max].filter((v): v is number => v != null)),
    ...(s?.temps ?? []).map((t) => t.celsius),
  ]);
  let hottest = $derived(allTemps.length ? Math.max(...allTemps) : null);
  // Other sensors get whatever room the CPU rows leave.
  let otherTemps = $derived((s?.temps ?? []).slice(0, Math.max(2, 6 - (s?.cpu_temps.length ?? 0) * 2)));
  // Containers from Docker and every Podman: problems first, then the busiest.
  type Ctr = Container & { via: 'Docker' | 'Podman'; href: string; owner?: string };
  let ctrs = $derived<Ctr[]>([
    ...(docker?.containers ?? []).map((c) => ({ ...c, via: 'Docker' as const, href: '#/containers' })),
    ...(podman?.engines ?? []).flatMap((e) => e.overview.containers.map((c) => ({ ...c, via: 'Podman' as const, href: '#/podman', owner: e.user ?? undefined }))),
  ]);
  let anyEngine = $derived(!!docker?.installed || !!podman?.installed);

  // The bottom row shows only what this server has set up (Processes always), the
  // tiles sharing the row evenly.
  let showCtrs = $derived(anyEngine);
  let showVms = $derived(!!vms && vms.initialized);
  let showWg = $derived(!!wg && wg.installed && wg.tunnels.length > 0);
  let rowSpan = $derived(12 / (1 + Number(showCtrs) + Number(showVms) + Number(showWg)));
  const wgOnline = (p: WgPeer) => p.handshake > 0 && Date.now() / 1000 - p.handshake < 180;
  let wgPeers = $derived(wg ? wg.tunnels.flatMap((t) => t.peers.map((p) => ({ ...p, tunnel: t.name }))) : []);
  let wgList = $derived([...wgPeers].sort((a, b) => Number(wgOnline(b)) - Number(wgOnline(a)) || b.handshake - a.handshake).slice(0, 6));
  let wgDown = $derived(wg ? wg.tunnels.filter((t) => !t.up) : []);
  let ctrRunning = $derived(ctrs.filter((c) => c.state === 'running').length);
  let ctrUpdates = $derived(ctrs.filter((c) => c.update_ready).length);
  const ctrProblem = (c: Container) =>
    c.health === 'unhealthy' || c.state === 'restarting' || c.state === 'dead' || (c.state === 'exited' && c.restart !== 'no' && !/^Exited \(0\)/.test(c.status));
  let ctrProblems = $derived(ctrs.filter(ctrProblem));
  let ctrList = $derived([
    ...ctrProblems,
    ...ctrs.filter((c) => c.state === 'running' && !ctrProblem(c)).sort((a, b) => (b.cpu_pct ?? 0) - (a.cpu_pct ?? 0) || (b.mem_bytes ?? 0) - (a.mem_bytes ?? 0)),
  ].slice(0, 5));
  // Share of the whole machine: docker-style CPU % is per core, so divide by the thread count.
  const cpuShare = (c: Container) => (c.cpu_pct ?? 0) / Math.max(1, info?.cpu_cores ?? 1);
  const memShare = (c: Container) => (info?.memory_total ? ((c.mem_bytes ?? 0) / info.memory_total) * 100 : 0);
  // A sliver for anything above zero, so a busy-but-small container still shows.
  let progs = $derived(procs ? programs(procs.procs).filter((g) => !g.kernel) : []);
  let topProgs = $derived([...progs].sort((a, b) => b.cpu - a.cpu || b.mem - a.mem).slice(0, 5));
  let procCount = $derived(procs ? procs.procs.filter((p) => !p.kernel).length : 0);
  const procMem = (m: number) => (procs && procs.mem_total ? (m / procs.mem_total) * 100 : 0);
  const barW = (pct: number) => (pct > 0 ? Math.min(100, Math.max(2, pct)) : 0);
  const ctrPill = (c: Container) => (c.health === 'unhealthy' ? 'unhealthy' : c.state === 'exited' ? 'stopped' : c.state);
  const tempCls = (c: number) => (c >= 80 ? 'hot' : c >= 65 ? 'warm' : '');
  // Load average per thread: green, amber when busy, red when overloaded.
  const loadCls = (l: number) => {
    const per = l / Math.max(1, info?.cpu_cores ?? 1);
    return per >= 1 ? 'hot' : per >= 0.7 ? 'warm' : 'ok-text';
  };

  // Pending updates are news, not a problem: shown next to the alerts.
  let updates = $derived.by(() => {
    const out: { cls: string; text: string; href: string; title?: string }[] = [];
    if (!software) return out;
    const ups = software.apt.upgrades.filter((u) => !u.held);
    const sec = ups.filter((u) => u.security).length;
    if (ups.length) {
      out.push({
        cls: sec ? 'warn' : 'accent',
        text: `${ups.length} update${ups.length === 1 ? '' : 's'}${sec ? ` · ${sec} security` : ''}`,
        href: '#/updates',
        title: ups.map((u) => u.name).join(', '),
      });
    }
    if (software.reboot) out.push({ cls: 'warn', text: 'Restart required', href: '#/updates', title: software.reboot.packages.join(', ') });
    return out;
  });

  let alerts = $derived.by(() => {
    const out: { cls: string; text: string; href: string; title?: string }[] = [];
    for (const d of disks ?? []) {
      if (d.health === 'bad' || d.health === 'warn') {
        out.push({
          cls: d.health,
          text: `${d.name} ${d.health === 'bad' ? 'failing' : 'needs attention'}`,
          title: d.issues.map((i) => i.text).join('\n'),
          href: `#/disks/${d.name}`,
        });
      }
    }
    if (badArrays) out.push({ cls: 'bad', text: `${badArrays} RAID array${badArrays > 1 ? 's' : ''} need attention`, href: '#/storage' });
    if (failed.length) out.push({ cls: 'bad', text: `${failed.length} failed service${failed.length > 1 ? 's' : ''}`, href: '#/services' });
    for (const f of s?.filesystems ?? []) {
      const p = ((f.total - f.available) / f.total) * 100;
      if (p >= 90) out.push({ cls: 'warn', text: `${f.mount} is ${p.toFixed(0)}% full`, href: '#/storage' });
    }
    return out;
  });
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Overview</h1>
      <p>
        {info ? `SM ${(info.version ?? '').replace(/^nodes-/, '')} · ${info.os}` : '…'}
        {#if s} · up {duration(s.uptime)}{/if}
      </p>
    </div>
    <div class="status">
      {#if alerts.length === 0}
        <span class="pill ok">All systems normal</span>
      {:else}
        {#each alerts as a}<a class="pill {a.cls}" href={a.href} title={a.title}>{a.text}</a>{/each}
      {/if}
      {#each updates as u}<a class="pill {u.cls}" href={u.href} title={u.title}>{u.text}</a>{/each}
      <SelfUpdatePill {admin} />
    </div>
  </div>

  <div class="grid">
    <Card title="System" icon="server" span={4}>
      <dl class="facts">
        <dt>Hostname</dt><dd class="accent-text">{info?.hostname}</dd>
        <dt>OS</dt><dd>{info?.os}</dd>
        <dt>Kernel</dt><dd class="mono">{info?.kernel}</dd>
        <dt>CPU</dt>
        <dd title={info?.cpu_model}>
          {info?.cpu_model}{#if (info?.cpu_sockets ?? 1) > 1}<span class="sockets">{' ×'}{info?.cpu_sockets}</span>{/if}
          <span class="faint">· {info?.cpu_cores} threads</span>
        </dd>
        <dt>Memory</dt><dd class="mem-text">{bytes(info?.memory_total ?? 0)}</dd>
        <dt>Uptime</dt><dd>{s ? duration(s.uptime) : '…'}</dd>
        <dt>Load</dt>
        <dd class="num loads">{#if s}{#each s.load as l}<span class={loadCls(l)}>{l.toFixed(2)}</span>{/each}{:else}…{/if}</dd>
      </dl>
    </Card>

    <Card title="CPU" icon="cpu" span={4}>
      {#snippet extra()}<span class="muted num">{s ? pct(s.cpu, 1) : ''}</span>{/snippet}
      <div class="fill">
        <div class="split">
          <Gauge value={s?.cpu ?? 0} label="cpu" height={80} />
          <div class="grow">
            <Chart series={[{ values: recent.map((p) => p.cpu), color: 'var(--accent)' }]} t={recentT} window={120_000} smooth minTop={1} height={96} xTicks={3} format={(v) => `${v}%`} />
          </div>
        </div>
        <div class="cores" style:--n={Math.min(s?.cores.length ?? 1, 16)}>
          {#each s?.cores ?? [] as c}
            <div class="core" title="{c.toFixed(0)}%"><span class="heat-y" style:height="{Math.max(3, c)}%" style:--p={Math.max(3, c)}></span></div>
          {/each}
        </div>
      </div>
    </Card>

    <Card title="Memory" icon="memory" span={4}>
      {#snippet extra()}<span class="muted num">{s ? `${bytes(s.mem_used)} / ${bytes(s.mem_total)}` : ''}</span>{/snippet}
      <div class="fill">
        <div class="split">
          <Gauge value={memPct} label="used" height={80} />
          <div class="grow">
            <Chart series={[{ values: recent.map((p) => p.mem), color: 'var(--accent-2)' }]} t={recentT} window={120_000} smooth minTop={1} height={96} xTicks={3} format={(v) => `${v}%`} />
          </div>
        </div>
        <div>
          <div class="kv">
            <span class="muted">Available</span>
            <span class="num">{s ? bytes(s.mem_total - s.mem_used) : '…'}</span>
          </div>
          <div class="kv">
            <span class="muted">Swap</span>
            <span class="num">{s ? (s.swap_total ? `${bytes(s.swap_used)} / ${bytes(s.swap_total)}` : 'none') : '…'}</span>
          </div>
          {#if s?.swap_total}
            {@const sw = (s.swap_used / s.swap_total) * 100}
            <div class="bar"><span class="heat-x" style:width="{sw}%" style:--p={Math.max(sw, 1)}></span></div>
          {/if}
        </div>
      </div>
    </Card>

    <Card title="Network" icon="network" href="#/network" span={5}>
      {#snippet extra()}
        <span class="rates num"><b class="rx">↓ {rate(s?.rx_bps ?? 0)}</b><b class="tx">↑ {rate(s?.tx_bps ?? 0)}</b></span>
      {/snippet}
      <Chart
        series={[
          { values: recent.map((p) => p.rx), color: 'var(--rx)' },
          { values: recent.map((p) => p.tx), color: 'var(--tx)' },
        ]}
        t={recentT}
        window={120_000} smooth
        base={1024}
        minTop={1024}
        height={110}
        format={rate}
      />
      <div class="ifaces">
        {#each physical as n}
          {@const v4 = n.addrs.find((a) => a.includes('.'))}
          {@const v6 = n.addrs.filter(isGlobal6)}
          <div class="iface">
            <span class="pill ok plain mono">{n.name}</span>
            <span class="addrs mono">
              {#if v4}<span class="muted">{v4}</span>{/if}
              {#if v6.length}<span class="muted v6" title={v6.join('\n')}>{v6[0]}</span>{/if}
              {#if !v4 && !v6.length}<span class="muted">{n.addrs[0]}</span>{/if}
            </span>
            {#if n.link}<span class="link muted" title={n.link.driver ? `driver ${n.link.driver}` : undefined}>{linkSummary(n.link)}</span>{/if}
          </div>
        {/each}
      </div>
    </Card>

    <Card title="Services" icon="services" href="#/services" span={4}>
      {#if units === null}
        <p class="muted">Loading…</p>
      {:else}
        <div class="counts">
          <div class="good"><strong class="num">{running}</strong><span>running</span></div>
          <div class:bad={failed.length > 0} class:zero={!failed.length}><strong class="num">{failed.length}</strong><span>failed</span></div>
          <div class="info"><strong class="num">{services.length}</strong><span>total</span></div>
        </div>
        {#if failed.length}
          <div class="failed">
            {#each failed.slice(0, 4) as u}
              <a href="#/services" class="row" title={u.failure ?? undefined}>
                <span class="fname"><span class="mono">{u.name}</span>{#if u.failure}<span class="why">{u.failure}</span>{/if}</span>
                <span class="pill bad">failed</span>
              </a>
            {/each}
          </div>
        {:else}
          <p class="ok-note">No failed services.</p>
        {/if}
      {/if}
    </Card>

    <Card title="Temperatures" icon="temp" span={3}>
      {#snippet extra()}
        {#if hottest !== null}<span class="muted num">max {hottest.toFixed(0)}°C</span>{/if}
      {/snippet}
      {#if !s?.temps.length && !s?.cpu_temps.length}
        <p class="muted">No sensors reported.</p>
      {:else}
        <div class="temps">
          {#each s.cpu_temps as c}
            {@const main = c.package ?? c.core_max}
            <div class="cpu">
              <div class="kv">
                <span class="label">{c.label}</span>
                <span class="num big" style:color={main != null ? heatColor(tempPct(main)) : undefined}>{main != null ? `${main.toFixed(0)}°C` : '—'}</span>
              </div>
              {#if main != null}<div class="tbar"><span class="heat-x" style:width="{tempPct(main)}%" style:--p={tempPct(main)}></span></div>{/if}
              {#if c.cores && c.core_min != null && c.core_max != null}
                <div class="sub faint">
                  <span>{c.cores} cores</span>
                  <span class="num">{c.core_min.toFixed(0)}–<span class={tempCls(c.core_max)}>{c.core_max.toFixed(0)}</span>°C</span>
                </div>
              {/if}
            </div>
          {/each}
          {#each otherTemps as t}
            <div class="trow">
              <div class="kv">
                <span class="muted label">{t.label}</span>
                <span class="num" style:color={heatColor(tempPct(t.celsius))}>{t.celsius.toFixed(0)}°C</span>
              </div>
              <div class="tbar thin"><span class="heat-x" style:width="{tempPct(t.celsius)}%" style:--p={tempPct(t.celsius)}></span></div>
            </div>
          {/each}
        </div>
      {/if}
    </Card>

    {#snippet diskCard(span: number)}
      <Card title="Disks" icon="disk" href="#/disks" {span}>
        {#snippet extra()}
          {#if disks}
            {@const bad = disks.filter((d) => d.health === 'bad').length}
            {@const warn = disks.filter((d) => d.health === 'warn').length}
            <span class="muted">
              {disks.length} disks{#if bad}{' · '}<span class="badtxt">{bad} failing</span>{/if}{#if warn}{' · '}<span class="warntxt">{warn} warning</span>{/if}
            </span>
          {/if}
        {/snippet}
        {#if disks === null}
          <p class="muted">Loading…</p>
        {:else if disks.length === 0}
          <p class="muted">No disks found.</p>
        {:else}
          <div class="disk-tiles">
            {#each disks as d (d.name)}
              <DiskTile disk={d} compact onclick={() => (location.hash = `#/disks/${d.name}`)} />
            {/each}
          </div>
        {/if}
      </Card>
    {/snippet}

    <!-- Without RAID the disks take its place: there are few of them then. -->
    {#if arrays?.length === 0}
      {@render diskCard(7)}
    {:else}
      <Card title="RAID arrays" icon="storage" href="#/storage" span={7}>
        {#snippet extra()}
          {#if arrays}<span class="muted">{arrays.length} array{arrays.length === 1 ? '' : 's'}</span>{/if}
        {/snippet}
        {#if arrays === null}
          <p class="muted">Loading…</p>
        {:else}
          <div class="stack">
            {#each arrays as a}<RaidArray array={a} compact />{/each}
          </div>
        {/if}
      </Card>
    {/if}

    <Card title="Filesystems" icon="storage" href="#/storage" span={5}>
      <div class="stack fs">
        {#each s?.filesystems ?? [] as f}
          {@const used = ((f.total - f.available) / f.total) * 100}
          <div>
            <div class="kv">
              <span><strong class="mono">{f.mount}</strong> <span class="faint">{f.fs}</span></span>
              <span class="num muted">{capacity(f.total - f.available)} / {capacity(f.total)}</span>
            </div>
            <div class="bar"><span class="heat-x" style:width="{used}%" style:--p={Math.max(used, 1)}></span></div>
          </div>
        {/each}
      </div>
    </Card>

    {#if arrays?.length !== 0}
      {@render diskCard(12)}
    {/if}

    {#if showCtrs}
    <Card title="Containers" icon="containers" href={docker?.installed || !podman?.installed ? '#/containers' : '#/podman'} span={rowSpan}>
      {#snippet extra()}
        {#if ctrUpdates}<a class="muted small" href="#/containers">{ctrUpdates} update{ctrUpdates === 1 ? '' : 's'} ready</a>{/if}
      {/snippet}
      {#if docker === null && podman === null}
        <p class="muted">Loading…</p>
      {:else if !anyEngine}
        <p class="soon">Neither Docker nor Podman is installed. <a href="#/containers">Set up Docker</a></p>
      {:else if docker?.error && !podman?.engines.length}
        <p class="err-note">{docker.error}</p>
      {:else}
        <div class="counts">
          <div class="good"><strong class="num">{ctrRunning}</strong><span>running</span></div>
          <div class:bad={ctrProblems.length > 0} class:zero={!ctrProblems.length}><strong class="num">{ctrProblems.length}</strong><span>{ctrProblems.length === 1 ? 'problem' : 'problems'}</span></div>
          <div class="info"><strong class="num">{ctrs.length}</strong><span>total</span></div>
        </div>
        {#if ctrList.length}
          <div class="failed">
            {#each ctrList as c (`${c.via}:${c.owner ?? ''}:${c.id}`)}
              <a href={c.href} class="row ctr" title={`${c.via}${c.owner ? ` (${c.owner})` : ''}\n${c.image}\n${c.status}`}>
                <span class="dot" class:bad={ctrProblem(c)} class:upd={!ctrProblem(c) && c.update_ready}></span>
                <span class="fname"><span class="mono">{c.name}</span><span class="why"><span class="via" class:pod={c.via === 'Podman'}>{c.via}</span> {c.image.split('/').pop()}</span></span>
                {#if ctrProblem(c)}
                  <span class="pill bad">{ctrPill(c)}</span>
                {:else}
                  <span class="use">
                    <span class="meter" title={`CPU: ${cpuShare(c).toFixed(1)}% of the server (${(c.cpu_pct ?? 0).toFixed(1)}% of one core)`}>
                      <span class="num accent-text">{c.cpu_pct != null ? `${cpuShare(c).toFixed(1)}%` : ''}</span>
                      <span class="cbar"><span style:width="{barW(cpuShare(c))}%"></span></span>
                    </span>
                    <span class="meter" title={`Memory: ${memShare(c).toFixed(1)}% of the server's ${bytes(info?.memory_total ?? 0)}`}>
                      <span class="num mem-text">{c.mem_bytes != null ? bytes(c.mem_bytes) : ''}</span>
                      <span class="cbar mem"><span style:width="{barW(memShare(c))}%"></span></span>
                    </span>
                  </span>
                {/if}
              </a>
            {/each}
          </div>
        {:else}
          <p class="ok-note">No containers yet.</p>
        {/if}
      {/if}
    </Card>
    {/if}
    <Card title="Processes" icon="activity" href="#/processes" span={rowSpan}>
      {#if procs === null}
        <p class="muted">Loading…</p>
      {:else if procs === false}
        <p class="soon">Admins see processes here.</p>
      {:else}
        <div class="counts">
          <div class="info"><strong class="num">{progs.length}</strong><span>programs</span></div>
          <div class="info"><strong class="num">{procCount}</strong><span>processes</span></div>
          <div class="info"><strong class="num">{procs.load[0].toFixed(2)}</strong><span>load (1 min)</span></div>
        </div>
        <div class="failed">
          {#each topProgs as g (g.key)}
            <a href="#/processes" class="row ctr" title={`${g.title}: PID ${g.p.pid} · ${g.p.user}${g.count > 1 ? ` · ${g.count} processes` : ''}\n${g.p.cmd || g.p.name}`}>
              <span class="pico k-{kindOf(g)}"><Icon name={ICON[kindOf(g)]} size={13} /></span>
              <span class="fname"><span class="pname">{g.title}</span><span class="why">{KIND[g.group_kind] ?? g.p.user}{g.count > 1 ? ` · ${g.count} processes` : ''}</span></span>
              <span class="use">
                <span class="meter" title={`CPU: ${g.cpu.toFixed(1)}% of the server`}>
                  <span class="num accent-text">{g.cpu.toFixed(1)}%</span>
                  <span class="cbar"><span style:width="{barW(g.cpu)}%"></span></span>
                </span>
                <span class="meter" title={`Memory: ${procMem(g.mem).toFixed(1)}% of the server's ${bytes(procs.mem_total)}`}>
                  <span class="num mem-text">{bytes(g.mem)}</span>
                  <span class="cbar mem"><span style:width="{barW(procMem(g.mem))}%"></span></span>
                </span>
              </span>
            </a>
          {/each}
        </div>
      {/if}
    </Card>
    {#if showVms && vms}
    <Card title="Virtual machines" icon="vm" href="#/vms" span={rowSpan}>
      {#if vms.initialized}
        {@const vmOn = vms.instances.filter((v) => v.status === 'Running')}
        <div class="counts">
          <div class="good"><strong class="num">{vmOn.length}</strong><span>running</span></div>
          <div class:zero={vmOn.length === vms.instances.length}><strong class="num">{vms.instances.length - vmOn.length}</strong><span>stopped</span></div>
          <div class="info"><strong class="num">{vms.instances.length}</strong><span>total</span></div>
        </div>
        {#if vms.instances.length || vms.creating.length}
          <div class="failed">
            {#each vms.creating as c (c.name)}
              <a href="#/vms" class="row ctr"><span class="dot upd"></span><span class="fname"><span class="mono">{c.name}</span><span class="why">{c.error ? 'failed' : c.progress}</span></span></a>
            {/each}
            {#each [...vms.instances].sort((a, b) => Number(b.status === 'Running') - Number(a.status === 'Running')).slice(0, 6) as v (v.name)}
              <a href="#/vms" class="row ctr" title={`${v.image}\n${v.addresses.join('\n')}`}>
                <span class="dot" class:off={v.status !== 'Running'}></span>
                <span class="fname"><span class="mono">{v.name}</span><span class="why">{v.addresses.find((a) => !a.includes(':')) ?? v.image}</span></span>
                {#if v.status === 'Running'}
                  <span class="use"><span class="uv"><span class="num accent-text">{v.cpus} CPU</span>{#if v.memory_used}<span class="num mem-text">{bytes(v.memory_used)}</span>{/if}</span></span>
                {:else}
                  <span class="faint small">stopped</span>
                {/if}
              </a>
            {/each}
          </div>
        {:else}
          <p class="ok-note">No VMs yet.</p>
        {/if}
      {/if}
    </Card>
    {/if}
    {#if showWg && wg}
      {@const on = wgPeers.filter(wgOnline).length}
      <Card title="WireGuard" icon="vpn" href="#/wireguard" span={rowSpan}>
        {#snippet extra()}
          {#if wgDown.length}<span class="pill bad">{wgDown.map((t) => t.name).join(', ')} down</span>{/if}
        {/snippet}
        <div class="counts">
          <div class:good={on > 0} class:zero={on === 0}><strong class="num">{on}</strong><span>connected</span></div>
          <div class="info"><strong class="num">{wgPeers.length}</strong><span>clients</span></div>
          <div class="info"><strong class="num">{wg.tunnels.filter((t) => t.up).length}/{wg.tunnels.length}</strong><span>tunnels up</span></div>
        </div>
        {#if wgList.length}
          <div class="failed">
            {#each wgList as p (p.tunnel + p.public_key)}
              <a href="#/wireguard" class="row ctr" title={`${p.allowed_ips.join('\n')}${p.endpoint ? `\nfrom ${p.endpoint}` : ''}`}>
                <span class="dot" class:off={!wgOnline(p)}></span>
                <span class="fname"><span class="mono">{p.name ?? 'unnamed'}</span><span class="why">{p.handshake ? ago(p.handshake * 1000) : 'never connected'}{wg.tunnels.length > 1 ? ` · ${p.tunnel}` : ''}</span></span>
                {#if p.rx || p.tx}
                  <span class="use"><span class="uv"><span class="num rx-text">↓ {bytes(p.rx)}</span><span class="num tx-text">↑ {bytes(p.tx)}</span></span></span>
                {/if}
              </a>
            {/each}
          </div>
        {:else}
          <p class="ok-note">No clients yet.</p>
        {/if}
      </Card>
    {/if}
  </div>
</div>

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 12px; }
  .status { display: flex; gap: 8px; flex-wrap: wrap; justify-content: flex-end; }
  .pill.accent { color: var(--accent); background: var(--accent-dim); }
  .facts { display: grid; grid-template-columns: auto 1fr; gap: 4px 16px; margin: 0; }
  .facts dt { color: var(--muted); }
  .facts dd { margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .split { display: flex; gap: 10px; align-items: center; }
  .grow { flex: 1; min-width: 0; }
  .fill { display: flex; flex-direction: column; justify-content: space-between; gap: 14px; height: 100%; }
  /* Gauge + chart sit at the top at the same height in every tile; what's below takes the rest. */
  .fill .split { flex: none; }
  .fill .kv:first-child { margin-top: 0; }
  .cores { flex: 1; min-height: 18px; display: grid; grid-template-columns: repeat(var(--n), 1fr); grid-auto-rows: 1fr; gap: 3px; }
  .core { background: var(--surface-2); border-radius: 3px; display: flex; align-items: flex-end; overflow: hidden; }
  .core span { width: 100%; background: var(--accent); opacity: 0.85; transition: height 0.25s linear; }
  .kv { display: flex; justify-content: space-between; gap: 12px; margin: 14px 0 6px; font-size: 13px; }
  .stack { display: flex; flex-direction: column; gap: 8px; }
  .fs .kv { margin: 0 0 6px; }
  .rates { display: flex; gap: 12px; font-size: 12.5px; }
  .rates b { font-weight: 500; }
  .rx { color: var(--rx); }
  .tx { color: var(--tx); }
  .ifaces { display: flex; flex-direction: column; gap: 6px; margin-top: 10px; }
  .iface { display: flex; align-items: flex-start; gap: 10px; min-width: 0; }
  .iface .link { margin-left: auto; font-size: 12px; white-space: nowrap; padding-top: 2px; }
  .addrs { display: flex; flex-direction: column; gap: 1px; min-width: 0; font-size: 12.5px; padding-top: 1px; }
  .addrs span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sockets { color: var(--accent); font-weight: 600; }
  .counts { display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; }
  .counts div { background: var(--bg-2); border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px; display: flex; flex-direction: column; }
  .counts strong { font-size: 22px; font-weight: 600; }
  .counts span { font-size: 12px; color: var(--muted); }
  .counts .bad { border-color: rgba(255, 107, 107, 0.35); background: var(--bad-dim); }
  .counts .good { border-color: color-mix(in srgb, var(--ok) 30%, transparent); background: var(--ok-dim); }
  .counts .good strong { color: var(--ok); }
  .counts .info { border-color: color-mix(in srgb, var(--accent) 30%, transparent); background: var(--accent-dim); }
  .counts .info strong { color: var(--accent); }
  .counts .zero strong { color: var(--faint); }
  .counts .bad strong { color: var(--bad); }
  .failed { margin-top: 12px; display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; justify-content: space-between; align-items: center; gap: 10px; color: var(--text); padding: 6px 2px; }
  .fname { display: flex; flex-direction: column; min-width: 0; }
  .fname .mono { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .why { font-size: 11.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ok-note { color: var(--ok); margin: 14px 0 0; font-size: 13px; }
  .temps .kv { margin: 0 0 7px; }
  .cpu { padding-bottom: 8px; margin-bottom: 8px; border-bottom: 1px solid var(--border); }
  .cpu .kv { margin: 0 0 2px; }
  .cpu .big { font-size: 15px; font-weight: 600; }
  .cpu .sub { display: flex; justify-content: space-between; font-size: 12px; }
  .label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .warm { color: var(--warn); }
  .ok-text { color: var(--ok); }
  .accent-text { color: var(--accent); }
  .mem-text { color: var(--accent-2); }
  .loads { display: flex; gap: 12px; }
  .tbar { height: 4px; border-radius: 2px; background: var(--surface-2); overflow: hidden; margin: -2px 0 10px; }
  .tbar.thin { height: 3px; margin: -3px 0 8px; }
  .tbar span { display: block; height: 100%; border-radius: 2px; opacity: 0.85; transition: width 0.5s ease; }
  .ctr { gap: 10px; justify-content: flex-start; }
  .ctr .fname { flex: 1; }
  .via { font-size: 10px; font-weight: 600; letter-spacing: 0.03em; padding: 0 4px; border-radius: 4px; color: var(--accent); background: var(--accent-dim); margin-right: 3px; }
  .via.pod { color: var(--accent-2); background: color-mix(in srgb, var(--accent-2) 14%, transparent); }
  .pname { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Kind colors as on the Processes page. */
  .pico { flex: none; width: 24px; height: 24px; border-radius: 7px; display: grid; place-items: center; color: var(--k); background: color-mix(in srgb, var(--k) 14%, transparent); }
  .k-service { --k: var(--accent); }
  .k-container { --k: var(--accent-2); }
  .k-vm { --k: var(--ok); }
  .k-session { --k: var(--warn); }
  .k-user { --k: var(--orange); }
  .k-other { --k: var(--muted); }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); flex: none; box-shadow: 0 0 6px color-mix(in srgb, var(--ok) 60%, transparent); }
  .dot.bad { background: var(--bad); box-shadow: 0 0 6px color-mix(in srgb, var(--bad) 60%, transparent); }
  .dot.upd { background: var(--accent); box-shadow: 0 0 6px color-mix(in srgb, var(--accent) 60%, transparent); }
  .dot.off { background: var(--faint); box-shadow: none; }
  .rx-text { color: var(--rx); }
  .tx-text { color: var(--tx); }
  .use { display: flex; gap: 10px; flex: none; }
  .meter { display: flex; flex-direction: column; align-items: flex-end; gap: 3px; width: 64px; font-size: 12px; white-space: nowrap; }
  .uv { display: flex; gap: 8px; font-size: 12px; white-space: nowrap; }
  .cbar { width: 100%; height: 3px; border-radius: 2px; background: var(--surface-2); overflow: hidden; }
  .cbar span { display: block; height: 100%; background: var(--accent); transition: width 0.5s ease; }
  .cbar.mem span { background: var(--accent-2); }
  .hot { color: var(--bad); }
  .disk-tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 8px; }
  .badtxt { color: var(--bad); }
  .warntxt { color: var(--warn); }
  .soon { color: var(--faint); margin: 0; font-size: 13px; }
  .err-note { color: var(--bad); margin: 0; font-size: 13px; }
  .small { font-size: 12.5px; }
  p { margin: 0; }
</style>
