<script lang="ts">
  /** Mainsail nodes on this server, run by core-control (the account's clone in
   * ~/core-control, Mainsail in the account's pm2), and ark-tbw, the validator's reward
   * sharing. Commands run as jobs under the node's account; what needs sudo (installing,
   * removing, system updates, a Node.js switch) stays in a terminal. */
  import VersionPill from '../lib/VersionPill.svelte';
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import ArkTbwCards from '../lib/ArkTbw.svelte';
  import Card from '../lib/Card.svelte';
  import GatewayCard from '../lib/Gateway.svelte';
  import Icon from '../lib/Icon.svelte';
  import IceJobCard from '../lib/IceJob.svelte';
  import IceLogs from '../lib/IceLogs.svelte';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import MsDialog, { type MsDialogKind } from '../lib/MsDialog.svelte';
  import { JobView } from '../lib/jobview.svelte';
  import { atLeast, bytes, duration } from '../lib/format';
  import type { IceJob, IceVersion, Me, MsNode, MsOverview, MsTbw } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<MsOverview | null>(null);
  let err = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let nowS = $state(Math.floor(Date.now() / 1000));
  let dlg = $state<{ kind: MsDialogKind; user: string; node?: MsNode; tbw?: MsTbw } | null>(null);
  /** The job pop-up: whose job, and whether its start is still on the way. */
  let jobFor = $state<{ user: string; pending: boolean } | null>(null);
  let shownJob = $derived(jobFor && !jobFor.pending ? ov?.jobs.find((j) => j.user === jobFor!.user) : undefined);
  /** The live log viewer: whose, and which sources it starts with. */
  let logsFor = $state<{ user: string; selected: string[] } | null>(null);
  /** A system ark-tbw's upgrade and ark-gateway's commands (software jobs, as root). */
  const tv = new JobView();

  /** When the last answer came. After a pause (a hidden tab, no connection) what's shown is old. */
  let gotS = $state(0);
  let old = $derived(nowS - gotS > 15);

  const load = () =>
    api<MsOverview>('/mainsail')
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
    setTimeout(() => (toast = null), cls === 'bad' ? 8000 : 5000);
  }

  const jobOf = (user: string): IceJob | undefined => ov?.jobs.find((j) => j.user === user);
  const busy = (user: string) => !!jobOf(user)?.running;
  const tbwOf = (n: MsNode) => ov?.tbw.find((t) => t.user === n.user);
  /** ark-tbw on an account with no node here. */
  let looseTbw = $derived(ov ? ov.tbw.filter((t) => !ov!.nodes.some((n) => n.user === t.user)) : []);
  let looseJobs = $derived(ov ? ov.jobs.filter((j) => !ov!.nodes.some((n) => n.user === j.user) && !ov!.tbw.some((t) => t.user === j.user)) : []);

  async function runJob(user: string, args: string[], ask?: string) {
    if (ask && !confirm(ask)) return;
    if (args[0] === 'tbw' && args[1] === 'logs') {
      logsFor = { user, selected: ['ark-tbw'] };
      return;
    }
    const sys = args[0] === 'gateway' || (args[0] === 'tbw' && args[1] === 'upgrade' && ov?.tbw.find((t) => t.user === user)?.service === 'system');
    if (sys) tv.starting();
    else jobFor = { user, pending: true };
    try {
      await post('/mainsail/job', { user, args });
    } catch (e) {
      if (sys) tv.refused();
      else jobFor = null;
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
    await load();
    if (sys) tv.started();
    else if (jobFor?.pending) jobFor = { ...jobFor, pending: false };
  }

  async function started(user: string) {
    jobFor = { user, pending: true };
    await load();
    if (jobFor?.pending) jobFor = { ...jobFor, pending: false };
  }

  /** The command line a job runs, as the account would type it. */
  function command(args: string[]): string {
    const [c, a1, ...rest] = args;
    if (c === 'logs') return 'tail -n 200 ~/.pm2/logs/mainsail-out.log';
    if (c === 'secret-set') return 'ccontrol secret set - < (the mnemonic, on stdin)';
    if (c === 'secret-clear') return 'ccontrol secret clear';
    if (c === 'tbw-share') return `ark-tbw share set ${a1}`;
    if (c === 'tbw-install') {
      const [api, share, keep] = rest;
      const env = [`TBW_VALIDATOR=${a1}`, api !== '-' ? `TBW_API=${api}` : '', `TBW_SHARE=${share}`, keep !== '-' ? `TBW_KEEP=${keep}` : ''].filter(Boolean).join(' ');
      return `curl -fsSL https://raw.githubusercontent.com/geopsllc/ark-tbw/mainsail/install.sh | ${env} bash -s -- --rootless -y`;
    }
    if (c === 'tbw') return a1 === 'logs' ? 'journalctl -u ark-tbw -n 200' : `ark-tbw ${a1}`;
    return `ccontrol ${args.join(' ')}`.trim();
  }

  // ---- display helpers ----
  const num = (v: number) => v.toLocaleString();
  const since = (t: number) => (t > 0 ? duration(Math.max(0, nowS - t)) : '');
  /** Wei to TARK, grouped, at most `dp` decimals. */
  function coin(base: string, dp = 2): string {
    const s = (base || '0').replace(/^0+/, '') || '0';
    const whole = s.length > 18 ? s.slice(0, -18) : '0';
    const frac = s.padStart(19, '0').slice(-18).slice(0, dp).replace(/0+$/, '');
    return BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  const procCls = (s: string | undefined) => (s === 'online' ? 'ok' : s === 'errored' ? 'bad' : s ? 'warn' : 'bad');
  const behind = (n: MsNode) => (n.height != null && n.net_height != null ? Math.max(0, n.net_height - n.height) : null);
  const diskPct = (n: MsNode) => (n.disk_total ? Math.round(((n.disk_total - n.disk_free) / n.disk_total) * 100) : 0);
  function lastBlock(n: MsNode): string {
    const at = n.validator?.last_block_at;
    if (!at) return '—';
    const a = nowS - Math.floor(at / 1000);
    return a < 90 ? `${a}s ago` : `${duration(a)} ago`;
  }

  /** Is this part of the node still waiting for new values? */
  const upd = (n: MsNode, part: string) => old || n.updating.includes(part);
  function health(n: MsNode): { cls: string; text: string } {
    const worst = n.checks.find((c) => c.level === 'fail') ?? n.checks.find((c) => c.level === 'warn');
    if (old || !n.checks.length) return { cls: 'accent', text: 'Updating…' };
    if (!worst) return { cls: 'ok', text: 'Healthy' };
    return { cls: worst.level === 'fail' ? 'bad' : 'warn', text: worst.text.length > 48 ? `${worst.text.slice(0, 46)}…` : worst.text };
  }
  const problems = (n: MsNode) => n.checks.filter((c) => c.level !== 'ok');
  /** core-control 5.1 updates Mainsail without sudo and takes the mnemonic on stdin. */
  const oldTool = (n: MsNode) => !!n.tool_version && !atLeast(n.tool_version, '5.1');
  /** 5.5 has `restart safe`; from 5.6 `update core` ends with one. */
  const safe = (n: MsNode) => !!n.tool_version && atLeast(n.tool_version, '5.5');
  const askUpdate = (n: MsNode, to = '') =>
    `Update Mainsail${to && ` to ${to}`}? It then restarts${atLeast(n.tool_version, '5.6') ? ' between proposer turns' : ' at once'}.`;
  const OLD = 'Update core-control first: from 5.1 it runs this without a terminal';
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Mainsail</h1>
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

    {#if looseJobs.length}
      <div class="jobbar">{#each looseJobs as j (j.user)}{@render jobBtn(j)}{/each}</div>
    {/if}

    {#if !ov.nodes.length && !looseTbw.length && !ov.gateway}
      <div class="grid">
        <Card title="No Mainsail node on this server" icon="sail" span={12}>
          <p class="muted small">This page finds a node under a regular account by core-control's clone in <span class="mono">~/core-control</span> (its <span class="mono">ark-ms-test</span> branch) or Mainsail's config in <span class="mono">~/.config/mainsail/core</span>. Installing needs sudo, so it runs in a terminal, as that account:</p>
          <p class="small"><code>git clone -b ark-ms-test https://github.com/geopsllc/core-control ~/core-control && cd ~/core-control && ./ccontrol.sh install</code></p>
        </Card>
      </div>
    {/if}

    {#each ov.nodes as n, i (n.user)}
      {@const h = health(n)}
      {@const t = tbwOf(n)}
      {@const p = n.process}
      {@const b = behind(n)}
      <section class="node">
        <div class="node-head">
          <h2><Icon name="sail" size={17} /> {n.user} <span class="faint">· {n.network}{n.chain_id ? ` · chain ${n.chain_id}` : ''}</span></h2>
          {#if n.checking}<span class="pill accent">Updating…</span>{:else}<span class="pill {h.cls}" title={old ? '' : problems(n).map((c) => c.text).join('\n')}>{h.text}</span>{/if}
          {#if !n.tool}<span class="pill warn">core-control not in ~/core-control</span>{/if}
          {#if jobOf(n.user)}{@render jobBtn(jobOf(n.user)!)}{/if}
        </div>
        {#if n.checking}
          <p class="muted">Reading the node…</p>
        {:else}

        {#if n.updates && (n.updates.tool.state === 'update' || n.updates.core.state === 'update')}
          {@const u = n.updates}
          <div class="banner">
            <Icon name="updates" size={16} />
            <span class="upd">
              {#if u.core.state === 'update'}<span>Mainsail <span class="mono">{u.core.installed}</span> → <span class="mono">{u.core.available}</span></span>{/if}
              {#if u.tool.state === 'update'}<span>core-control has newer commits</span>{/if}
            </span>
            {#if u.tool.state === 'update'}<button class="primary sm nw" disabled={busy(n.user)} onclick={() => runJob(n.user, ['update', 'self'])}>Update core-control</button>{/if}
            {#if u.core.state === 'update'}<button class="primary sm nw" disabled={busy(n.user) || oldTool(n)} title={oldTool(n) ? OLD : ''} onclick={() => runJob(n.user, ['update', 'core'], askUpdate(n, u.core.available))}>Update Mainsail…</button>{/if}
          </div>
        {/if}

        <div class="grid">
          <Card title="Node" icon="server" span={3} updating={upd(n, 'process')}>
            <div class="big"><span class="pill {upd(n, 'process') ? '' : procCls(p?.status)}">{upd(n, 'process') ? 'updating…' : p ? p.status : n.pm2 ? 'not in pm2' : 'pm2 not running'}</span></div>
            <dl>
              {#if p?.version}<dt>Mainsail</dt><dd>{p.version}</dd>{/if}
              {#if p && p.status === 'online'}<dt>Up</dt><dd>{since(p.since)}</dd>{/if}
              {#if p}<dt>Restarts</dt><dd class:warn-text={p.restarts > 0}>{p.restarts}</dd>{/if}
              <dt>Peers</dt><dd>{n.peers_in} in · {n.peers_out} out</dd>
              <dt>Ports</dt><dd title="P2P · tx pool: both must be reachable from the internet">{n.p2p_port}{n.txpool_port ? ` · ${n.txpool_port}` : ''}</dd>
            </dl>
          </Card>
          <Card title="Sync" icon="refresh" span={3} updating={upd(n, 'sync')}>
            {#if n.height != null}
              <div class="big num">{num(n.height)}</div>
              <dl>
                <dt>Network</dt><dd>{n.net_height != null ? num(n.net_height) : '—'}</dd>
                <dt>Behind</dt><dd class:warn-text={b != null && b > 20}>{upd(n, 'sync') ? '…' : b != null ? `${b} block${b === 1 ? '' : 's'}` : '—'}</dd>
                <dt>State</dt><dd><span class="pill {upd(n, 'sync') || b == null ? '' : b > 20 ? 'warn' : 'ok'}">{upd(n, 'sync') ? 'updating…' : b == null ? 'unknown' : b > 20 ? 'syncing' : 'in sync'}</span></dd>
              </dl>
            {:else}
              <p class="small {n.height_error && !upd(n, 'sync') ? 'bad-text' : 'muted'}">{(!upd(n, 'sync') && n.height_error) || 'Reading the height…'}</p>
              {#if n.net_height != null}<dl><dt>Network</dt><dd>{num(n.net_height)}</dd></dl>{/if}
            {/if}
          </Card>
          <Card title="Consensus" icon="shield" span={3} updating={upd(n, 'consensus')}>
            {@const c = n.consensus}
            {#if c && c.blocks}
              <div class="big num">{num(c.round)} <span class="unit">round · block {c.round_block}{c.round_size ? ` of ${c.round_size}` : ''}</span></div>
              <dl>
                <dt>Finality</dt><dd title="A block is committed once more than two thirds of the round's {c.round_size || 'active'} validators sign it, and can't be reverted">instant</dd>
                <dt>First try</dt><dd class:warn-text={c.first_try / c.blocks < 0.7} title="Of the last {c.blocks} blocks, those the first proposer produced">{Math.round((c.first_try / c.blocks) * 100)}% · {c.missed} missed</dd>
                <dt>Block time</dt><dd>{(c.block_time_ms / 1000).toFixed(1)} s</dd>
                {#if c.in_round != null}<dt>In round</dt><dd class:warn-text={!c.in_round && !!n.validator?.rank && n.validator.rank <= n.validator.active} title="Whether the validator is among this round's {c.round_size || n.validator?.active}, and the blocks it produced of the last {c.blocks}">{c.in_round ? `yes · ${c.produced} of ${c.blocks} blocks` : 'no'}</dd>{/if}
              </dl>
            {:else}
              <p class="muted small">{c?.error && !upd(n, 'consensus') ? `Couldn't read the network: ${c.error}` : 'Reading the network…'}</p>
            {/if}
          </Card>
          <Card title="Resources" icon="cpu" span={3} updating={upd(n, 'process')}>
            <div class="big num">{(p?.cpu ?? 0).toFixed(1)}% <span class="unit">CPU</span></div>
            <dl>
              <dt>CPU</dt><dd>{(p?.cpu ?? 0).toFixed(1)}% of all cores</dd>
              <dt>Memory</dt><dd>{p ? bytes(p.memory) : '—'}</dd>
              <dt>Database</dt><dd>{n.data_size != null ? bytes(n.data_size) : '…'}</dd>
              <dt>Disk free</dt><dd class:warn-text={diskPct(n) > 85}>{bytes(n.disk_free)} of {bytes(n.disk_total)}</dd>
            </dl>
            <div class="bar"><div style:width="{diskPct(n)}%" class:warn={diskPct(n) > 85}></div></div>
          </Card>

          <Card title="Validator" icon="star" span={6} updating={upd(n, 'validator') && !!(n.validator || n.validator_name)}>
            {#snippet extra()}
              {#if n.validator_source === 'node'}<span class="faint small" title="The public key of this node's mnemonic: {n.node_key}">this node's key</span>{:else if n.validator_source === 'ark-tbw'}<span class="faint small" title="This node has no mnemonic set, so ark-tbw's validator is shown">from ark-tbw</span>{:else if admin}<button class="ghost sm" onclick={() => (dlg = { kind: 'validator', user: n.user, node: n })}>{n.validator_name ? 'Change…' : 'Choose…'}</button>{/if}
            {/snippet}
            {#if n.validator}
              {@const v = n.validator}
              {@const active = v.rank != null && v.rank <= v.active && !v.resigned}
              <div class="vhead">
                <strong>{v.name || n.validator_name}</strong>
                {#if v.rank == null}<span class="pill warn">not a validator</span>
                {:else if v.resigned}<span class="pill warn">resigned</span>
                {:else}<span class="pill {active ? 'ok' : 'plain'}">{active ? 'active' : 'standby'} · rank {v.rank}</span>{/if}
                {#if active && !n.secret}<span class="pill bad">no mnemonic here</span>{/if}
              </div>
              {#if n.tbw_mismatch}<p class="warn-text small">{n.tbw_mismatch}</p>{/if}
              <dl class="two">
                <dt>Votes</dt><dd>{coin(v.votes)} TARK · {v.voters} voter{v.voters === 1 ? '' : 's'}</dd>
                <dt>Produced</dt><dd>{num(v.produced)} block{v.produced === 1 ? '' : 's'} · {coin(v.forged)} TARK</dd>
                <dt>Last block</dt><dd>{upd(n, 'validator') ? '…' : v.last_block != null ? `${num(v.last_block)} · ${lastBlock(n)}` : '—'}</dd>
                <dt>Balance</dt><dd>{coin(v.balance)} TARK</dd>
                <dt>Address</dt><dd class="mono small">{v.address}</dd>
                <dt>BLS key</dt><dd class="mono small" title={v.public_key}>{v.public_key.length > 44 ? `${v.public_key.slice(0, 20)}…${v.public_key.slice(-20)}` : v.public_key}</dd>
              </dl>
            {:else if n.validator_name}
              <p class="muted small">{n.validator_error && !upd(n, 'validator') ? `Couldn't read ${n.validator_name}: ${n.validator_error}` : `Reading ${n.validator_name}…`}</p>
            {:else}
              <p class="muted small">{n.validator_error || "No mnemonic is set on this node, so it doesn't produce blocks. ark-tbw's validator shows here when it's installed; otherwise choose one to watch."}</p>
            {/if}
          </Card>

          {#if t}
            <ArkTbwCards part="main" {old} tbw={t} now={nowS} {admin} busy={busy(n.user)} run={(a) => runJob(n.user, ['tbw', a], a === 'stop' ? 'Stop ark-tbw? Nothing is split or paid until it starts again; it catches up then.' : undefined)} ondialog={(kind) => (dlg = { kind, user: n.user, tbw: t })} />
          {:else if admin}
            <Card title="Reward sharing" icon="users" span={6}>
              <p class="muted small">ark-tbw isn't installed for {n.user}. It splits each block the validator produces among its voters by vote weight and pays them every so many blocks. It installs from GitHub, rootless, and starts in shadow mode: nothing is sent until you switch payouts on.</p>
              <div class="btns"><button disabled={busy(n.user)} onclick={() => (dlg = { kind: 'install', user: n.user, node: n })}>Install ark-tbw…</button></div>
            </Card>
          {/if}

          {#if t?.status}
            <div class="trio"><ArkTbwCards part="details" {old} tbw={t} now={nowS} /></div>
          {/if}

          {#if i === 0 && ov.gateway}
            <GatewayCard gw={ov.gateway} now={nowS} {admin} {old} busy={!!ov.job?.running} run={(a, ask) => runJob(n.user, ['gateway', a], ask)} onlogs={() => (logsFor = { user: n.user, selected: ['ark-gateway'] })} />
          {/if}

          <Card title="Health" icon="activity" span={12}>
            {@const probs = old ? [] : problems(n)}
            <div class="vhead"><span class="pill {h.cls}">{probs.length ? `${probs.length} issue${probs.length === 1 ? '' : 's'}` : n.checks.length && !old ? 'No issues' : 'Updating…'}</span>{#if !old && !probs.length && n.checks[0]}<span class="muted small">{n.checks[0].text}</span>{/if}</div>
            {#if probs.length}
              <div class="log small">
                {#each probs.slice(0, 5) as c}<div class:bad-text={c.level === 'fail'} class:warn-text={c.level === 'warn'}>{c.level === 'fail' ? 'FAIL' : 'WARN'}  {c.text}</div>{/each}
                {#if probs.length > 5}<div class="faint">and {probs.length - 5} more</div>{/if}
              </div>
            {/if}
          </Card>

          <Card title="Manage" icon="services" span={12}>
            {#snippet extra()}
              {#if busy(n.user)}<span class="faint small">A job is running; its button is in the header above.</span>{/if}
              {#if n.updates}
                {@const u = n.updates}
                {#if u.error}<span class="pill warn" title={u.error}>couldn't check for updates</span>{:else}
                  <VersionPill name="core-control" v={u.tool} at={u.at} busy={busy(n.user)} update={() => runJob(n.user, ['update', 'self'])} />
                  <VersionPill name="Mainsail" v={u.core} at={u.at} busy={busy(n.user)} blocked={oldTool(n) ? OLD : ''} update={() => runJob(n.user, ['update', 'core'], askUpdate(n))} />
                {/if}
              {:else if n.tool}
                <span class="pill" title="Checking for updates…">core-control {n.tool_version}{n.tool_branch ? ` · ${n.tool_branch}` : ''}</span>
              {/if}
            {/snippet}
            <div class="groups">
              <div class="group">
                <h3>Mainsail</h3>
                <div class="btns2">
                  <button onclick={() => (logsFor = { user: n.user, selected: ['mainsail', 'errors'] })}>Logs</button>
                  {#if n.tool}
                    <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['status'])}>Status</button>
                    {#if p?.status === 'online'}
                      <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['restart'], 'Restart Mainsail? It misses its blocks while it starts.')}>Restart…</button>
                      <button class="danger" disabled={busy(n.user)} onclick={() => runJob(n.user, ['stop'], 'Stop Mainsail? The validator produces no blocks until it starts again.')}>Stop…</button>
                    {:else}
                      <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['start'])}>Start</button>
                    {/if}
                  {/if}
                </div>
              </div>
              {#if n.tool}
              <div class="group">
                <h3>Validator</h3>
                <div class="btns2">
                  {#if !oldTool(n)}
                    <button disabled={busy(n.user)} title={'The BLS mnemonic Mainsail produces blocks with: write-only'} onclick={() => (dlg = { kind: 'mnemonic', user: n.user, node: n })}>{n.secret ? 'Replace mnemonic…' : 'Set mnemonic…'}</button>
                  {/if}
                  {#if n.secret}
                    <button class="danger" disabled={busy(n.user)} onclick={() => runJob(n.user, ['secret-clear'], 'Clear the validator mnemonic? Mainsail stops producing blocks for this validator.')}>Clear mnemonic…</button>
                  {/if}
                </div>
              </div>
              {/if}
              {#if n.tool}
              <div class="group">
                <h3>Maintenance</h3>
                <div class="btns2">
                  <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['update', 'check'])}>Check for updates</button>
                  {#if safe(n) && n.secret && p?.status === 'online'}
                    <button disabled={busy(n.user)} title="ccontrol restart safe: waits for a long enough gap between proposer turns" onclick={() => runJob(n.user, ['restart', 'safe'], 'Restart Mainsail between proposer turns?')}>Safe restart…</button>
                  {/if}
                </div>
              </div>
              {/if}
            </div>
            <p class="faint small foot">Installing, removing, system updates and a Node.js switch need sudo: run them as {n.user} in a terminal, e.g. <code>ccontrol system update</code>.</p>
          </Card>
        </div>
        {/if}
      </section>
    {/each}

    {#if ov.gateway && !ov.nodes.length}
      <div class="grid"><GatewayCard gw={ov.gateway} now={nowS} {admin} {old} busy={!!ov.job?.running} run={(a, ask) => runJob('', ['gateway', a], ask)} onlogs={() => (logsFor = { user: ov!.accounts[0] ?? '', selected: ['ark-gateway'] })} /></div>
    {/if}

    {#each looseTbw as t (t.user)}
      <section class="node">
        <div class="node-head"><h2><Icon name="users" size={17} /> {t.user} <span class="faint">· reward sharing</span></h2>{#if jobOf(t.user)}{@render jobBtn(jobOf(t.user)!)}{/if}</div>
        <div class="grid"><ArkTbwCards {old} tbw={t} now={nowS} {admin} busy={busy(t.user)} run={(a) => runJob(t.user, ['tbw', a])} ondialog={(kind) => (dlg = { kind, user: t.user, tbw: t })} /></div>
      </section>
    {/each}
  {/if}
</div>

{#if dlg}
  {@const d = dlg}
  <MsDialog
    kind={d.kind}
    user={d.user}
    validator={d.node?.validator_name ?? ''}
    settings={d.tbw?.config ?? null}
    secret={d.node?.secret ?? false}
    onclose={() => (dlg = null)}
    onstarted={() => started(d.user)}
    onsaved={(text) => {
      flash('ok', text);
      load();
    }}
  />
{/if}

{#snippet jobBtn(j: IceJob)}
  <JobChip job={j} onclick={() => (jobFor = { user: j.user, pending: false })} />
{/snippet}

{#if jobFor}
  <IceJobCard job={shownJob} user={jobFor.user} network="mainsail" label="Mainsail" base="/mainsail" {command} now={nowS} onclose={() => (jobFor = null)} onchange={(m) => (m && flash(m.cls, m.text), load())} />
{/if}

{#if logsFor}
  <IceLogs
    user={logsFor.user}
    network="Mainsail"
    url="/mainsail/logs"
    sources={[{ id: 'mainsail', label: 'mainsail' }, { id: 'errors', label: 'errors' }, ...(ov?.tbw.some((t) => t.user === logsFor!.user) ? [{ id: 'ark-tbw', label: 'ark-tbw' }] : []), ...(ov?.gateway ? [{ id: 'ark-gateway', label: 'ark-gateway' }] : [])]}
    selected={logsFor.selected}
    from="from pm2's log files and the journal"
    onclose={() => (logsFor = null)}
  />
{/if}

{#if tv.open}
  <JobPopup job={tv.shown(ov?.job)} title="Job" onclose={() => tv.close(ov?.job)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 12px; margin-bottom: 12px; }
  /* ark-tbw's three detail tiles: one row of equal thirds, stacked when too narrow for their tables. */
  .trio { grid-column: 1 / -1; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; }
  .trio > :global(.card) { grid-column: auto !important; }
  @media (max-width: 1240px) { .trio { grid-template-columns: minmax(0, 1fr); } }
  @media (max-width: 1100px) { .grid > :global(.card) { grid-column: span max(6, var(--span)) !important; } }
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
  .vhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .vhead strong { font-size: 15px; }
  .bar { margin-top: 10px; }
  .bar > div { height: 100%; background: var(--accent); border-radius: 3px; }
  .bar > div.warn { background: var(--warn); }
  .small { font-size: 12px; }
  .muted { color: var(--muted); }
  .faint { color: var(--faint); }
  .mono { font-family: var(--mono); }
  .warn-text { color: var(--warn); }
  .bad-text { color: var(--bad); }
  .unit { font-size: 13px; font-weight: 500; color: var(--muted); }
  .log { font-family: var(--mono); font-size: 12px; line-height: 1.5; background: var(--bg-2); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; margin-top: 8px; white-space: pre-wrap; color: var(--muted); }
  .head-right { display: flex; align-items: center; gap: 10px; }
  .jobbar { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 12px; }
  .btns { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 12px; }
  .upd { display: flex; flex-wrap: wrap; gap: 4px 16px; }
  .upd > span { white-space: nowrap; }
  .upd { flex: 1; min-width: 0; }
  .nw { white-space: nowrap; flex: none; }
  .foot { margin: 12px 0 0; }
  code { font-family: var(--mono); font-size: 11.5px; background: var(--bg-2); padding: 1px 5px; border-radius: 5px; user-select: all; color: var(--text); }
  .groups { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 18px; }
  @media (max-width: 1100px) { .groups { grid-template-columns: 1fr; } }
  .group h3 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .btns2 { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 6px; }
  .btns2 > button { width: 100%; white-space: normal; line-height: 1.25; }
  .btns2 > button:last-child:nth-child(odd) { grid-column: span 2; }
  .banner { display: flex; align-items: center; gap: 10px; padding: 10px 14px; margin: 0 0 12px; border-radius: var(--radius-sm); background: var(--accent-dim); font-size: 13px; border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .banner :global(svg) { color: var(--accent); flex: none; }
  .banner span { flex: 1; }
  .banner.bad { background: var(--bad-dim); border-color: color-mix(in srgb, var(--bad) 35%, transparent); }
  .banner.bad :global(svg) { color: var(--bad); }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; max-width: min(720px, 90vw); }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
