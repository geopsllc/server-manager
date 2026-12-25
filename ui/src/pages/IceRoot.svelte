<script lang="ts">
  /** Heartwood (IceRoot) nodes on this server: live status, and root-control's
   * commands (the account's own clone in ~/root-control), asked as dialogs and run
   * as jobs under the node's account; root-control itself is installed and updated here. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import VersionPill from '../lib/VersionPill.svelte';
  import IceAction, { type IceKind, type IceTarget } from '../lib/IceAction.svelte';
  import IceJobCard from '../lib/IceJob.svelte';
  import IceLogs from '../lib/IceLogs.svelte';
  import IceTbwCards from '../lib/IceTbw.svelte';
  import IceTbwDialog from '../lib/IceTbwDialog.svelte';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { JobView } from '../lib/jobview.svelte';
  import { bytes, duration } from '../lib/format';
  import type { IceJob, IceNode, IceOverview, IceTbw, IceTbwSettings, IceVersion, Me } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<IceOverview | null>(null);
  let err = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let nowS = $state(Math.floor(Date.now() / 1000));
  let dlg = $state<{ kind: IceKind; node: IceTarget | null; service?: 'start' | 'stop' | 'restart' } | null>(null);
  let logsFor = $state<{ user: string; network: string } | null>(null);
  let tbwDlg = $state<{ kind: 'install' | 'settings' | 'phrase'; user: string; network: string; validator?: string; settings?: IceTbwSettings | null } | null>(null);
  /** The job pop-up: whose job, and whether its start is still on the way (then an older
   * finished job of that node isn't shown in its place). */
  let jobFor = $state<{ user: string; network: string; pending: boolean } | null>(null);
  let shownJob = $derived(jobFor && !jobFor.pending ? ov?.jobs.find((j) => key(j) === key(jobFor!)) : undefined);

  /** When the last answer came. After a pause (a hidden tab, no connection) what's shown is old. */
  let gotS = $state(0);
  let old = $derived(nowS - gotS > 15);

  const load = () =>
    api<IceOverview>('/iceroot')
      .then((o) => {
        ov = o;
        gotS = nowS = Math.floor(Date.now() / 1000);
        err = '';
      })
      .catch((e) => (err = e instanceof ApiError ? e.message : String(e)));

  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    const tick = () => {
      t = setTimeout(
        () => {
          nowS = Math.floor(Date.now() / 1000);
          if (document.visibilityState === 'visible') load().finally(tick);
          else tick();
        },
        ov?.job?.running || ov?.jobs.some((j) => j.running) ? 1200 : 3000,
      );
    };
    tick();
    const wake = () => {
      nowS = Math.floor(Date.now() / 1000);
      if (document.visibilityState === 'visible') load();
    };
    document.addEventListener('visibilitychange', wake);
    return () => {
      clearTimeout(t);
      document.removeEventListener('visibilitychange', wake);
    };
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 8000 : 4000);
  }

  const key = (n: { user: string; network: string }) => `${n.user}/${n.network}`;
  const jobOf = (n: IceNode): IceJob | undefined => ov?.jobs.find((j) => key(j) === key(n));
  /** A job runs, or there's no root-control to run one: the tool's buttons wait. */
  const busy = (n: IceNode) => !!jobOf(n)?.running || !n.tool;
  /** Jobs for an account and network with no node yet (an install). */
  let looseJobs = $derived(ov ? ov.jobs.filter((j) => !ov!.nodes.some((n) => key(n) === key(j))) : []);
  const tbwOf = (n: IceNode) => (ov?.tbw ?? []).filter((t) => t.user === n.user && (!t.status || t.status.validator.network === n.network));
  /** The network a root-tbw's jobs run under (its own, else the first). */
  const tbwNet = (t: IceTbw) => t.status?.validator.network || ov?.networks[0] || 'testnet';
  const tbwBusy = (t: IceTbw) => !!ov?.jobs.some((j) => j.user === t.user && j.running);
  /** root-tbw on an account with no node here (a separate payout host). */
  let looseTbw = $derived(ov ? (ov.tbw ?? []).filter((t) => !ov!.nodes.some((n) => tbwOf(n).includes(t))) : []);
  const target = (n: IceNode): IceTarget => ({ user: n.user, network: n.network, address: n.address, relay: relayRole(n), p2p_port: n.p2p_port, firewall: n.firewall, heartwood: n.updates?.heartwood, signing_record: n.signing_record, safe_restart: n.safe_restart });
  const hasUpdate = (n: IceNode) => n.updates?.tool.state === 'update' || n.updates?.heartwood.state === 'update';
  function open(kind: IceKind, n: IceNode | null, service?: 'start' | 'stop' | 'restart') {
    dlg = { kind, node: n ? target(n) : null, service };
  }

  /** Commands with nothing to ask: straight to a job. */
  const quick = (n: IceNode, args: string[]) => runJob(n.user, n.network, args);
  async function runJob(user: string, network: string, args: string[]) {
    jobFor = { user, network, pending: true };
    try {
      await post('/iceroot/job', { user, network, args });
    } catch (e) {
      jobFor = null;
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
    await load();
    if (jobFor?.pending) jobFor = { ...jobFor, pending: false };
  }

  /** A dialog started a job: show it. */
  async function started(user: string, network: string) {
    jobFor = { user, network, pending: true };
    await load();
    if (jobFor?.pending) jobFor = { ...jobFor, pending: false };
  }

  /** Installing the tools the node tool needs (a software job). */
  const tv = new JobView();
  async function installTools() {
    tv.starting();
    try {
      await post('/iceroot/tools');
    } catch (e) {
      tv.refused();
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
    await load();
    tv.started();
  }

  const fw: Record<string, { cls: string; text: string }> = {
    open: { cls: 'ok', text: 'open in ufw' },
    closed: { cls: 'warn', text: 'closed in ufw' },
    inactive: { cls: '', text: 'ufw off' },
    none: { cls: '', text: 'no ufw' },
  };

  // ---- display helpers ----
  const unitOf = (n: IceNode, role: string) => n.units.find((u) => u.role === role);
  const unitCls = (a: string | undefined) => (a === 'active' ? 'ok' : a === 'failed' ? 'bad' : a === 'activating' || a === 'deactivating' || a === 'reloading' ? 'warn' : '');
  const since = (t: number) => (t > 0 ? duration(Math.max(0, nowS - t)) : '');
  const num = (v: number) => v.toLocaleString();
  /** Base units (1e-18) to ROOT, grouped, at most 2 decimals. */
  function root(base: string): string {
    const s = (base || '0').replace(/^0+/, '') || '0';
    const whole = s.length > 18 ? s.slice(0, -18) : '0';
    const frac = s.padStart(19, '0').slice(-18).slice(0, 2).replace(/0+$/, '');
    return BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  function blockAge(n: IceNode): string {
    if (!n.chain?.block_time) return '—';
    const a = nowS - n.chain.block_time;
    return a < 0 ? 'in the future' : a < 90 ? `${a}s ago` : `${duration(a)} ago`;
  }
  const blockAgeCls = (n: IceNode) => {
    if (!n.chain?.block_time) return '';
    const a = nowS - n.chain.block_time;
    return a > 600 ? 'bad' : a > 120 ? 'warn' : 'ok';
  };
  const lag = (n: IceNode) => (n.chain ? Math.max(0, n.chain.height - n.chain.finalized) : 0);
  const diskPct = (n: IceNode) => (n.disk_total ? Math.round(((n.disk_total - n.disk_free) / n.disk_total) * 100) : 0);
  const doctorCls = (c: number) => (c === 0 ? 'ok' : c === 1 ? 'warn' : 'bad');
  const doctorText = (c: number) => (c === 0 ? 'No warnings' : c === 1 ? 'Warnings' : 'Failures');
  /** The check id of a "WARN  host.resources  advice" line. */
  const warnId = (l: string) => (l.startsWith('WARN') ? (l.split(/\s+/)[1] ?? '') : '');
  const relayRole = (n: IceNode) => n.node_key || !!unitOf(n, 'relay');
  const forgerRole = (n: IceNode) => n.forger_config || !!unitOf(n, 'forger');
  const forgerUnit = (n: IceNode) => unitOf(n, 'forger');
  const shortKey = (k: string) => (k.length > 20 ? `${k.slice(0, 10)}…${k.slice(-8)}` : k);

  function health(n: IceNode): { cls: string; text: string } {
    const updating = { cls: 'accent', text: 'Updating…' };
    if (old) return updating;
    const r = unitOf(n, 'relay');
    if (relayRole(n)) {
      if (r?.active === 'failed') return { cls: 'bad', text: 'Relay failed' };
      if (r && r.active !== 'active') return { cls: 'bad', text: 'Relay stopped' };
      if (!n.chain) return { cls: 'bad', text: 'Node API not answering' };
      if (!n.chain.genesis_ok) return { cls: 'bad', text: 'Wrong chain' };
      if (n.chain.unknown_activation?.upgrade_required) return { cls: 'bad', text: 'Update required' };
      if (!n.chain.synced) return { cls: 'warn', text: 'Syncing' };
    }
    const f = forgerUnit(n);
    if (forgerRole(n) && f && f.active !== 'active') return { cls: 'bad', text: 'Forger stopped' };
    const docOld = n.updating.includes('doctor');
    if (n.doctor && !docOld && n.doctor.code >= 2) return { cls: 'bad', text: 'Doctor reports failures' };
    if (n.validator?.jailed) return { cls: 'bad', text: 'Validator jailed' };
    const tb = tbwOf(n);
    if (tb.some((t) => t.service && t.active !== 'active')) return { cls: 'bad', text: 'root-tbw stopped' };
    if (tb.some((t) => !t.updating && (t.status?.short_or_late ?? 0) > 0)) return { cls: 'warn', text: 'root-tbw: interval short or late' };
    if (docOld || tb.some((t) => t.updating)) return updating;
    if (n.doctor?.code === 1) return { cls: 'warn', text: 'Doctor reports warnings' };
    return { cls: 'ok', text: 'Healthy' };
  }

</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>IceRoot</h1>
    </div>
    <div class="head-right">
      {#if ov?.job && tv.chip(ov.job)}<JobChip job={ov.job} onclick={() => tv.show()} />{/if}
    </div>
  </div>

  {#if !admin}
    <p class="muted">Only administrators can manage nodes.</p>
  {:else if ov === null}
    <p class="muted">{err || 'Loading…'}</p>
  {:else}
    {#if err}<div class="banner bad"><Icon name="alert" size={16} /><span>{err}</span></div>{/if}

    {#if ov.missing_tools.length && !ov.job?.running}
      <div class="banner">
        <Icon name="info" size={16} />
        <span>root-control needs <span class="mono">{ov.missing_tools.join(', ')}</span>, which {ov.missing_tools.length === 1 ? "isn't" : "aren't"} installed.</span>
        <button class="primary sm" onclick={installTools}>Install</button>
      </div>
    {/if}

    {#if looseJobs.length}
      <div class="jobbar">
        {#each looseJobs as j (key(j))}{@render jobBtn(j)}{/each}
      </div>
    {/if}

    {#if !ov.nodes.length}
      <div class="grid">
        <Card title="No node on this server yet" icon="snow" span={12}>
          <p class="muted small">
            Add a Heartwood relay, or a forger-only host, under a regular account. root-control runs as that account (never as root), from its own copy in <span class="mono">~/root-control</span>, cloned from GitHub if the account has none yet. It installs a verified release, the config, the node key with its passphrase file and a systemd user service, and you follow its progress here.
          </p>
          <div class="btns">
            <button class="primary" disabled={!ov.accounts.length || ov.missing_tools.length > 0} onclick={() => open('install', null)}>Add a node…</button>
          </div>
          {#if !ov.accounts.length}<p class="bad-text small">No regular account with a login shell: create one on the Users page first.</p>{/if}
        </Card>
      </div>
    {/if}

    {#each ov.nodes as n (key(n))}
      {@const h = health(n)}
      {@const ru = unitOf(n, 'relay')}
      {@const fu = forgerUnit(n)}
      <section class="node">
        <div class="node-head">
          <h2><Icon name="snow" size={17} /> {n.user} <span class="faint">· {n.network}</span></h2>
          <span class="pill {h.cls}">{h.text}</span>
          {#if !n.tool}<span class="pill bad">root-control not installed</span>{/if}
          {#if !n.binary}<span class="pill bad">heartwood not installed</span>{/if}
          {#if !n.linger}<span class="pill warn" title="Without lingering, the account's services stop when it logs out">no linger</span>{/if}
          {#if jobOf(n)}{@render jobBtn(jobOf(n)!)}{/if}
        </div>

        {#if !n.tool}
          <div class="banner">
            <Icon name="download" size={16} />
            <span>This page runs <span class="mono">root-control</span> as {n.user}, and {n.user} doesn't have it in <span class="mono">~/root-control</span>. Install it from GitHub, as {n.user}, with the <span class="mono">rcontrol</span> alias in <span class="mono">~/.bashrc</span>.</span>
            <button class="primary sm" disabled={!!jobOf(n)?.running || ov.missing_tools.includes('git')} title={ov.missing_tools.includes('git') ? 'Install git first (the banner above)' : ''} onclick={() => quick(n, ['tool-install'])}>Install root-control</button>
          </div>
        {:else if n.updates?.heartwood.state === 'unsupported'}
          <div class="banner">
            <Icon name="updates" size={16} />
            <span>Heartwood <span class="mono">{n.updates.heartwood.installed}</span> is older than root-control supports, so it can't update it. Upgrade it by hand once (the docs' "Upgrade by hand"), then updates run from here.</span>
          </div>
        {:else if n.updates && hasUpdate(n)}
          {@const u = n.updates}
          <div class="banner">
            <Icon name="updates" size={16} />
            <span class="upd">
              {#if u.tool.state === 'update'}<span>root-control <span class="mono">{u.tool.installed}</span> → <span class="mono">{u.tool.available}</span></span>{/if}
              {#if u.heartwood.state === 'update'}<span>Heartwood <span class="mono">{u.heartwood.installed}</span> → <span class="mono">{u.heartwood.available}</span></span>{/if}
            </span>
            {#if u.tool.state === 'update'}<button class="primary sm" disabled={busy(n)} onclick={() => quick(n, ['update', 'self'])}>Update root-control</button>{/if}
            {#if u.heartwood.state === 'update'}<button class="primary sm" disabled={busy(n)} onclick={() => open('upgrade', n)}>Update Heartwood…</button>{/if}
          </div>
        {/if}
        {#if n.chain?.unknown_activation}
          {@const a = n.chain.unknown_activation}
          <div class="banner" class:bad={a.upgrade_required} title="{a.seats} of {a.of} seats announce protocol {a.protocol_version} from block {num(a.height)}; at {a.quorum}, a node that doesn't know it stops there and signs nothing until it's updated">
            <Icon name="alert" size={16} />
            <span>{a.upgrade_required ? `Update Heartwood: this node stopped before block ${num(a.height)}` : `New Heartwood needed by block ${num(a.height)} · ${a.seats} of ${a.of} seats ready`}</span>
          </div>
        {/if}

        <div class="grid">
          {#if relayRole(n)}
            <Card title="Relay" icon="server" span={3} updating={old}>
              <div class="big"><span class="pill {unitCls(ru?.active)}">{ru ? ru.active : 'no service'}</span></div>
              <dl>
                {#if ru?.active === 'active'}<dt>Up</dt><dd>{since(ru.since)}</dd>{:else if ru?.since}<dt>Since</dt><dd>{since(ru.since)} ago</dd>{/if}
                {#if ru}<dt>Restarts</dt><dd class:warn-text={ru.restarts > 0}>{ru.restarts}</dd><dt>At boot</dt><dd>{ru.enabled || '—'}</dd>{/if}
                <dt>Peers</dt><dd>{n.peers_in} in · {n.peers_out} out</dd>
                {#if n.p2p_port}
                  {@const f = fw[n.firewall] ?? fw.none}
                  <dt>P2P port</dt>
                  <dd title={n.firewall === 'closed' ? `Other nodes can't reach the relay. Open it with: sudo ufw allow ${n.p2p_port}/tcp` : ''}>{n.p2p_port}/tcp · <span class="{f.cls}-text">{f.text}</span></dd>
                {/if}
              </dl>
              {#if n.firewall === 'closed'}<p class="small warn-text fwhint">Open it: <code>sudo ufw allow {n.p2p_port}/tcp</code></p>{/if}
            </Card>
            <Card title="Sync" icon="refresh" span={3} updating={old}>
              {#if n.chain}
                <div class="big num">{num(n.chain.height)}</div>
                <dl>
                  <dt>State</dt><dd><span class="pill {n.chain.synced ? 'ok' : 'warn'}">{n.chain.synced ? 'synced' : n.chain.stage.replace('_', ' ') || 'syncing'}</span></dd>
                  {#if !n.chain.synced && n.chain.target}<dt>Target</dt><dd>{num(n.chain.target)}</dd>{/if}
                  <dt>Last block</dt><dd class="{blockAgeCls(n)}-text">{old ? '…' : blockAge(n)}</dd>
                  <dt>Chain</dt><dd>{#if n.chain.genesis_ok}<span class="ok-text">{n.chain.chain_id} ✓</span>{:else}<span class="bad-text">wrong genesis / id {n.chain.chain_id}</span>{/if}</dd>
                </dl>
              {:else}
                <p class="bad-text small">{n.chain_error || 'No answer from the node API.'}</p>
              {/if}
            </Card>
            <Card title="Finality" icon="shield" span={3} updating={old}>
              {#if n.chain}
                <div class="big num">{num(n.chain.finalized)}</div>
                <dl>
                  <dt>Behind tip</dt><dd class:warn-text={lag(n) > 10}>{lag(n)} block{lag(n) === 1 ? '' : 's'}</dd>
                  <dt>Round</dt><dd>{num(n.chain.round)}</dd>
                  <dt>Seats</dt><dd>{n.chain.seats}</dd>
                  <dt>Protocol</dt><dd>v{n.chain.protocol_version}</dd>
                </dl>
              {:else}
                <p class="muted small">—</p>
              {/if}
            </Card>
          {/if}
          <Card title="Resources" icon="cpu" span={relayRole(n) ? 3 : 6}>
            <div class="big num">{n.cpu.toFixed(1)}% <span class="unit">CPU</span></div>
            <dl>
              <dt>CPU</dt><dd>{n.cpu.toFixed(1)}% of all cores</dd>
              <dt>Memory</dt><dd>{bytes(n.mem)}</dd>
              <dt>Database</dt><dd>{n.data_size != null ? bytes(n.data_size) : '…'}</dd>
              <dt>Disk free</dt><dd class:warn-text={diskPct(n) > 85}>{bytes(n.disk_free)} of {bytes(n.disk_total)}</dd>
            </dl>
            <div class="bar"><div style:width="{diskPct(n)}%" class:warn={diskPct(n) > 85}></div></div>
          </Card>

          <Card title="Validator" icon="star" span={6} updating={old}>
            {#if n.validator}
              {@const v = n.validator}
              <div class="vhead">
                <strong>{v.name}</strong>
                <span class="pill {v.status === 'active' ? 'ok' : 'warn'}">{v.status.replace(/_/g, ' ')}</span>
                {#if v.seated}<span class="pill ok">seated</span>{:else}<span class="pill plain">not seated</span>{/if}
                {#if v.eligible === false}<span class="pill warn">not eligible</span>{/if}
                {#if v.jailed}<span class="pill bad">jailed {v.jailed}</span>{/if}
              </div>
              <dl class="two">
                <dt>Rank</dt><dd>{v.rank || '—'}</dd>
                <dt>Votes</dt><dd>{root(v.vote_weight)} ROOT · {v.voters} voter{v.voters === 1 ? '' : 's'}</dd>
                <dt>30 days</dt><dd>{#if v.produced_30d != null}{num(v.produced_30d)} produced · <span class:bad-text={(v.missed_30d ?? 0) > 0}>{num(v.missed_30d ?? 0)} missed</span>{:else}—{/if}{#if v.reliability_note}<span class="faint"> ({v.reliability_note})</span>{/if}</dd>
                <dt>Registered</dt><dd>block {num(v.registration_height)}</dd>
                <dt>Consensus key</dt><dd class="mono small">{shortKey(v.consensus_key)}{#if v.key_match}<span class="ok-text"> · matches this forger</span>{/if}</dd>
              </dl>
            {:else if n.address}
              <p class="muted small">{n.validator_error ? `Couldn't read the validator: ${n.validator_error}` : `${n.address} isn't a registered validator yet.`}</p>
            {:else}
              <p class="muted small">Not set up as a validator. Steps: create the consensus key, register in the IceRoot wallet (Validator tab) with both key files, then configure the forger with the validator's address and start it once.</p>
            {/if}
            <dl class="two">
              {#if n.address}<dt>Address</dt><dd class="mono small addr" title={n.address}>{n.address.length > 34 ? `${n.address.slice(0, 16)}…${n.address.slice(-14)}` : n.address}</dd>{/if}
              {#if forgerRole(n)}
                <dt>Forger</dt><dd><span class="pill {unitCls(fu?.active)}">{fu ? fu.active : 'not running'}</span>{#if fu?.active === 'active'}<span class="faint"> · up {since(fu.since)}</span>{/if}</dd>
                <dt>Signing record</dt><dd class:ok-text={n.signing_record === 'signed'}>{n.signing_record}</dd>
                {#if n.forger_relays.length}<dt>Relays</dt><dd class="mono small">{n.forger_relays.join(', ')}</dd>{/if}
              {/if}
              <dt>Keys</dt><dd>{n.node_key ? 'node' : ''}{n.node_key && n.consensus_key ? ' · ' : ''}{n.consensus_key ? 'consensus' : ''}{!n.node_key && !n.consensus_key ? 'none' : ''}</dd>
            </dl>
          </Card>

          {#each tbwOf(n) as t (t.user)}
            <IceTbwCards part="main" {old} tbw={t} now={nowS} {admin} busy={tbwBusy(t)} run={(a) => runJob(t.user, n.network, ['tbw', a])} ondialog={(kind) => (tbwDlg = { kind, user: t.user, network: n.network, settings: t.config })} />
          {:else}
            {#if admin && !(ov?.tbw ?? []).some((t) => t.user === n.user)}
              <Card title="Reward sharing" icon="users" span={6}>
                <p class="muted small">root-tbw isn't installed for {n.user}. It pays voters what the network measures as owed for each interval of the validator's declared terms. It installs from GitHub, rootless, and starts in shadow mode: nothing is sent until you switch payouts on.</p>
                <div class="btns2 tbwi"><button disabled={!!jobOf(n)?.running} onclick={() => (tbwDlg = { kind: 'install', user: n.user, network: n.network, validator: n.validator?.name ?? '' })}>Install root-tbw…</button></div>
              </Card>
            {/if}
          {/each}

          {#each tbwOf(n).filter((t) => t.status) as t (t.user)}
            <div class="trio"><IceTbwCards part="details" {old} tbw={t} now={nowS} /></div>
          {/each}

          <Card title="Doctor" icon="activity" span={12} updating={old || (!!n.doctor && n.updating.includes('doctor'))}>
            {#snippet extra()}<button class="ghost sm" disabled={busy(n)} onclick={() => quick(n, ['doctor'])}>Run now</button>{/snippet}
            {#if n.doctor}
              {@const probs = n.doctor.lines.filter((l) => l.trim())}
              <div class="vhead tight"><span class="pill {doctorCls(n.doctor.code)}">{doctorText(n.doctor.code)}</span><span class="muted small">{n.doctor.summary}</span><span class="faint small">· {since(n.doctor.at)} ago</span></div>
              {#if probs.length}
                <div class="log small dlog">
                  {#each probs.slice(0, 5) as l}
                    <div class="dline" class:bad-text={l.startsWith('FAIL')} class:warn-text={l.startsWith('WARN')}>
                      <span>{l}</span>
                      {#if admin && warnId(l)}<button class="ghost xs" disabled={busy(n)} title="Leave this check's warnings out on this host (root-control doctor-ignore). Failures always show." onclick={() => quick(n, ['doctor-ignore', warnId(l)])}>Hide</button>{/if}
                    </div>
                  {/each}
                  {#if probs.length > 5}<div class="faint">and {probs.length - 5} more: Run now shows them all</div>{/if}
                </div>
              {/if}
            {:else}
              <p class="muted small">{n.binary ? 'Running heartwood doctor in the background…' : 'Heartwood is not installed.'}</p>
            {/if}
          </Card>

          <Card title="Manage" icon="services" span={12}>
            {#snippet extra()}
              {#if !n.tool}<span class="faint small">Install root-control first (above).</span>{:else if busy(n)}<span class="faint small">A job is running; its button is in the header above.</span>{/if}
              {#if n.updates}
                {@const u = n.updates}
                {#if u.error}<span class="pill warn" title={u.error}>couldn't check for updates</span>{:else}
                  <VersionPill name="root-control" v={u.tool} at={u.at} busy={busy(n)} update={() => quick(n, ['update', 'self'])} />
                  <VersionPill name="Heartwood" v={u.heartwood} at={u.at} busy={busy(n)} update={() => open('upgrade', n)} />
                {/if}
              {:else}
                {#if n.tool}<span class="pill" title="Checking for updates…">root-control {n.tool}</span>{/if}
                {#if n.version}<span class="pill" title={n.tool ? 'Checking for updates…' : ''}>Heartwood {n.version}</span>{/if}
              {/if}
            {/snippet}
            <div class="groups">
              <div class="group">
                <h3>Services</h3>
                <div class="btns2">
                  <button onclick={() => (logsFor = { user: n.user, network: n.network })}>Logs</button>
                  {#if n.tool}
                    <button disabled={busy(n)} onclick={() => quick(n, ['status'])}>Status</button>
                    <button disabled={busy(n)} onclick={() => open('service', n, 'start')}>Start…</button>
                    <button disabled={busy(n)} onclick={() => open('service', n, 'restart')}>Restart…</button>
                    {#if n.safe_restart && ru?.active === 'active' && fu?.active === 'active'}
                      <button disabled={busy(n)} title="root-control restart safe: waits for a long enough gap between forging slots" onclick={() => confirm('Restart the relay and forger between forging slots?') && quick(n, ['restart', 'safe'])}>Safe restart…</button>
                    {/if}
                    <button class="danger" disabled={busy(n)} onclick={() => open('service', n, 'stop')}>Stop…</button>
                  {/if}
                </div>
              </div>

              {#if n.tool}
              <div class="group">
                <h3>Validator</h3>
                <div class="btns2">
                  {#if !n.consensus_key}
                    <button disabled={busy(n)} onclick={() => open('consensus', n)}>Consensus key…</button>
                  {/if}
                  <button disabled={busy(n)} onclick={() => quick(n, ['keys'])}>Show keys</button>
                  {#if n.consensus_key}
                    <button disabled={busy(n)} onclick={() => open('configure', n)}>Configure forger…</button>
                  {/if}
                  {#if n.forger_config && n.signing_record === 'none' && !n.forger_service}
                    <button disabled={busy(n)} title="Once, for a validator that has never signed" onclick={() => open('first', n)}>First start…</button>
                  {/if}
                  {#if n.forger_config && n.signing_record !== 'none' && n.forger_service !== 'installed'}
                    <button disabled={busy(n)} title={n.forger_service === 'never-signed' ? 'Rewrite the forger service without --never-signed' : 'Install the forger service from the signing record'} onclick={() => open('enable', n)}>Enable forger…</button>
                  {/if}
                  {#if relayRole(n)}
                    <button disabled={busy(n)} onclick={() => quick(n, ['node-id'])}>Node id</button>
                    <button disabled={busy(n)} title="Split hosts: let a forger on another host use this relay" onclick={() => open('allow', n)}>Allow a forger…</button>
                  {/if}
                </div>
              </div>
              {/if}

              {#if n.tool}
              <div class="group">
                <h3>Maintenance</h3>
                <div class="btns2">
                  {#if n.updates?.heartwood.state !== 'unsupported'}
                    <button disabled={busy(n)} title="Put the previous Heartwood back (kept by the last update)" onclick={() => open('rollback', n)}>Roll back…</button>
                  {/if}
                  <button disabled={busy(n)} title="root-control update: installed and available versions" onclick={() => quick(n, ['update'])}>Check for updates</button>
                  <button disabled={busy(n)} onclick={() => quick(n, ['check'])}>Check host</button>
                  <button disabled={busy(n)} onclick={() => open('level', n)}>Log level…</button>
                  <button disabled={busy(n)} onclick={() => quick(n, ['log-level'])} title="Show the console and log file levels">Show levels</button>
                  <button disabled={busy(n)} onclick={() => quick(n, ['backup'])} title="Back up keys and config: 0600, into ~/heartwood-backups. Passphrase files and the signing record are left out.">Back up…</button>
                  <button disabled={busy(n)} onclick={() => quick(n, ['fix-perms'])}>Fix permissions</button>
                </div>
              </div>
              {/if}
            </div>
          </Card>
        </div>
      </section>
    {/each}
  {/if}
  {#if admin && looseTbw.length}
    {#each looseTbw as t (t.user)}
      <section class="node">
        <div class="node-head"><h2><Icon name="users" size={17} /> {t.user} <span class="faint">· reward sharing</span></h2></div>
        <div class="grid"><IceTbwCards {old} tbw={t} now={nowS} {admin} busy={tbwBusy(t)} run={(a) => runJob(t.user, tbwNet(t), ['tbw', a])} ondialog={(kind) => (tbwDlg = { kind, user: t.user, network: tbwNet(t), settings: t.config })} /></div>
      </section>
    {/each}
  {/if}
</div>

{#if tbwDlg}
  {@const d = tbwDlg}
  <IceTbwDialog
    kind={d.kind}
    user={d.user}
    network={d.network}
    validator={d.validator}
    settings={d.settings}
    onclose={() => (tbwDlg = null)}
    onstarted={() => started(d.user, d.network)}
    onsaved={(text) => {
      flash('ok', text);
      load();
    }}
  />
{/if}

{#if dlg && ov}
  <IceAction kind={dlg.kind} node={dlg.node} service={dlg.service} accounts={ov.accounts} toolUsers={ov.tool_users ?? []} networks={ov.networks} onclose={() => (dlg = null)} onstarted={started} />
{/if}

{#snippet jobBtn(j: IceJob)}
  <JobChip job={j} onclick={() => (jobFor = { user: j.user, network: j.network, pending: false })} />
{/snippet}

{#if jobFor}
  <IceJobCard job={shownJob} user={jobFor.user} network={jobFor.network} now={nowS} onclose={() => (jobFor = null)} onchange={(m) => (m && flash(m.cls, m.text), load())} />
{/if}

{#if tv.open}
  <JobPopup job={tv.shown(ov?.job)} title="Node tools" onclose={() => tv.close(ov?.job)} />
{/if}

{#if logsFor}
  <IceLogs user={logsFor.user} network={logsFor.network} onclose={() => (logsFor = null)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 12px; margin-bottom: 12px; }
  /* root-tbw's three detail tiles: one row of equal thirds, stacked when too narrow for their tables. */
  .trio { grid-column: 1 / -1; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; }
  .trio > :global(.card) { grid-column: auto !important; }
  @media (max-width: 1240px) { .trio { grid-template-columns: minmax(0, 1fr); } }
  @media (max-width: 1100px) { .grid > :global(.card) { grid-column: span 6 !important; } }
  @media (max-width: 700px) { .grid > :global(.card) { grid-column: span 12 !important; } }
  .node { margin-bottom: 22px; }
  .node-head { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin: 6px 0 12px; }
  .node-head h2 { display: flex; align-items: center; gap: 8px; margin: 0; font-size: 16px; }
  .node-head h2 :global(svg) { color: var(--accent); }
  .big { font-size: 24px; font-weight: 600; margin: 2px 0 8px; font-variant-numeric: tabular-nums; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; font-size: 12.5px; }
  dl.two { margin-top: 8px; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .addr { font-size: 11.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .vhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .vhead strong { font-size: 15px; }
  .bar { margin-top: 10px; }
  .bar > div { height: 100%; background: var(--accent); border-radius: 3px; }
  .bar > div.warn { background: var(--warn); }
  .small { font-size: 12px; }
  .ok-text { color: var(--ok); }
  .warn-text { color: var(--warn); }
  .bad-text { color: var(--bad); }
  .log { font-family: var(--mono); font-size: 12px; line-height: 1.5; background: var(--bg-2); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; margin-top: 8px; max-height: 220px; overflow: auto; white-space: pre-wrap; color: var(--muted); }
  .head-right { display: flex; align-items: center; gap: 10px; }
  .jobbar { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 12px; }
  .dline { display: flex; align-items: flex-start; gap: 8px; }
  .dlog { max-height: none; overflow: visible; }
  .vhead.tight { margin-bottom: 0; }
  .dline span { flex: 1; min-width: 0; }
  .dline .xs { flex: none; font-size: 11px; padding: 0 8px; line-height: 18px; font-family: var(--font, inherit); }
  .btns { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 10px; }
  .fwhint { margin: 8px 0 0; }
  .upd { display: flex; flex-wrap: wrap; gap: 4px 16px; }
  .upd > span { white-space: nowrap; }
  code { font-family: var(--mono); font-size: 11.5px; background: var(--bg-2); padding: 1px 5px; border-radius: 5px; user-select: all; color: var(--text); }
  .groups { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 18px; }
  @media (max-width: 1100px) { .groups { grid-template-columns: 1fr; } }
  .group h3 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .btns2 { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 6px; }
  .tbwi { margin-top: 12px; max-width: 260px; grid-template-columns: 1fr; }
  .btns2 > button { width: 100%; white-space: normal; line-height: 1.25; }
  .btns2 > button:last-child:nth-child(odd) { grid-column: span 2; }
  .unit { font-size: 13px; font-weight: 500; color: var(--muted); }
  .row { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; margin-bottom: 8px; }
  .banner { display: flex; align-items: center; gap: 10px; padding: 10px 14px; margin: 0 0 12px; border-radius: var(--radius-sm); background: var(--accent-dim); font-size: 13px; border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .banner :global(svg) { color: var(--accent); flex: none; }
  .banner span { flex: 1; }
  .banner.bad { background: var(--bad-dim); border-color: color-mix(in srgb, var(--bad) 35%, transparent); }
  .banner.bad :global(svg) { color: var(--bad); }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; max-width: min(720px, 90vw); }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
