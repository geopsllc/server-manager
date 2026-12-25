<script lang="ts">
  /** ARK Core v3 nodes on this server, run by core-control (the account's clone in
   * ~/core-control, the relay and forger in the account's pm2), and core3-tbw, the
   * validator's reward sharing. Commands run as jobs under the node's account; Core is only
   * restarted by its Restart buttons and by core-control's update (from 4.5), and what needs
   * sudo (installing, removing, system updates, a Node.js switch) stays in a terminal. */
  import VersionPill from '../lib/VersionPill.svelte';
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import ArkDialog, { type ArkDialogKind } from '../lib/ArkDialog.svelte';
  import C3TbwCards from '../lib/C3Tbw.svelte';
  import Card from '../lib/Card.svelte';
  import GatewayCard from '../lib/Gateway.svelte';
  import Icon from '../lib/Icon.svelte';
  import IceJobCard from '../lib/IceJob.svelte';
  import IceLogs from '../lib/IceLogs.svelte';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { atLeast, bytes, duration } from '../lib/format';
  import { JobView } from '../lib/jobview.svelte';
  import type { ArkNode, ArkOverview, IceJob, IceVersion, Me, MsProcess } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<ArkOverview | null>(null);
  let err = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let nowS = $state(Math.floor(Date.now() / 1000));
  let dlg = $state<{ kind: ArkDialogKind; user: string; node?: ArkNode } | null>(null);
  let jobFor = $state<{ user: string; pending: boolean } | null>(null);
  let shownJob = $derived(jobFor && !jobFor.pending ? ov?.jobs.find((j) => j.user === jobFor!.user) : undefined);
  let logsFor = $state<{ user: string; selected: string[] } | null>(null);

  /** ark-gateway's commands (software jobs, as root). */
  const tv = new JobView();

  /** When the last answer came. After a pause (a hidden tab, no connection) what's shown is old. */
  let gotS = $state(0);
  let old = $derived(nowS - gotS > 15);

  const load = () =>
    api<ArkOverview>('/ark')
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
  const tbwOf = (n: ArkNode) => ov?.tbw.find((t) => t.user === n.user);
  let looseTbw = $derived(ov ? ov.tbw.filter((t) => !ov!.nodes.some((n) => n.user === t.user)) : []);
  let looseJobs = $derived(ov ? ov.jobs.filter((j) => !ov!.nodes.some((n) => n.user === j.user) && !ov!.tbw.some((t) => t.user === j.user)) : []);

  async function runJob(user: string, args: string[], ask?: string) {
    if (ask && !confirm(ask)) return;
    const sys = args[0] === 'gateway';
    if (sys) tv.starting();
    else jobFor = { user, pending: true };
    try {
      await post('/ark/job', { user, args });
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

  function tbwJob(user: string, a: string) {
    const ask: Record<string, string> = {
      stop: "Stop core3-tbw's tbw and pay? Blocks aren't shared out and payouts aren't sent until they start again; tbw catches up then.",
      restart: "Restart core3-tbw's tbw and pay? Wait until tbw isn't in the middle of a block: its log says \"End Script - Looping\" between runs.",
    };
    runJob(user, ['tbw', a], ask[a]);
  }

  /** The command line a job runs, as the account would type it. */
  function command(args: string[]): string {
    const [c, a1] = args;
    if (c === 'logs') return 'tail -n 100 ~/.pm2/logs/ark-relay-out.log ~/.pm2/logs/ark-forger-out.log';
    if (c === 'secret-set') return 'ccontrol secret set - < (the passphrase, on stdin)';
    if (c === 'secret-clear') return 'ccontrol secret clear';
    if (c === 'tbw') return `pm2 ${a1} tbw pay`;
    return `ccontrol ${args.join(' ')}`.trim();
  }

  // ---- display helpers ----
  const num = (v: number) => v.toLocaleString();
  const since = (t: number) => (t > 0 ? duration(Math.max(0, nowS - t)) : '');
  /** Arktoshi to ARK, grouped, at most `dp` decimals. */
  function coin(base: string, dp = 2): string {
    const s = (base || '0').replace(/^0+/, '') || '0';
    const whole = s.length > 8 ? s.slice(0, -8) : '0';
    const frac = s.padStart(9, '0').slice(-8).slice(0, dp).replace(/0+$/, '');
    return BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  const procCls = (p: MsProcess | null) => (p?.status === 'online' ? 'ok' : p?.status === 'errored' ? 'bad' : p ? 'warn' : 'bad');
  const behind = (n: ArkNode) => (n.height != null && n.net_height != null ? Math.max(0, n.net_height - n.height) : null);
  const diskPct = (n: ArkNode) => (n.disk_total ? Math.round(((n.disk_total - n.disk_free) / n.disk_total) * 100) : 0);
  function lastBlock(n: ArkNode): string {
    const at = n.validator?.last_block_at;
    if (!at) return '—';
    const a = nowS - Math.floor(at / 1000);
    return a < 90 ? `${a}s ago` : `${duration(a)} ago`;
  }
  /** Is this part of the node still waiting for new values? */
  const upd = (n: ArkNode, part: string) => old || n.updating.includes(part);
  function health(n: ArkNode): { cls: string; text: string } {
    const worst = n.checks.find((c) => c.level === 'fail') ?? n.checks.find((c) => c.level === 'warn');
    if (old || !n.checks.length) return { cls: 'accent', text: 'Updating…' };
    if (!worst) return { cls: 'ok', text: 'Healthy' };
    return { cls: worst.level === 'fail' ? 'bad' : 'warn', text: worst.text.length > 48 ? `${worst.text.slice(0, 46)}…` : worst.text };
  }
  const problems = (n: ArkNode) => n.checks.filter((c) => c.level !== 'ok');
  const online = (p: MsProcess | null) => p?.status === 'online';
  /** core-control 4.2 updates Core without sudo (but for a Node.js switch) and takes the passphrase on stdin. */
  const oldTool = (n: ArkNode) => !!n.tool_version && !atLeast(n.tool_version, '4.2');
  const OLD = 'Update core-control first: from 4.2 it runs this without a terminal';
  /** 4.4 has `restart safe`; from 4.5 `update core` ends with one. */
  const safe = (n: ArkNode) => !!n.tool_version && atLeast(n.tool_version, '4.4');
  const askUpdate = (n: ArkNode, to = '') =>
    `Update Core${to && ` to ${to}`}? ${atLeast(n.tool_version, '4.5') ? 'It then restarts between forging slots.' : "core-control doesn't restart Core: restart it yourself afterwards."}`;
  const RESTART = 'A restart costs Core a round of syncing: time it so the forger misses no slot.';
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>ARK</h1>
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
        <Card title="No ARK Core node on this server" icon="ark" span={12}>
          <p class="muted small">This page finds a Core v3 node under a regular account by core-control's clone in <span class="mono">~/core-control</span> (its <span class="mono">ark-mainnet</span> or <span class="mono">ark-mainnet-git</span> branch) or Core's config in <span class="mono">~/.config/ark-core/mainnet</span>, and core3-tbw in <span class="mono">~/core3-tbw</span>. Installing needs sudo, so it runs in a terminal, as that account:</p>
          <p class="small"><code>git clone -b ark-mainnet https://github.com/geopsllc/core-control ~/core-control && cd ~/core-control && ./ccontrol.sh install</code></p>
        </Card>
      </div>
    {/if}

    {#each ov.nodes as n, i (n.user)}
      {@const h = health(n)}
      {@const t = tbwOf(n)}
      {@const r = n.relay}
      {@const f = n.forger}
      {@const b = behind(n)}
      <section class="node">
        <div class="node-head">
          <h2><Icon name="ark" size={17} /> {n.user} <span class="faint">· {n.network}</span></h2>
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
              {#if u.core.state === 'update'}<span>Core <span class="mono">{u.core.installed}</span> → <span class="mono">{u.core.available}</span></span>{/if}
              {#if u.tool.state === 'update'}<span>core-control has newer commits</span>{/if}
            </span>
            {#if u.tool.state === 'update'}<button class="primary sm nw" disabled={busy(n.user)} onclick={() => runJob(n.user, ['update', 'self'])}>Update core-control</button>{/if}
            {#if u.core.state === 'update'}<button class="primary sm nw" disabled={busy(n.user) || oldTool(n)} title={oldTool(n) ? OLD : ''} onclick={() => runJob(n.user, ['update', 'core'], askUpdate(n, u.core.available))}>Update Core…</button>{/if}
          </div>
        {/if}

        <div class="grid">
          <Card title="Node" icon="server" span={3} updating={upd(n, 'process')}>
            <div class="big">{#if upd(n, 'process')}<span class="pill">updating…</span>{:else}<span class="pill {procCls(r)}">relay {r ? r.status : n.pm2 ? 'not in pm2' : 'pm2 not running'}</span> <span class="pill {f ? procCls(f) : n.secret ? 'bad' : ''}">forger {f ? f.status : 'not running'}</span>{/if}</div>
            <dl>
              <dt>Core</dt><dd>{n.core_version || r?.version || '—'}</dd>
              {#if online(r)}<dt>Up</dt><dd>{since(r!.since)}{online(f) && Math.abs((f!.since ?? 0) - r!.since) > 120 ? ` · forger ${since(f!.since)}` : ''}</dd>{/if}
              {#if r || f}<dt>Restarts</dt><dd class:warn-text={(r?.restarts ?? 0) + (f?.restarts ?? 0) > 0}>{r?.restarts ?? 0} relay · {f?.restarts ?? 0} forger</dd>{/if}
              <dt>Peers</dt><dd>{n.peers_in} in · {n.peers_out} out</dd>
              <dt>Open port</dt><dd title="Must be reachable from the internet for inbound peers; the API ({n.api_port}) can stay local">{n.p2p_port}/tcp P2P</dd>
            </dl>
          </Card>
          <Card title="Sync" icon="refresh" span={3} updating={upd(n, 'sync')}>
            {#if n.height != null}
              <div class="big num">{num(n.height)}</div>
              <dl>
                <dt>Network</dt><dd>{n.net_height != null ? num(n.net_height) : '—'}</dd>
                <dt>Behind</dt><dd class:warn-text={b != null && b > 20}>{upd(n, 'sync') ? '…' : b != null ? `${b} block${b === 1 ? '' : 's'}` : '—'}</dd>
                <dt>State</dt><dd><span class="pill {upd(n, 'sync') || b == null ? '' : b > 20 || n.synced === false ? 'warn' : 'ok'}">{upd(n, 'sync') ? 'updating…' : b == null ? 'unknown' : b > 20 || n.synced === false ? 'syncing' : 'in sync'}</span></dd>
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
                <dt>Forging</dt><dd title="Core v3 is delegated proof of stake: the round's {c.round_size || 51} validators forge in turn, one block per slot; a slot nobody fills stays empty">one block per {Math.round((c.block_time_ms || 8000) / 1000)} s slot</dd>
                <dt>Slots filled</dt><dd class:warn-text={c.blocks / (c.blocks + c.missed) < 0.9} title="Of the slots the last {c.blocks} blocks span, those with a block; {c.missed} stayed empty">{Math.round((c.blocks / (c.blocks + c.missed)) * 100)}% · {c.missed} empty</dd>
                <dt>Block time</dt><dd>{(c.block_time_ms / 1000).toFixed(1)} s</dd>
                {#if c.in_round != null}<dt>In round</dt><dd class:warn-text={!c.in_round && !!n.validator?.rank && n.validator.rank <= n.validator.active} title="Whether the validator is among this round's {c.round_size || n.validator?.active}, and the blocks it forged of the last {c.blocks}">{c.in_round ? `yes · ${c.produced} of ${c.blocks} blocks` : 'no'}</dd>{/if}
              </dl>
            {:else}
              <p class="muted small">{c?.error && !upd(n, 'consensus') ? `Couldn't read the network: ${c.error}` : 'Reading the network…'}</p>
            {/if}
          </Card>
          <Card title="Resources" icon="cpu" span={3} updating={upd(n, 'process')}>
            {@const cpu = (r?.cpu ?? 0) + (f?.cpu ?? 0)}
            <div class="big num">{cpu.toFixed(1)}% <span class="unit">CPU</span></div>
            <dl>
              <dt>CPU</dt><dd>{cpu.toFixed(1)}% of all cores</dd>
              <dt>Memory</dt><dd title="relay {r ? bytes(r.memory) : '—'} · forger {f ? bytes(f.memory) : '—'}">{r || f ? bytes((r?.memory ?? 0) + (f?.memory ?? 0)) : '—'}</dd>
              <dt>Database</dt><dd title="Core's PostgreSQL database">{n.data_size != null ? bytes(n.data_size) : '…'}</dd>
              <dt>Disk free</dt><dd class:warn-text={diskPct(n) > 85}>{bytes(n.disk_free)} of {bytes(n.disk_total)}</dd>
            </dl>
            <div class="bar"><div style:width="{diskPct(n)}%" class:warn={diskPct(n) > 85}></div></div>
          </Card>

          <Card title="Validator" icon="star" span={6} updating={upd(n, 'validator') && !!(n.validator || n.validator_name)}>
            {#snippet extra()}
              {#if n.validator_source === 'node'}<span class="faint small" title="The public key of this node's forging passphrase: {n.node_key}">this node's key</span>{:else if n.validator_source === 'core3-tbw'}<span class="faint small" title="This node has no forging passphrase, so core3-tbw's validator is shown">from core3-tbw</span>{:else if admin}<button class="ghost sm" onclick={() => (dlg = { kind: 'validator', user: n.user, node: n })}>{n.validator_name ? 'Change…' : 'Choose…'}</button>{/if}
            {/snippet}
            {#if n.validator}
              {@const v = n.validator}
              {@const active = v.rank != null && v.rank <= v.active && !v.resigned}
              <div class="vhead">
                <strong>{v.name || n.validator_name}</strong>
                {#if v.rank == null}<span class="pill warn">not a validator</span>
                {:else if v.resigned}<span class="pill warn">resigned</span>
                {:else}<span class="pill {active ? 'ok' : 'plain'}">{active ? 'active' : 'standby'} · rank {v.rank}</span>{/if}
                {#if active && !n.secret}<span class="pill bad">no passphrase here</span>{/if}
              </div>
              {#if n.tbw_mismatch}<p class="warn-text small">{n.tbw_mismatch}</p>{/if}
              <dl class="two">
                <dt>Votes</dt><dd>{coin(v.votes, 0)} ARK · {num(v.voters)} voter{v.voters === 1 ? '' : 's'}</dd>
                <dt>Forged</dt><dd>{num(v.produced)} block{v.produced === 1 ? '' : 's'} · {coin(v.forged, 0)} ARK</dd>
                <dt>Last block</dt><dd>{upd(n, 'validator') ? '…' : v.last_block != null ? `${num(v.last_block)} · ${lastBlock(n)}` : '—'}</dd>
                <dt>Balance</dt><dd>{coin(v.balance)} ARK</dd>
                <dt>Address</dt><dd class="mono small">{v.address}</dd>
                <dt>Public key</dt><dd class="mono small" title={v.public_key}>{v.public_key.length > 44 ? `${v.public_key.slice(0, 20)}…${v.public_key.slice(-20)}` : v.public_key}</dd>
              </dl>
            {:else if n.validator_name}
              <p class="muted small">{n.validator_error && !upd(n, 'validator') ? `Couldn't read ${n.validator_name}: ${n.validator_error}` : `Reading ${n.validator_name}…`}</p>
            {:else}
              <p class="muted small">{n.validator_error || "No forging passphrase is set on this node, so it doesn't forge. core3-tbw's validator shows here when it's installed; otherwise choose one to watch."}</p>
            {/if}
          </Card>

          {#if t}
            <C3TbwCards part="main" old={upd(n, 'process')} tbw={t} now={nowS} {admin} busy={busy(n.user)} run={(a) => tbwJob(n.user, a)} onlogs={() => (logsFor = { user: n.user, selected: ['tbw', 'pay'] })} />
          {:else}
            <Card title="Reward sharing" icon="users" span={6}>
              <p class="muted small">core3-tbw isn't in <span class="mono">~/core3-tbw</span> for {n.user}. When it is, its two pm2 scripts (tbw and pay), its share and the voters' balances in its database show here.</p>
            </Card>
          {/if}

          {#if t?.status}
            <div class="trio"><C3TbwCards part="details" {old} tbw={t} now={nowS} /></div>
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
                  <VersionPill name="Core" v={u.core} at={u.at} busy={busy(n.user)} blocked={oldTool(n) ? OLD : ''} update={() => runJob(n.user, ['update', 'core'], askUpdate(n))} />
                {/if}
              {:else if n.tool}
                <span class="pill" title="Checking for updates…">core-control {n.tool_version}{n.tool_branch ? ` · ${n.tool_branch}` : ''}</span>
              {/if}
            {/snippet}
            <div class="groups">
              <div class="group">
                <h3>Core</h3>
                <div class="btns2">
                  <button onclick={() => (logsFor = { user: n.user, selected: ['relay', 'forger', 'errors'] })}>Logs</button>
                  {#if n.tool}
                    <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['status', 'all'])}>Status</button>
                    {#if online(r)}
                      <button disabled={busy(n.user)} title={RESTART} onclick={() => runJob(n.user, ['restart', 'relay'], `Restart the relay? ${RESTART}`)}>Restart relay…</button>
                      <button class="danger" disabled={busy(n.user)} onclick={() => runJob(n.user, ['stop', 'all'], 'Stop the relay and the forger? The validator forges no blocks until they start again.')}>Stop all…</button>
                    {:else}
                      <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['start', n.secret ? 'all' : 'relay'])}>{n.secret ? 'Start all' : 'Start relay'}</button>
                    {/if}
                  {/if}
                </div>
              </div>
              {#if n.tool}
              <div class="group">
                <h3>Forger</h3>
                <div class="btns2">
                  {#if online(f)}
                    <button disabled={busy(n.user)} title={RESTART} onclick={() => runJob(n.user, ['restart', 'forger'], `Restart the forger? ${RESTART}`)}>Restart forger…</button>
                    <button class="danger" disabled={busy(n.user)} onclick={() => runJob(n.user, ['stop', 'forger'], 'Stop the forger? The validator forges no blocks until it starts again.')}>Stop forger…</button>
                  {:else if n.secret && online(r)}
                    <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['start', 'forger'])}>Start forger</button>
                  {/if}
                  {#if !oldTool(n)}
                    <button disabled={busy(n.user)} title={"The validator's passphrase the forger signs with: write-only"} onclick={() => (dlg = { kind: 'passphrase', user: n.user, node: n })}>{n.secret ? 'Replace passphrase…' : 'Set passphrase…'}</button>
                  {/if}
                  {#if n.secret}
                    <button class="danger" disabled={busy(n.user)} onclick={() => runJob(n.user, ['secret-clear'], 'Clear the forging passphrase? The forger stops forging for this validator once it restarts.')}>Clear passphrase…</button>
                  {/if}
                </div>
              </div>
              {/if}
              {#if n.tool}
              <div class="group">
                <h3>Maintenance</h3>
                <div class="btns2">
                  <button disabled={busy(n.user)} onclick={() => runJob(n.user, ['update', 'check'])}>Check for updates</button>
                  {#if safe(n) && online(r) && online(f)}
                    <button disabled={busy(n.user)} title="ccontrol restart safe: waits for a long enough gap between forging slots" onclick={() => runJob(n.user, ['restart', 'safe'], 'Restart Core between forging slots?')}>Safe restart…</button>
                  {/if}
                </div>
              </div>
              {/if}
            </div>
            <p class="faint small foot">Installing, removing, system updates, a Node.js switch, a database clear or a rollback need sudo or care: run them as {n.user} in a terminal, e.g. <code>ccontrol system update</code>.</p>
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
        <div class="grid"><C3TbwCards tbw={t} now={nowS} {admin} busy={busy(t.user)} run={(a) => tbwJob(t.user, a)} onlogs={() => (logsFor = { user: t.user, selected: ['tbw', 'pay'] })} /></div>
      </section>
    {/each}
  {/if}
</div>

{#if dlg}
  {@const d = dlg}
  <ArkDialog
    kind={d.kind}
    user={d.user}
    validator={d.node?.validator_source === 'page' ? d.node.validator_name : ''}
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
  <IceJobCard job={shownJob} user={jobFor.user} network="ark" label="ARK" base="/ark" {command} now={nowS} onclose={() => (jobFor = null)} onchange={(m) => (m && flash(m.cls, m.text), load())} />
{/if}

{#if logsFor}
  <IceLogs
    user={logsFor.user}
    network="ARK"
    url="/ark/logs"
    sources={[{ id: 'relay', label: 'relay' }, { id: 'forger', label: 'forger' }, { id: 'errors', label: 'errors' }, ...(ov?.tbw.some((t) => t.user === logsFor!.user) ? [{ id: 'tbw', label: 'tbw' }, { id: 'pay', label: 'pay' }] : []), ...(ov?.gateway ? [{ id: 'ark-gateway', label: 'ark-gateway' }] : [])]}
    selected={logsFor.selected}
    from={ov?.gateway ? "from pm2's log files and the journal" : "from pm2's log files"}
    onclose={() => (logsFor = null)}
  />
{/if}

{#if tv.open}
  <JobPopup job={tv.shown(ov?.job)} title="Job" onclose={() => tv.close(ov?.job)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 12px; margin-bottom: 12px; }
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
  .jobbar { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 12px; }
  .upd { display: flex; flex-wrap: wrap; gap: 4px 16px; flex: 1; min-width: 0; }
  .upd > span { white-space: nowrap; }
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
