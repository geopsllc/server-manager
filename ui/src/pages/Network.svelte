<script lang="ts">
  import Card from '../lib/Card.svelte';
  import Chart from '../lib/Chart.svelte';
  import Icon from '../lib/Icon.svelte';
  import { bytes, linkKind, linkSpeed, rate } from '../lib/format';
  import { lastMs, live } from '../lib/live.svelte';
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import type { DockerOverview } from '../lib/types';

  // Which container / Docker network each virtual interface belongs to (admins only; refreshed slowly).
  let docker = $state<DockerOverview | null>(null);
  onMount(() => {
    const load = () => api<DockerOverview>('/docker').then((d) => (docker = d)).catch(() => {});
    load();
    const t = setInterval(load, 30_000);
    return () => clearInterval(t);
  });
  let vethOwner = $derived(Object.fromEntries((docker?.containers ?? []).flatMap((c) => (c.veths ?? []).map((v) => [v, c.name]))));
  let hostNet = $derived((docker?.containers ?? []).filter((c) => c.state === 'running' && c.networks.includes('host')).map((c) => c.name));
  const owner = (name: string) => {
    const net = docker?.bridges?.[name];
    if (net) return name === 'docker0' ? 'containers on the default network' : `network “${net}”`;
    return vethOwner[name] ? `Docker container ${vethOwner[name]}` : '';
  };

  let range = $state(300_000);
  // Down interfaces show as a one-line band until clicked.
  let expanded = $state<Record<string, boolean>>({});
  let idleOpen = $state(false);
  let hist = $derived(lastMs(live.history, range * 1.1));
  // Interfaces with an address or traffic get a card; idle ones go in a compact table.
  const isUp = (n: { addrs: string[]; rx_total: number; tx_total: number }) =>
    n.addrs.length > 0 || n.rx_total + n.tx_total > 0;
  // Plumbing for containers and VMs (and macOS's own virtual links in dev): one band, not cards.
  const plumbing = (name: string): string | null =>
    name === 'docker0' ? "Docker's default bridge"
    : /^br-[0-9a-f]{12}$/.test(name) ? 'Docker network bridge'
    : name.startsWith('veth') ? 'veth'
    : /^(incusbr|lxdbr)/.test(name) ? 'Incus bridge'
    : /^(tap|macvtap|mac[0-9a-f]{6,})/.test(name) ? 'VM network link'
    : name.startsWith('virbr') ? 'libvirt bridge'
    : /^(utun|awdl|llw|anpi|ap\d|bridge\d|gif|stf)/.test(name) ? 'macOS virtual interface'
    : null;
  let every = $derived((live.snap?.net ?? []).filter((n) => !/^lo\d*$/.test(n.name)));
  let virt = $derived(every.filter((n) => plumbing(n.name)).sort((a, b) => a.name.localeCompare(b.name)));
  let virtOpen = $state(false);
  let all = $derived(every.filter((n) => !plumbing(n.name)));
  // Fixed order so cards don't jump around: link up first, then physical, then by name.
  const order = (n: (typeof all)[number]) => (n.link?.state === 'down' ? 2 : 0) + (n.link && n.link.kind !== 'ethernet' ? 1 : 0);
  let ifaces = $derived(all.filter(isUp).sort((a, b) => order(a) - order(b) || a.name.localeCompare(b.name)));
  let idle = $derived(all.filter((n) => !isUp(n)));
  // Each interface card has its own range (per-interface history is kept for 10 min).
  let ifRange = $state<Record<string, number>>({});
  const ifRanges: [number, string][] = [[60_000, '1 min'], [120_000, '2 min'], [300_000, '5 min'], [600_000, '10 min']];
  const ranges: [number, string][] = [[60_000, '1 min'], [120_000, '2 min'], [300_000, '5 min'], [600_000, '10 min'], [1_800_000, '30 min'], [3_600_000, '1 h']];
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Network</h1>
      <p>Interface status and traffic. Configuration (netplan, ufw) is managed outside this UI.</p>
    </div>
  </div>

  <div class="grid">
    <Card title="Total throughput" icon="network" span={12}>
      {#snippet extra()}
        <div class="seg">
          {#each ranges as [n, l]}
            <button class:on={range === n} onclick={() => (range = n)}>{l}</button>
          {/each}
        </div>
      {/snippet}
      <div class="rates">
        <div><span class="dot rx"></span>Download <strong class="num">{rate(live.snap?.rx_bps ?? 0)}</strong></div>
        <div><span class="dot tx"></span>Upload <strong class="num">{rate(live.snap?.tx_bps ?? 0)}</strong></div>
      </div>
      <Chart
        series={[
          { values: hist.map((p) => p.rx), color: 'var(--rx)' },
          { values: hist.map((p) => p.tx), color: 'var(--tx)' },
        ]}
        t={hist.map((p) => p.t)}
        window={range}
        smooth
        height={160}
        base={1024}
        minTop={1024}
        format={rate}
      />
    </Card>

    {#each ifaces as n (n.name)}
      {@const down = n.link?.state === 'down'}
      {#if down && !expanded[n.name]}
        <button class="band" onclick={() => (expanded[n.name] = true)} title="Show details">
          <Icon name="chevron" size={14} />
          <span class="mono bname">{n.name}</span>
          <span class="pill bad">down</span>
          {#if n.link}<span class="muted">{linkKind(n.link.kind)}{n.link.driver ? ` · ${n.link.driver}` : ''}</span>{/if}
          {#if n.addrs[0]}<span class="mono muted">{n.addrs[0]}</span>{/if}
          <span class="mono faint mac">{n.mac}</span>
        </button>
      {:else}
      {@const h = live.ifaces[n.name]}
      {@const speed = linkSpeed(n.link?.speed_mbps)}
      <Card title={n.name} icon="network" span={12}>
        {#snippet extra()}
          {@const st = n.link?.state ?? 'up'}
          <div class="seg small">
            {#each ifRanges as [ms, l]}
              <button class:on={(ifRange[n.name] ?? 60_000) === ms} onclick={() => (ifRange[n.name] = ms)}>{l}</button>
            {/each}
          </div>
          <span class="pill {st === 'up' ? 'ok' : st === 'down' ? 'bad' : 'plain'}">{st}</span>
          {#if down}
            <button class="ghost sm" onclick={() => (expanded[n.name] = false)}>Collapse</button>
          {/if}
        {/snippet}
        <div class="ifbody">
        <div class="ifchart">
        <div class="rates small">
          <div><span class="dot rx"></span><strong class="num">{rate(n.rx_bps)}</strong></div>
          <div><span class="dot tx"></span><strong class="num">{rate(n.tx_bps)}</strong></div>
        </div>
        <Chart
          series={[
            { values: h?.rx ?? [], color: 'var(--rx)' },
            { values: h?.tx ?? [], color: 'var(--tx)' },
          ]}
          t={h?.t}
          window={ifRange[n.name] ?? 60_000}
          smooth
          height={120}
          base={1024}
          minTop={1024}
          xTicks={4}
          format={rate}
        />
        </div>
        <dl>
          <dt>Addresses</dt>
          <dd class="mono">
            {#each n.addrs as a}<div class:faint={/^fe[89ab]/i.test(a)}>{a}</div>{:else}<span class="faint">none</span>{/each}
          </dd>
          {#if n.link}
            <dt>Type</dt>
            <dd>{linkKind(n.link.kind)}{#if n.link.driver}<span class="muted">{' · '}{n.link.driver}</span>{/if}</dd>
            {#if speed || n.link.duplex || n.link.media}
              <dt>Link</dt>
              <dd>{[speed, n.link.duplex && `${n.link.duplex} duplex`, n.link.media].filter(Boolean).join(' · ')}</dd>
            {/if}
          {/if}
          <dt>MAC</dt><dd class="mono">{n.mac}</dd>
          <dt>Traffic</dt>
          <dd class="num">{bytes(n.rx_total)} received · {bytes(n.tx_total)} sent</dd>
          <dt>Errors</dt>
          <dd class="num" class:bad={n.rx_errors + n.tx_errors > 0}>{n.rx_errors} rx · {n.tx_errors} tx</dd>
        </dl>
        </div>
      </Card>
      {/if}
    {/each}

    {#if virt.length}
      {@const rx = virt.reduce((t, n) => t + n.rx_bps, 0)}
      {@const tx = virt.reduce((t, n) => t + n.tx_bps, 0)}
      {#if !virtOpen}
        <button class="band" onclick={() => (virtOpen = true)} title="Show container and VM interfaces">
          <Icon name="chevron" size={14} />
          <span class="bname">Containers &amp; VMs</span>
          <span class="pill plain">{virt.length}</span>
          <span class="names mono muted">{virt.map((n) => (vethOwner[n.name] ? `${n.name}→${vethOwner[n.name]}` : n.name)).join('  ')}</span>
          <span class="faint num">↓ {rate(rx)} · ↑ {rate(tx)}</span>
        </button>
      {:else}
        <Card title="Containers &amp; VMs" icon="network" span={12}>
          {#snippet extra()}
            <span class="muted num">↓ {rate(rx)} · ↑ {rate(tx)}</span>
            <button class="ghost sm" onclick={() => (virtOpen = false)}>Collapse</button>
          {/snippet}
          <p class="muted small vnote">Virtual interfaces Docker (and VMs) create. Their traffic also passes through the real adapter, so they're left out of the total above.</p>
          <table class="vt">
            <thead><tr><th>Interface</th><th>What it is</th><th>State</th><th>Address</th><th class="num">Now</th><th class="num">Since boot</th></tr></thead>
            <tbody>
              {#each virt as n (n.name)}
                <tr>
                  <td class="mono">{n.name}</td>
                  <td class="muted">{plumbing(n.name)}{#if owner(n.name)}<span class="who">{' · '}{owner(n.name)}</span>{/if}</td>
                  <td><span class="pill {n.link?.state === 'up' ? 'ok' : n.link?.state === 'down' ? 'plain' : 'plain'}">{n.link?.state ?? '—'}</span></td>
                  <td class="mono small">{n.addrs.find((a) => !/^fe[89ab]/i.test(a)) ?? '—'}</td>
                  <td class="num small">↓ {rate(n.rx_bps)} · ↑ {rate(n.tx_bps)}</td>
                  <td class="num small muted">{bytes(n.rx_total)} · {bytes(n.tx_total)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
          {#if hostNet.length}
            <p class="faint small vnote">Host network, so no interface here: <span class="mono">{hostNet.join(', ')}</span>. {hostNet.length === 1 ? 'Its' : 'Their'} traffic is counted on the real adapter.</p>
          {/if}
          {#if virt.some((n) => /^br-/.test(n.name) && n.link?.state === 'down')}
            <p class="faint small vnote">A Docker network bridge is "down" while no running container uses that network.</p>
          {/if}
        </Card>
      {/if}
    {/if}

    {#if idle.length}
      {#if !idleOpen}
        <button class="band" onclick={() => (idleOpen = true)} title="Show idle interfaces">
          <Icon name="chevron" size={14} />
          <span class="bname">Idle</span>
          <span class="pill plain">{idle.length}</span>
          <span class="names mono muted">{idle.map((n) => n.name).join('  ')}</span>
          <span class="faint">no address, no traffic</span>
        </button>
      {:else}
        <Card title="Idle interfaces" icon="network" span={12}>
          {#snippet extra()}
            <span class="muted">no address, no traffic</span>
            <button class="ghost sm" onclick={() => (idleOpen = false)}>Collapse</button>
          {/snippet}
          <div class="idle">
            {#each idle as n}
              <span class="pill plain" title={n.mac}>
                <span class="mono">{n.name}</span>
                {#if n.link}<span class="faint">{linkKind(n.link.kind)}{n.link.state !== 'unknown' ? ` · ${n.link.state}` : ''}{n.link.media ? ` · ${n.link.media}` : ''}</span>{/if}
              </span>
            {/each}
          </div>
        </Card>
      {/if}
    {/if}
  </div>
</div>

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 16px; }
  .seg { display: flex; background: var(--bg-2); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 3px 10px; border-radius: 6px; font-size: 12.5px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .seg.small button { padding: 2px 8px; font-size: 12px; }
  .rates { display: flex; gap: 24px; margin-bottom: 12px; color: var(--muted); }
  .rates strong { color: var(--text); margin-left: 6px; font-weight: 600; }
  .rates.small { margin-bottom: 8px; font-size: 13px; }
  .rates.small strong { margin-left: 0; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 2px; margin-right: 6px; }
  .dot.rx { background: var(--rx); }
  .dot.tx { background: var(--tx); }
  .ifbody { display: grid; grid-template-columns: minmax(0, 1.5fr) minmax(300px, 1fr); gap: 28px; align-items: start; }
  .ifchart { min-width: 0; }
  @media (max-width: 1100px) { .ifbody { grid-template-columns: 1fr; gap: 14px; } }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 6px 16px; margin: 0; font-size: 13px; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .bad { color: var(--bad); }
  .band {
    grid-column: span 12; display: flex; align-items: center; gap: 14px; text-align: left;
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
    padding: 10px 18px; font-size: 13px; color: var(--text); cursor: pointer; min-width: 0;
  }
  .band:hover { border-color: var(--border-strong); background: var(--surface); }
  .band :global(svg) { color: var(--muted); flex: none; }
  .bname { font-size: 14px; font-weight: 600; }
  .band .mac { margin-left: auto; }
  .band .names { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; word-spacing: 6px; }
  .idle { display: flex; flex-wrap: wrap; gap: 8px; }
  .vnote { margin: 0 0 10px; }
  .vnote + .vt, .vt + .vnote { margin-top: 10px; }
  .who { color: var(--text); }
  .vt { width: 100%; font-size: 13px; }
  .vt td, .vt th { padding: 6px 10px 6px 0; }
  .vt .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .small { font-size: 12.5px; }
  .idle .pill { display: inline-flex; gap: 8px; }
</style>
