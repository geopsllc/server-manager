<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import { ago, bytes, time } from '../lib/format';
  import FolderPicker from '../lib/FolderPicker.svelte';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { JobView } from '../lib/jobview.svelte';
  import type { Me, WgClientConfig, WgNewTunnel, WgOverview, WgPeer, WgTunnel, WgTunnelSettings } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<WgOverview | null>(null);
  let error = $state('');
  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);

  /** Lists show this many rows until expanded. */
  const FEW = 5;
  let expanded = $state<Record<string, boolean>>({});

  let editing = $state<{ iface: string; endpoint: string; port: number; dns: string; lan: string; pool_v4: string; pool_v6: string } | null>(null);
  let adding = $state<{ iface: string; name: string; full_tunnel: boolean } | null>(null);
  let importing = $state<{ iface: string; dir: string } | null>(null);
  let creating = $state<(Omit<WgNewTunnel, 'dns'> & { dns: string }) | null>(null);
  let shown = $state<WgClientConfig | null>(null);
  let rotating = $state<{ iface: string; clients: boolean } | null>(null);
  let copied = $state(false);

  const load = () =>
    api<WgOverview>('/wireguard')
      .then((o) => {
        ov = o;
        error = '';
      })
      .catch((e) => (error = e.message));

  /** Poll again now, at the rate that fits (after starting a job, so its output follows at once). */
  let kick = () => {};
  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    let alive = true;
    const tick = () => {
      clearTimeout(t);
      t = setTimeout(() => load().finally(() => alive && tick()), ov?.job?.running ? 1000 : 10000);
    };
    kick = tick;
    tick();
    return () => {
      alive = false;
      clearTimeout(t);
    };
  });

  const jv = new JobView();
  /** Install WireGuard: a job, shown in the pop-up. */
  async function install() {
    if (!confirm('Install WireGuard (wireguard-tools and iptables)?')) return;
    jv.starting();
    busy = 'install';
    try {
      await post('/wireguard/install');
    } catch (e) {
      jv.refused();
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
    await load();
    jv.started();
    kick();
  }

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 7000 : 4000);
  }

  async function run<T = { message?: string }>(key: string, path: string, body?: unknown, sure?: string): Promise<T | null> {
    if (sure && !confirm(sure)) return null;
    busy = key;
    try {
      const r = await post<T>(path, body);
      const m = (r as { message?: string }).message;
      if (m) flash('ok', m);
      return r;
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
      return null;
    } finally {
      busy = null;
      load();
    }
  }

  const focus = (el: HTMLElement) => el.focus();
  const list = (s: string) => s.split(/[\s,]+/).filter(Boolean);

  function action(t: WgTunnel, a: string) {
    const sure =
      a === 'down' ? `Stop ${t.name}?\n\nEvery client on it loses its connection${t.peers.length ? ` (${t.peers.length} client${t.peers.length === 1 ? '' : 's'})` : ''}. If you're reaching this page through ${t.name}, you'll be cut off too.` :
      a === 'restart' ? `Restart ${t.name}?\n\nClients drop for a moment and reconnect on their own.` : undefined;
    run('act:' + t.name, '/wireguard/action', { iface: t.name, action: a }, sure);
  }

  function edit(t: WgTunnel) {
    const s = t.settings;
    editing = { iface: t.name, endpoint: s.endpoint, port: s.port || t.listen_port || 51820, dns: s.dns.join(', '), lan: s.lan.join(', '), pool_v4: s.pool_v4, pool_v6: s.pool_v6 };
  }

  async function saveSettings() {
    if (!editing) return;
    const settings: WgTunnelSettings = { endpoint: editing.endpoint.trim(), port: Number(editing.port) || 0, dns: list(editing.dns), lan: list(editing.lan), pool_v4: editing.pool_v4.trim(), pool_v6: editing.pool_v6.trim() };
    if (await run('settings', '/wireguard/settings', { iface: editing.iface, settings })) editing = null;
  }

  async function addPeer() {
    if (!adding || !adding.name.trim()) return;
    const r = await run<WgClientConfig>('add', '/wireguard/peer/add', { iface: adding.iface, name: adding.name.trim(), full_tunnel: adding.full_tunnel });
    if (r) {
      flash('ok', `${r.name} added`);
      adding = null;
      show(r);
    }
  }

  function removePeer(t: WgTunnel, p: WgPeer) {
    run('rm:' + p.public_key, '/wireguard/peer/remove', { iface: t.name, public_key: p.public_key }, `Remove ${p.name ?? 'this client'} from ${t.name}?\n\nIt's disconnected right away and its key stops working${p.has_config ? '; its stored config is deleted' : ''}. This can't be undone; a new client gets new keys.`);
  }

  async function showConfig(t: WgTunnel, p: WgPeer) {
    const r = await run<WgClientConfig>('cfg:' + p.public_key, '/wireguard/peer/config', { iface: t.name, public_key: p.public_key });
    if (r) show(r);
  }

  function show(c: WgClientConfig) {
    shown = c;
    copied = false;
  }

  async function copy() {
    if (!shown) return;
    await navigator.clipboard.writeText(shown.config);
    copied = true;
  }

  function download() {
    if (!shown) return;
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([shown.config], { type: 'text/plain' }));
    a.download = `${shown.name.replace(/[^A-Za-z0-9_.-]+/g, '-') || 'client'}.conf`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }

  function rotatePeer(t: WgTunnel, p: WgPeer) {
    run<WgClientConfig>('rot:' + p.public_key, '/wireguard/peer/rotate', { iface: t.name, public_key: p.public_key }, `Give ${p.name ?? 'this client'} new keys?\n\nIts current config stops working right away; it connects again once the device has the new config, shown next.${p.has_config ? '' : '\n\nServer Manager has no config for it yet, so the new one routes everything through the tunnel.'}`).then((r) => r && show(r));
  }

  async function rotateServer(t: WgTunnel) {
    if (!rotating) return;
    const withConfig = t.peers.filter((p) => p.has_config).length;
    const missing = t.peers.length - withConfig;
    const sure = `Replace ${t.name}'s keys${rotating.clients ? ' and every client\'s' : ''}?\n\nEvery client disconnects right away and stays off until its device has the new config. The page marks each one until you open its config.${!rotating.clients && missing ? `\n\n${missing} client${missing === 1 ? ' has' : 's have'} no stored config and can't be updated: ${missing === 1 ? 'it' : 'they'} will need to be added again.` : ''}${rotating.clients && missing ? `\n\n${missing} client${missing === 1 ? ' has' : 's have'} no stored config; new ones are made that route everything through the tunnel.` : ''}\n\nIf you're connected through ${t.name} right now, you'll be cut off.`;
    if (await run('rotate', '/wireguard/rotate', { iface: t.name, clients: rotating.clients }, sure)) rotating = null;
  }

  async function doImport() {
    if (!importing || !importing.dir.trim()) return;
    if (await run('import', '/wireguard/import', { iface: importing.iface, dir: importing.dir.trim() })) importing = null;
  }

  function startCreate() {
    const n = ov!.new_tunnel;
    creating = { ...n, dns: n.dns.join(', ') };
  }

  async function create() {
    if (!creating) return;
    const spec: WgNewTunnel = { ...creating, port: Number(creating.port) || 0, dns: list(creating.dns) };
    if (await run('create', '/wireguard/create', spec, `Create ${spec.name} on port ${spec.port}/udp?\n\nIt gets new keys, turns on forwarding while it's up${spec.nat_v4 ? ` and masquerades its IPv4 clients out of ${spec.out_iface}` : ''}, starts now and at boot. Nothing else on the system changes; open ${spec.port}/udp in your firewall yourself.`)) creating = null;
  }

  const online = (p: WgPeer) => p.handshake > 0 && Date.now() / 1000 - p.handshake < 180;
  const v4 = (p: WgPeer) => p.allowed_ips.filter((a) => !a.includes(':'));
  const v6 = (p: WgPeer) => p.allowed_ips.filter((a) => a.includes(':'));
  const host = (a: string) => (a.endsWith('/32') || a.endsWith('/128') ? a.slice(0, a.lastIndexOf('/')) : a);
  const fresh = (p: WgPeer) => (online(p) ? 'live' : p.handshake && Date.now() / 1000 - p.handshake < 86400 ? 'recent' : p.handshake ? 'stale' : 'never');
  const initial = (p: WgPeer) => (p.name ?? '?').trim().slice(0, 1).toUpperCase() || '?';
  /** Busiest client's traffic, for the share bars. */
  const peak = (t: WgTunnel) => Math.max(1, ...t.peers.map((p) => p.rx + p.tx));
  let upTunnels = $derived((ov?.tunnels ?? []).filter((t) => t.up).length);
  let rxAll = $derived((ov?.tunnels ?? []).reduce((n, t) => n + t.peers.reduce((m, p) => m + p.rx, 0), 0));
  let txAll = $derived((ov?.tunnels ?? []).reduce((n, t) => n + t.peers.reduce((m, p) => m + p.tx, 0), 0));
  let clients = $derived((ov?.tunnels ?? []).reduce((n, t) => n + t.peers.length, 0));
  let connected = $derived((ov?.tunnels ?? []).reduce((n, t) => n + t.peers.filter(online).length, 0));
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>WireGuard</h1>
      <p>
        {#if !ov}VPN tunnels and their clients{:else if !ov.installed}Not installed{:else}{ov.tunnels.length} tunnel{ov.tunnels.length === 1 ? '' : 's'} · {clients} client{clients === 1 ? '' : 's'}, {connected} connected{/if}
      </p>
    </div>
    <div class="head-right">
      {#if ov?.job && jv.chip(ov.job)}<JobChip job={ov.job} onclick={() => jv.show()} />{/if}
      {#if ov?.installed && admin && !creating}
        <button onclick={startCreate}>+ New tunnel</button>
      {/if}
    </div>
  </div>

  {#if error && ov}<p class="err small">Couldn't refresh: {error}</p>{/if}
  {#if error && !ov}
    <p class="err">{error}</p>
  {:else if !ov}
    <p class="muted">Loading…</p>
  {:else}

    {#if !ov.installed}
      <section class="panel intro">
        <div>
          <strong>WireGuard isn't installed</strong>
          <p class="muted small">Installs wireguard-tools (wg, wg-quick) and iptables from the Ubuntu archive. The WireGuard module is already part of the kernel. Then create a tunnel here, or this page picks up any you set up in /etc/wireguard.</p>
        </div>
        {#if admin}<button class="primary" disabled={!!busy || !!ov.job?.running} onclick={install}>Install WireGuard</button>{/if}
      </section>
    {/if}

    {#if creating}
      <section class="panel editor">
        <header><strong>New tunnel</strong><span class="faint small">Peers are added from this page afterwards.</span></header>
        <div class="grid">
          <label>Name<input class="mono" bind:value={creating.name} placeholder="wg0" /></label>
          <label>Port (UDP)<input type="number" min="1024" max="65535" bind:value={creating.port} /></label>
          <label>Server address, IPv4<input class="mono" bind:value={creating.address_v4} placeholder="10.8.0.1/24" /><span class="hint">The server's own address in the clients' network.</span></label>
          <label>Server address, IPv6<input class="mono" bind:value={creating.address_v6} placeholder="2001:db8:1:2::1/64" /><span class="hint">Optional. From a prefix routed to this server; clients get real IPv6 addresses from it.</span></label>
          <label>Clients connect to<input class="mono" bind:value={creating.endpoint} placeholder="vpn.example.com" /><span class="hint">This server's public name or address, without the port.</span></label>
          <label>DNS for clients<input class="mono" bind:value={creating.dns} placeholder="1.1.1.1, 2606:4700:4700::1111" /><span class="hint">Optional, comma separated.</span></label>
          <label class="check"><input type="checkbox" bind:checked={creating.nat_v4} /> Masquerade IPv4 clients (NAT) out of <input class="mono iface" bind:value={creating.out_iface} disabled={!creating.nat_v4} /></label>
        </div>
        <div class="actions">
          <button class="ghost" onclick={() => (creating = null)}>Cancel</button>
          <button class="primary" disabled={!!busy || !creating.name.trim() || !creating.address_v4.trim()} onclick={create}>Create and start</button>
        </div>
      </section>
    {/if}

    {#if ov.installed && !ov.tunnels.length && !creating}
      <p class="muted empty">No tunnels yet. Create one, or put a config in /etc/wireguard and it shows up here.</p>
    {/if}

    {#if ov.tunnels.length}
      <section class="tiles">
        <div class="tile" style:--c="var(--ok)">
          <span class="lbl">Tunnels up</span>
          <strong class="num">{upTunnels}<small>/ {ov.tunnels.length}</small></strong>
          <span class="faint small">{ov.tunnels.filter((t) => t.enabled).length} start at boot</span>
        </div>
        <div class="tile" style:--c="var(--accent)">
          <span class="lbl">Connected</span>
          <strong class="num">{connected}<small>/ {clients}</small></strong>
          <span class="faint small">handshake in the last 3 min</span>
        </div>
        <div class="tile" style:--c="var(--rx)">
          <span class="lbl">↓ From clients</span>
          <strong class="num">{bytes(rxAll)}</strong>
          <span class="faint small">received since the tunnel started</span>
        </div>
        <div class="tile" style:--c="var(--tx)">
          <span class="lbl">↑ To clients</span>
          <strong class="num">{bytes(txAll)}</strong>
          <span class="faint small">sent since the tunnel started</span>
        </div>
      </section>
    {/if}

    {#each ov.tunnels as t (t.name)}
      {@const key = 'peers:' + t.name}
      {@const peers = expanded[key] ? t.peers : t.peers.slice(0, FEW)}
      <section class="block tunnel" class:down={!t.up}>
        <div class="thead">
          <div class="title">
            <span class="status" class:up={t.up}></span>
            <h2 class="mono" title={`Public key ${t.public_key}`}>{t.name}</h2>
            <span class="pill {t.up ? 'ok' : 'bad'}">{t.up ? 'up' : 'down'}</span>
            <span class="pill plain" title={t.enabled ? 'wg-quick@' + t.name + ' is enabled' : 'Not started at boot'}>{t.enabled ? 'starts at boot' : 'manual start'}</span>
          </div>
          {#if admin}
            <div class="btns">
              {#if t.up}
                <button class="sm ghost" disabled={!!busy} onclick={() => action(t, 'restart')}>Restart</button>
                <button class="sm ghost danger" disabled={!!busy} onclick={() => action(t, 'down')}>Stop</button>
              {:else}
                <button class="sm" disabled={!!busy} onclick={() => action(t, 'up')}>Start</button>
              {/if}
              <button class="sm ghost" disabled={!!busy} onclick={() => action(t, t.enabled ? 'disable' : 'enable')}>{t.enabled ? "Don't start at boot" : 'Start at boot'}</button>
              <button class="sm ghost" disabled={!!busy} class:on={editing?.iface === t.name} onclick={() => (editing?.iface === t.name ? (editing = null) : edit(t))}>Settings</button>
              <button class="sm ghost" disabled={!!busy} class:on={rotating?.iface === t.name} onclick={() => (rotating = rotating?.iface === t.name ? null : { iface: t.name, clients: true })}>New keys</button>
            </div>
          {/if}
        </div>

        <div class="facts">
          <span class="chip" style:--c="var(--accent)" title="Clients connect to this address and port"><span class="k">Endpoint</span><span class="mono">{t.settings.endpoint ? `${t.settings.endpoint}:${t.listen_port ?? '?'}` : `not set · ${t.listen_port ?? '—'}/udp`}</span></span>
          {#if t.settings.pool_v4}<span class="chip" style:--c="var(--accent)"><span class="k">IPv4</span><span class="mono">{t.settings.pool_v4}</span><span class="tag">{t.nat_v4 ? 'NAT' : 'routed'}</span></span>{/if}
          {#if t.settings.pool_v6}<span class="chip" style:--c="var(--accent-2)"><span class="k">IPv6</span><span class="mono">{t.settings.pool_v6}</span><span class="tag">{t.nat_v6 ? 'NAT' : 'routed'}</span></span>{/if}
          {#if t.settings.dns.length}<span class="chip" style:--c="var(--ok)"><span class="k">DNS</span><span class="mono">{t.settings.dns.join(', ')}</span></span>{/if}
          {#if t.addresses.length}<span class="chip" style:--c="var(--faint)" title="The server's own addresses on this tunnel"><span class="k">Server</span><span class="mono">{t.addresses.join(', ')}</span></span>{/if}
        </div>

        {#each t.warnings as w}<div class="warning small"><span class="pill warn">Warning</span>{w}</div>{/each}
        {#if t.v4_only_configs > 0}
          <div class="warning info small">
            <span class="pill accent">IPv6</span>
            <span class="grow">{t.v4_only_configs} stored client config{t.v4_only_configs === 1 ? ' has' : 's have'} only IPv4 although {t.name} has IPv6.</span>
            {#if admin}<button class="sm" disabled={!!busy} onclick={() => run('v6', '/wireguard/add-v6', { iface: t.name }, `Add IPv6 to ${t.v4_only_configs} client config${t.v4_only_configs === 1 ? '' : 's'}?\n\nEach gets the IPv6 address the server already routes to it, or the one matching its IPv4 address's last octet (…::13 for .13). Full-tunnel clients also send their IPv6 traffic through the tunnel. The devices keep working with their old configs until you give them the new ones.`)}>Add IPv6</button>{/if}
          </div>
        {/if}
        {#if t.peers.some((p) => p.config_changed)}
          {@const n = t.peers.filter((p) => p.config_changed).length}
          <div class="warning info small"><span class="pill accent">New configs</span>{n} client{n === 1 ? ' has' : 's have'} a new config the device doesn't have yet. Open each one's Config to scan or download it.</div>
        {/if}

        {#if rotating?.iface === t.name}
          <div class="panel inline">
            <span class="small grow">A new key for the server{rotating.clients ? ', and new private and preshared keys for every client' : ''}. Stored client configs are updated to match; each device then needs its new config.</span>
            <label class="toggle"><input type="checkbox" bind:checked={rotating.clients} /> every client too</label>
            <button class="ghost sm" onclick={() => (rotating = null)}>Cancel</button>
            <button class="primary sm" disabled={!!busy} onclick={() => rotateServer(t)}>Replace keys</button>
          </div>
        {/if}

        {#if editing?.iface === t.name}
          <div class="panel editor">
            <div class="grid">
              <label>Clients connect to<input class="mono" bind:value={editing.endpoint} placeholder="vpn.example.com" /><span class="hint">Public name or address, without the port. Goes into new client configs.</span></label>
              <label>Port (UDP)<input type="number" min="1024" max="65535" bind:value={editing.port} /><span class="hint">Changing it applies right away; existing clients need the new port.</span></label>
              <label>DNS for clients<input class="mono" bind:value={editing.dns} placeholder="1.1.1.1" /><span class="hint">Comma separated; empty: none.</span></label>
              <label>LAN for split-tunnel clients<input class="mono" bind:value={editing.lan} placeholder="192.168.1.0/24" /><span class="hint">Networks split-tunnel clients reach through the tunnel, besides the tunnel itself.</span></label>
              <label>IPv4 pool<input class="mono" bind:value={editing.pool_v4} placeholder="10.8.0.0/24" /><span class="hint">Where new clients' addresses come from.</span></label>
              <label>IPv6 pool<input class="mono" bind:value={editing.pool_v6} placeholder="2001:db8:1:2::/64" /><span class="hint">Optional. New clients get the same host number as in IPv4.</span></label>
            </div>
            <div class="actions">
              <button class="ghost" onclick={() => (editing = null)}>Cancel</button>
              <button class="primary" disabled={!!busy} onclick={saveSettings}>Save</button>
            </div>
          </div>
        {/if}

        <div class="block-head">
          <h3>Clients <span class="faint">{t.peers.length}</span></h3>
          <span class="filters">
            {#if admin}
              <button class="sm ghost" onclick={() => (importing = importing?.iface === t.name ? null : { iface: t.name, dir: '' })} title="Pick up client configs made by hand, so they can be shown again">Import configs</button>
              <button class="sm" onclick={() => (adding = adding?.iface === t.name ? null : { iface: t.name, name: '', full_tunnel: true })}>+ Add client</button>
            {/if}
            {#if t.peers.length > FEW}
              <button class="ghost sm" onclick={() => (expanded[key] = !expanded[key])}>{expanded[key] ? 'Show fewer' : `Show all ${t.peers.length}`}</button>
            {/if}
          </span>
        </div>

        {#if adding?.iface === t.name}
          <div class="panel inline">
            <input class="name" use:focus placeholder="Name, like phone or laptop" bind:value={adding.name} onkeydown={(e) => e.key === 'Enter' && addPeer()} />
            <span class="seg">
              <button class:on={adding.full_tunnel} onclick={() => (adding!.full_tunnel = true)} title="All the client's traffic goes through this server">Everything</button>
              <button class:on={!adding.full_tunnel} onclick={() => (adding!.full_tunnel = false)} title="Only the tunnel and LAN networks go through this server">Just the VPN{t.settings.lan.length ? ' and LAN' : ''}</button>
            </span>
            <span class="faint small grow">New keys and the next free address{t.settings.pool_v6 ? 'es' : ''}; you get its config and QR code.</span>
            <button class="ghost sm" onclick={() => (adding = null)}>Cancel</button>
            <button class="primary sm" disabled={!!busy || !adding.name.trim()} onclick={addPeer}>Add</button>
          </div>
        {/if}

        {#if importing?.iface === t.name}
          <div class="panel inline">
            <span class="small">Folder with client configs</span>
            <span class="grow"><FolderPicker bind:value={importing.dir} placeholder="/home/you/wireguard" /></span>
            <button class="ghost sm" onclick={() => (importing = null)}>Cancel</button>
            <button class="primary sm" disabled={!!busy || !importing.dir.trim()} onclick={doImport}>Import</button>
          </div>
          <p class="faint small note">Every .conf in the folder whose key belongs to one of {t.name}'s clients is copied into /etc/wireguard/server-manager (root only), named after the file. The originals stay where they are; delete them yourself once imported.</p>
        {/if}

        {#if t.peers.length}
          <div class="panel scroll">
            <table>
              <colgroup><col class="c-client" /><col /><col /><col /><col /><col /><col class="c-act" /></colgroup>
              <thead><tr><th>Client</th><th>Addresses</th><th>Last handshake</th><th>From</th><th class="r" title="Received from the client / sent to it, since the tunnel started">Traffic</th><th>Routes</th><th></th></tr></thead>
              <tbody>
                {#each peers as p (p.public_key)}
                  <tr class:live={online(p)}>
                    <td class="nowrap who">
                      <span class="av" class:on={online(p)} title={online(p) ? 'Connected' : 'Not connected'}>{initial(p)}</span>
                      {#if p.name}<strong title={`Public key ${p.public_key}`}>{p.name}</strong>{:else}<span class="muted" title={`Public key ${p.public_key}`}>unnamed</span>{/if}
                      {#if p.config_changed}<span class="pill accent new" title="Its config changed; the device still has the old one">new config</span>{/if}
                    </td>
                    <td class="mono small addrs">
                      {#each v4(p) as a}<div>{host(a)}</div>{/each}
                      {#each v6(p) as a}<div class="v6">{host(a)}</div>{/each}
                    </td>
                    <td class="small nowrap hs {fresh(p)}">{#if p.handshake}<span title={time(p.handshake * 1000)}>{ago(p.handshake * 1000)}</span>{:else}never{/if}</td>
                    <td class="mono small nowrap">{p.endpoint ?? '—'}</td>
                    <td class="r small nowrap num xfer">
                      {#if p.rx || p.tx}
                        <span class="rx" title="Received from the client">↓ {bytes(p.rx)}</span><span class="tx" title="Sent to the client">↑ {bytes(p.tx)}</span>
                        <span class="share" title="Share of the busiest client's traffic"><i class="rxb" style:width="{(p.rx / peak(t)) * 100}%"></i><i class="txb" style:width="{(p.tx / peak(t)) * 100}%"></i></span>
                      {:else}<span class="faint">—</span>{/if}
                    </td>
                    <td class="small nowrap">{#if p.full_tunnel === true}<span class="route all">everything</span>{:else if p.full_tunnel === false}<span class="route vpn">VPN only</span>{:else}<span class="faint" title="Server Manager doesn't have this client's config">?</span>{/if}</td>
                    <td class="r nowrap">
                      {#if admin}
                        {#if p.has_config}<button class="sm ghost" class:hot={p.config_changed} disabled={!!busy} onclick={() => showConfig(t, p)}>Config</button>{/if}
                        <button class="sm ghost" disabled={!!busy} title="New private and preshared keys; the old config stops working" onclick={() => rotatePeer(t, p)}>New keys</button>
                        <button class="sm ghost danger" disabled={!!busy} onclick={() => removePeer(t, p)}>Remove</button>
                      {/if}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="muted small empty">No clients yet.</p>
        {/if}
      </section>
    {/each}
  {/if}
</div>

{#if shown}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && (shown = null)}>
    <div class="dialog" role="dialog" aria-label="Client config">
      <header>
        <strong>{shown.name}</strong>
        <button class="ghost sm" onclick={() => (shown = null)}>Close</button>
      </header>
      <div class="cfg">
        <div class="qr">{@html shown.qr_svg}</div>
        <div class="txt">
          <pre class="mono">{shown.config}</pre>
          <p class="faint small">Scan the code in the WireGuard app, or import the file. It holds the client's private key: anyone with it can connect as this client.</p>
          <div class="actions">
            <button class="sm" onclick={copy}>{copied ? 'Copied' : 'Copy'}</button>
            <button class="sm primary" onclick={download}>Download .conf</button>
          </div>
        </div>
      </div>
    </div>
  </div>
{/if}

{#if jv.open}
  <JobPopup job={jv.shown(ov?.job)} title="WireGuard" onclose={() => jv.close(ov?.job)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .head-right { display: flex; align-items: center; gap: 10px; }
  .err { color: var(--bad); }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .r { text-align: right; }
  .grow { flex: 1; min-width: 0; }
  .empty { padding: 10px 0; }
  .note { margin: -4px 0 10px; }

  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .scroll { overflow-x: auto; }
  .scroll table { width: 100%; }
  /* Columns size to their content; the client name takes what's left. */
  .scroll th, .scroll td { white-space: nowrap; }
  .c-client { width: 100%; }
  .c-act { width: 1%; }
  .scroll td:last-child { padding-right: 6px; }
  .scroll td:last-child button { padding: 3px 7px; }
  .panel td { padding: 7px 10px; font-size: 13px; vertical-align: middle; }
  .panel th { padding-left: 10px; padding-right: 10px; white-space: nowrap; }

  .intro { display: flex; align-items: center; gap: 20px; padding: 16px 18px; margin-bottom: 18px; }
  .intro p { margin: 4px 0 0; max-width: 720px; }
  .intro button { flex: none; margin-left: auto; }


  .block { margin-bottom: 28px; }
  .tunnel { padding: 0 16px 14px; border-radius: var(--radius); border: 1px solid var(--border); background: linear-gradient(180deg, color-mix(in srgb, var(--accent) 7%, var(--surface)) 0, var(--bg-2) 92px); box-shadow: inset 0 1px 0 color-mix(in srgb, var(--accent) 18%, transparent); }
  .tunnel.down { background: linear-gradient(180deg, color-mix(in srgb, var(--bad) 6%, var(--surface)) 0, var(--bg-2) 92px); box-shadow: inset 0 1px 0 color-mix(in srgb, var(--bad) 18%, transparent); }
  .tunnel .thead { padding-top: 14px; }
  .status { width: 10px; height: 10px; border-radius: 50%; background: var(--bad); box-shadow: 0 0 0 3px var(--bad-dim); }
  .status.up { background: var(--ok); box-shadow: 0 0 0 3px var(--ok-dim), 0 0 12px color-mix(in srgb, var(--ok) 60%, transparent); }

  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 10px; margin-bottom: 18px; }
  .tile { position: relative; overflow: hidden; display: flex; flex-direction: column; gap: 2px; padding: 12px 14px 12px 16px; border-radius: var(--radius); background: linear-gradient(135deg, color-mix(in srgb, var(--c) 12%, var(--surface)), var(--surface) 70%); border: 1px solid color-mix(in srgb, var(--c) 28%, var(--border)); }
  .tile::before { content: ''; position: absolute; left: 0; top: 0; bottom: 0; width: 3px; background: var(--c); }
  .tile .lbl { color: var(--c); font-size: 12px; font-weight: 600; letter-spacing: 0.02em; }
  .tile strong { font-size: 24px; font-weight: 600; letter-spacing: -0.02em; }
  .tile strong small { font-size: 14px; color: var(--faint); font-weight: 500; margin-left: 4px; }

  .chip { display: inline-flex; align-items: center; gap: 7px; padding: 3px 4px 3px 10px; border-radius: 7px; font-size: 12.5px; background: color-mix(in srgb, var(--c) 9%, transparent); border: 1px solid color-mix(in srgb, var(--c) 24%, transparent); }
  .chip .k { color: var(--c); font-size: 11px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; }
  .chip .mono:last-child { padding-right: 6px; }
  .chip .tag { background: color-mix(in srgb, var(--c) 22%, transparent); color: var(--c); }

  .who strong { vertical-align: middle; }
  .av { display: inline-grid; place-items: center; width: 24px; height: 24px; margin-right: 9px; border-radius: 50%; font-size: 11.5px; font-weight: 700; vertical-align: middle; color: var(--faint); background: var(--surface-2); }
  .av.on { color: #0e1a14; background: var(--ok); box-shadow: 0 0 0 3px var(--ok-dim), 0 0 10px color-mix(in srgb, var(--ok) 45%, transparent); }
  tr.live td { background: color-mix(in srgb, var(--ok) 3.5%, transparent); }
  .v6 { color: color-mix(in srgb, var(--accent-2) 80%, var(--muted)); }
  .hs.live { color: var(--ok); font-weight: 600; }
  .hs.recent { color: var(--muted); }
  .hs.stale { color: var(--warn); }
  .hs.never { color: var(--faint); }
  .xfer .rx { color: var(--rx); }
  .xfer .tx { color: var(--tx); margin-left: 10px; }
  .share { display: flex; height: 3px; margin-top: 5px; border-radius: 2px; background: var(--surface-2); overflow: hidden; }
  .share i { display: block; height: 100%; }
  .share .rxb { background: var(--rx); }
  .share .txb { background: var(--tx); }
  .route { display: inline-block; font-size: 11.5px; padding: 2px 8px; border-radius: 999px; }
  .route.all { color: var(--accent); background: var(--accent-dim); }
  .route.vpn { color: var(--accent-2); background: color-mix(in srgb, var(--accent-2) 14%, transparent); }
  .thead { display: flex; align-items: center; justify-content: space-between; gap: 16px; margin-bottom: 8px; flex-wrap: wrap; }
  .title { display: flex; align-items: center; gap: 8px; }
  .title .pill + .pill { margin-left: 0; }
  h2 { margin: 0 4px 0 0; font-size: 17px; }
  h3 { margin: 0; font-size: 14px; }
  .btns { display: flex; gap: 4px; flex-wrap: wrap; }
  .btns button.on { background: var(--accent-dim); color: var(--accent); }
  .facts { display: flex; flex-wrap: wrap; gap: 8px; font-size: 13px; margin-bottom: 12px; }
  .facts .tag { font-size: 10.5px; font-weight: 600; padding: 1px 6px; border-radius: 5px; }
  .warning { display: flex; align-items: center; gap: 10px; padding: 7px 12px; margin-bottom: 8px; border-radius: var(--radius-sm); background: color-mix(in srgb, var(--warn) 7%, transparent); border: 1px solid color-mix(in srgb, var(--warn) 25%, transparent); }
  .warning .pill { flex: none; }
  .warning.info { background: color-mix(in srgb, var(--accent) 6%, transparent); border-color: color-mix(in srgb, var(--accent) 22%, transparent); }
  .warning button { flex: none; }
  .toggle { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; color: var(--muted); cursor: pointer; white-space: nowrap; }
  .toggle input { accent-color: var(--accent); padding: 0; }
  .new { font-size: 11px; padding: 1px 7px; margin-left: 6px; }
  button.hot { color: var(--accent); }

  .block-head { display: flex; justify-content: space-between; align-items: center; gap: 16px; margin: 14px 0 8px; }
  .filters { display: inline-flex; align-items: center; gap: 8px; }

  .editor { padding: 14px 16px; margin-bottom: 14px; }
  .editor header { display: flex; align-items: baseline; gap: 12px; margin-bottom: 12px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 12px 18px; }
  .grid label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  .grid label.check { flex-direction: row; align-items: center; gap: 8px; grid-column: 1 / -1; color: var(--text); }
  .grid input { padding: 6px 10px; }
  .grid input[type='checkbox'] { accent-color: var(--accent); padding: 0; }
  .grid .iface { width: 120px; }
  .hint { color: var(--faint); font-size: 11.5px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }

  .inline { display: flex; align-items: center; gap: 10px; padding: 10px 12px; margin-bottom: 10px; }
  .inline .name { width: 240px; padding: 6px 10px; }
  .seg { flex: none; white-space: nowrap; display: inline-flex; border: 1px solid var(--border-strong); border-radius: var(--radius-sm); overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: transparent; color: var(--muted); padding: 5px 11px; font-size: 12.5px; }
  .seg button + button { border-left: 1px solid var(--border-strong); }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }

  .addrs div { line-height: 1.45; }

  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 40; }
  .dialog { width: min(820px, calc(100vw - 32px)); max-height: calc(100vh - 48px); overflow: auto; background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 18px 20px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); }
  .dialog header { display: flex; align-items: center; justify-content: space-between; margin-bottom: 14px; font-size: 15px; }
  .cfg { display: flex; gap: 20px; align-items: flex-start; flex-wrap: wrap; }
  .qr { flex: none; width: 280px; height: 280px; background: #fff; border-radius: 10px; padding: 12px; }
  .qr :global(svg) { width: 100%; height: 100%; display: block; }
  .txt { flex: 1; min-width: 300px; }
  pre { margin: 0 0 10px; padding: 12px 14px; background: var(--bg-2); border: 1px solid var(--border); border-radius: var(--radius-sm); font-size: 12px; line-height: 1.55; white-space: pre-wrap; word-break: break-all; }
  .txt .actions { justify-content: flex-start; margin-top: 8px; }

  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
