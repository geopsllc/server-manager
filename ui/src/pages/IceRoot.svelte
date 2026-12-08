<script lang="ts">
  /** Heartwood (IceRoot) nodes on this server: live status, and the bundled node
   * tool's commands, run as the node's account in a terminal. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import ContainerTerminal from '../lib/ContainerTerminal.svelte';
  import { bytes, duration } from '../lib/format';
  import type { IceNode, IceOverview, Me } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<IceOverview | null>(null);
  let err = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let nowS = $state(Math.floor(Date.now() / 1000));
  // The node tool running in the terminal panel.
  let term = $state<{ user: string; network: string; args: string[]; key: number } | null>(null);

  // Setup form.
  let setupUser = $state('');
  let setupNet = $state('testnet');
  let showSetup = $state(false);

  // Per-node form inputs (keyed by user/network).
  let roleSel = $state<Record<string, string>>({});
  let logSel = $state<Record<string, string>>({});
  let address = $state<Record<string, string>>({});
  let relays = $state<Record<string, string>>({});
  let forgerIp = $state<Record<string, string>>({});
  let tag = $state<Record<string, string>>({});
  let backupDb = $state<Record<string, boolean>>({});
  let level = $state<Record<string, string>>({});
  let levelWhere = $state<Record<string, string>>({});

  const load = () =>
    api<IceOverview>('/iceroot')
      .then((o) => {
        ov = o;
        err = '';
        if (!setupUser) setupUser = o.accounts[0] ?? '';
      })
      .catch((e) => (err = e instanceof ApiError ? e.message : String(e)));

  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    const tick = () => {
      t = setTimeout(() => {
        nowS = Math.floor(Date.now() / 1000);
        if (document.visibilityState === 'visible') load().finally(tick);
        else tick();
      }, ov?.job?.running ? 1500 : 3000);
    };
    tick();
    return () => clearTimeout(t);
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 8000 : 4000);
  }

  const key = (n: IceNode) => `${n.user}/${n.network}`;

  function run(user: string, network: string, args: string[], sure?: string) {
    if (sure && !confirm(sure)) return;
    term = { user, network, args, key: Date.now() };
  }
  const runOn = (n: IceNode, args: string[], sure?: string) => run(n.user, n.network, args, sure);

  function closeTerm() {
    term = null;
    load();
  }

  let termPath = $derived(
    term ? `/api/iceroot/terminal?user=${encodeURIComponent(term.user)}&network=${encodeURIComponent(term.network)}&args=${encodeURIComponent(JSON.stringify(term.args))}` : '',
  );

  async function installTools() {
    try {
      const r = await post<{ message?: string }>('/iceroot/tools');
      if (r?.message) flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      load();
    }
  }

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
  const relayRole = (n: IceNode) => n.node_key || !!unitOf(n, 'relay');
  const forgerRole = (n: IceNode) => n.forger_config || !!unitOf(n, 'forger') || !!unitOf(n, 'forger-first');
  const forgerUnit = (n: IceNode) => unitOf(n, 'forger') ?? unitOf(n, 'forger-first');
  const shortKey = (k: string) => (k.length > 20 ? `${k.slice(0, 10)}…${k.slice(-8)}` : k);

  function health(n: IceNode): { cls: string; text: string } {
    const r = unitOf(n, 'relay');
    if (relayRole(n)) {
      if (r?.active === 'failed') return { cls: 'bad', text: 'Relay failed' };
      if (r && r.active !== 'active') return { cls: 'bad', text: 'Relay stopped' };
      if (!n.chain) return { cls: 'bad', text: 'Node API not answering' };
      if (!n.chain.genesis_ok) return { cls: 'bad', text: 'Wrong chain' };
      if (!n.chain.synced) return { cls: 'warn', text: 'Syncing' };
    }
    const f = forgerUnit(n);
    if (forgerRole(n) && f && f.active !== 'active') return { cls: 'bad', text: 'Forger stopped' };
    if (n.doctor && n.doctor.code >= 2) return { cls: 'bad', text: 'Doctor reports failures' };
    if (n.validator?.jailed) return { cls: 'bad', text: 'Validator jailed' };
    if (n.doctor?.code === 1) return { cls: 'warn', text: 'Doctor reports warnings' };
    return { cls: 'ok', text: 'Healthy' };
  }

  function configureForger(n: IceNode) {
    const a = (address[key(n)] ?? n.address).trim();
    if (!a) return flash('bad', 'Enter the validator address (tice1…).');
    const args = ['configure-forger', '--address', a];
    for (const r of (relays[key(n)] ?? '').split(/[\s;]+/).filter(Boolean)) args.push('--relay', r);
    runOn(n, args);
  }
  function upgrade(n: IceNode) {
    const args = ['upgrade'];
    const t = (tag[key(n)] ?? '').trim();
    if (t) args.push('--tag', t);
    if (backupDb[key(n)]) args.push('--backup-db');
    runOn(n, args, `Upgrade Heartwood for ${n.user}? The forger and relay stop while the binary is replaced.`);
  }
  function setLevel(n: IceNode) {
    const args = ['log-level'];
    const l = level[key(n)] ?? '';
    if (l) args.push(l);
    const w = levelWhere[key(n)] ?? '';
    if (l && w) args.push(w);
    runOn(n, args);
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>IceRoot</h1>
      <p>
        Heartwood nodes on this server{#if ov}{' · '}{ov.nodes.length || 'none'}{ov.nodes.length === 1 ? ' node' : ov.nodes.length ? ' nodes' : ''}{' · '}node tool {ov.tool_version}{/if}
      </p>
    </div>
    {#if admin && ov?.nodes.length}
      <button onclick={() => (showSetup = !showSetup)}>{showSetup ? 'Close' : 'Add a node…'}</button>
    {/if}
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
        <span>The node tool needs <span class="mono">{ov.missing_tools.join(', ')}</span>, which {ov.missing_tools.length === 1 ? "isn't" : "aren't"} installed.</span>
        <button class="primary sm" onclick={installTools}>Install</button>
      </div>
    {/if}
    {#if ov.job && (ov.job.running || ov.job.ok === false)}
      <div class="grid">
        <Card title={ov.job.title} icon="updates" span={12}>
          <div class="log">{#each ov.job.log.slice(-14) as l}<div class:cmd={l.startsWith('$ ')}>{l}</div>{/each}</div>
          <p class={ov.job.running ? 'muted' : 'bad-text'}>{ov.job.running ? 'Working…' : 'Failed; see the log above.'}</p>
        </Card>
      </div>
    {/if}

    {#if !ov.nodes.length || showSetup}
      <div class="grid">
        <Card title={ov.nodes.length ? 'Add a node' : 'No node on this server yet'} icon="snow" span={12}>
          <p class="muted small">
            The node tool runs as the account you pick (never as root), in a terminal here, so you can answer its questions. It installs a verified Heartwood release into that account, creates the node key and its passphrase file, a systemd user service, lingering, and opens the P2P port in ufw if you agree.
          </p>
          <div class="form">
            <label>
              Account
              <select bind:value={setupUser}>
                {#each ov.accounts as a}<option value={a}>{a}</option>{/each}
              </select>
            </label>
            <label>
              Network
              <select bind:value={setupNet}>
                {#each ov.networks as n}<option value={n}>{n}</option>{/each}
              </select>
            </label>
            <div class="btns">
              <button disabled={!setupUser} onclick={() => run(setupUser, setupNet, ['check'])}>Check this host</button>
              <button class="primary" disabled={!setupUser || ov.missing_tools.length > 0} onclick={() => run(setupUser, setupNet, ['install-relay'])}>Install relay</button>
              <button disabled={!setupUser || ov.missing_tools.length > 0} onclick={() => run(setupUser, setupNet, ['install-forger-host'])} title="Split setup: only the binary and config, for a forger whose relays run elsewhere">Install forger-only host</button>
            </div>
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
          {#if n.version}<span class="faint mono small">{n.version}</span>{/if}
          {#if !n.binary}<span class="pill bad">heartwood not installed</span>{/if}
          {#if !n.linger}<span class="pill warn" title="Without lingering, the account's services stop when it logs out">no linger</span>{/if}
        </div>

        <div class="grid">
          {#if relayRole(n)}
            <Card title="Relay" icon="server" span={3}>
              <div class="big"><span class="pill {unitCls(ru?.active)}">{ru ? ru.active : 'no service'}</span></div>
              <dl>
                {#if ru?.active === 'active'}<dt>Up</dt><dd>{since(ru.since)}</dd>{:else if ru?.since}<dt>Since</dt><dd>{since(ru.since)} ago</dd>{/if}
                {#if ru}<dt>Restarts</dt><dd class:warn-text={ru.restarts > 0}>{ru.restarts}</dd><dt>At boot</dt><dd>{ru.enabled || '—'}</dd>{/if}
                <dt>Peers</dt><dd>{n.peers_in} in · {n.peers_out} out</dd>
              </dl>
            </Card>
            <Card title="Sync" icon="refresh" span={3}>
              {#if n.chain}
                <div class="big num">{num(n.chain.height)}</div>
                <dl>
                  <dt>State</dt><dd><span class="pill {n.chain.synced ? 'ok' : 'warn'}">{n.chain.synced ? 'synced' : n.chain.stage || 'syncing'}</span></dd>
                  {#if !n.chain.synced && n.chain.target}<dt>Target</dt><dd>{num(n.chain.target)}</dd>{/if}
                  <dt>Last block</dt><dd class="{blockAgeCls(n)}-text">{blockAge(n)}</dd>
                  <dt>Chain</dt><dd>{#if n.chain.genesis_ok}<span class="ok-text">{n.chain.chain_id} ✓</span>{:else}<span class="bad-text">wrong genesis / id {n.chain.chain_id}</span>{/if}</dd>
                </dl>
              {:else}
                <p class="bad-text small">{n.chain_error || 'No answer from the node API.'}</p>
              {/if}
            </Card>
            <Card title="Finality" icon="shield" span={3}>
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
            <div class="big num">{n.cpu.toFixed(1)}%</div>
            <dl>
              <dt>Memory</dt><dd>{bytes(n.mem)}</dd>
              <dt>Database</dt><dd>{n.data_size != null ? bytes(n.data_size) : '…'}</dd>
              <dt>Disk free</dt><dd class:warn-text={diskPct(n) > 85}>{bytes(n.disk_free)} of {bytes(n.disk_total)}</dd>
            </dl>
            <div class="bar"><div style:width="{diskPct(n)}%" class:warn={diskPct(n) > 85}></div></div>
          </Card>

          <Card title="Validator" icon="star" span={6}>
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
              {#if n.address}<dt>Address</dt><dd class="mono small addr">{n.address}</dd>{/if}
              {#if forgerRole(n)}
                <dt>Forger</dt><dd><span class="pill {unitCls(fu?.active)}">{fu ? `${fu.role === 'forger-first' ? 'first start: ' : ''}${fu.active}` : 'not running'}</span>{#if fu?.active === 'active'}<span class="faint"> · up {since(fu.since)}</span>{/if}</dd>
                <dt>Signing record</dt><dd class:ok-text={n.signing_record === 'signed'}>{n.signing_record}</dd>
                {#if n.forger_relays.length}<dt>Relays</dt><dd class="mono small">{n.forger_relays.join(', ')}</dd>{/if}
              {/if}
              <dt>Keys</dt><dd>{n.node_key ? 'node' : ''}{n.node_key && n.consensus_key ? ' · ' : ''}{n.consensus_key ? 'consensus' : ''}{!n.node_key && !n.consensus_key ? 'none' : ''}</dd>
            </dl>
          </Card>

          <Card title="Doctor" icon="activity" span={6}>
            {#snippet extra()}<button class="ghost sm" onclick={() => runOn(n, ['doctor'])}>Run now</button>{/snippet}
            {#if n.doctor}
              <div class="vhead"><span class="pill {doctorCls(n.doctor.code)}">{doctorText(n.doctor.code)}</span><span class="muted small">{n.doctor.summary}</span><span class="faint small">· {since(n.doctor.at)} ago</span></div>
              {#if n.doctor.lines.length}
                <div class="log small">{#each n.doctor.lines as l}<div class:bad-text={l.startsWith('FAIL')} class:warn-text={l.startsWith('WARN')}>{l}</div>{/each}</div>
              {/if}
            {:else}
              <p class="muted small">{n.binary ? 'Running heartwood doctor in the background…' : 'Heartwood is not installed.'}</p>
            {/if}
          </Card>

          <Card title="Manage" icon="services" span={12}>
            <div class="groups">
              <div class="group">
                <h3>Services</h3>
                <div class="row">
                  <select bind:value={roleSel[key(n)]}>
                    <option value="all">relay + forger</option>
                    <option value="relay">relay</option>
                    <option value="forger">forger</option>
                  </select>
                  <button onclick={() => runOn(n, ['start', roleSel[key(n)] ?? 'all'])}>Start</button>
                  <button onclick={() => runOn(n, ['restart', roleSel[key(n)] ?? 'all'], `Restart the ${roleSel[key(n)] === 'all' || !roleSel[key(n)] ? 'relay and forger' : roleSel[key(n)]} of ${n.user}?`)}>Restart</button>
                  <button class="danger" onclick={() => runOn(n, ['stop', roleSel[key(n)] ?? 'all'], `Stop the ${roleSel[key(n)] === 'all' || !roleSel[key(n)] ? 'relay and forger' : roleSel[key(n)]} of ${n.user}? A stopped forger misses its slots.`)}>Stop</button>
                </div>
                <div class="row">
                  <select bind:value={logSel[key(n)]}>
                    <option value="">all logs</option>
                    <option value="relay">relay</option>
                    <option value="forger">forger</option>
                    <option value="first">first start</option>
                  </select>
                  <button onclick={() => runOn(n, ['logs', ...(logSel[key(n)] ? [logSel[key(n)]] : [])])}>Follow logs</button>
                  <button onclick={() => runOn(n, ['status'])}>Status</button>
                </div>
              </div>

              <div class="group">
                <h3>Validator</h3>
                <div class="row">
                  <button disabled={n.consensus_key} title={n.consensus_key ? 'A consensus key exists' : ''} onclick={() => runOn(n, ['consensus-key'])}>Create consensus key</button>
                  <button onclick={() => runOn(n, ['keys'])}>Show keys</button>
                  {#if relayRole(n)}<button onclick={() => runOn(n, ['node-id'])}>Node id</button>{/if}
                </div>
                <div class="row">
                  <input class="mono grow" placeholder="tice1… validator address" value={address[key(n)] ?? n.address} oninput={(e) => (address[key(n)] = e.currentTarget.value)} spellcheck="false" />
                </div>
                <div class="row">
                  <input class="mono grow" placeholder="relays IP,PORT,NODE_ID (blank = this box)" bind:value={relays[key(n)]} spellcheck="false" />
                  <button onclick={() => configureForger(n)}>Configure forger</button>
                </div>
                <div class="row">
                  <button disabled={!n.forger_config || n.signing_record !== 'none'} title={n.signing_record !== 'none' ? 'A signing record exists: use Enable forger service' : 'Once, for a validator that has never signed'} onclick={() => runOn(n, ['forger-first-start'])}>First start</button>
                  <button disabled={!n.forger_config || n.signing_record === 'none'} onclick={() => runOn(n, ['forger-enable'])}>Enable forger service</button>
                </div>
                {#if relayRole(n)}
                  <div class="row">
                    <input class="mono grow" placeholder="forger IP (split hosts)" bind:value={forgerIp[key(n)]} spellcheck="false" />
                    <button disabled={!forgerIp[key(n)]?.trim()} onclick={() => runOn(n, ['allow-forger', forgerIp[key(n)].trim()])}>Allow forger</button>
                  </div>
                {/if}
              </div>

              <div class="group">
                <h3>Maintenance</h3>
                <div class="row">
                  <input class="mono grow" placeholder="tag (blank = newest)" bind:value={tag[key(n)]} spellcheck="false" />
                  <label class="check"><input type="checkbox" bind:checked={backupDb[key(n)]} /> copy DB</label>
                  <button onclick={() => upgrade(n)}>Upgrade</button>
                </div>
                <div class="row">
                  <select bind:value={level[key(n)]}>
                    <option value="">show levels</option>
                    {#each ['debug', 'info', 'notice', 'warning', 'error', 'critical'] as l}<option value={l}>{l}</option>{/each}
                  </select>
                  <select bind:value={levelWhere[key(n)]} disabled={!level[key(n)]}>
                    <option value="">console</option>
                    <option value="--file">log file</option>
                    <option value="--all">both</option>
                  </select>
                  <button onclick={() => setLevel(n)}>Log level</button>
                </div>
                <div class="row">
                  <button onclick={() => runOn(n, ['backup'])}>Back up keys + config</button>
                  <button onclick={() => runOn(n, ['fix-perms'])}>Fix permissions</button>
                  <button onclick={() => runOn(n, ['check'])}>Check host</button>
                </div>
              </div>
            </div>
          </Card>
        </div>
      </section>
    {/each}
  {/if}
</div>

{#if term}
  <div class="backdrop" role="presentation">
    <div class="term">
      <div class="term-head">
        <span class="mono small"><span class="faint">{term.user}$</span> iceroot-node {term.args.join(' ')}</span>
        <button class="ghost sm" onclick={closeTerm}><Icon name="x" size={15} /> Close</button>
      </div>
      {#key term.key}
        <div class="term-body"><ContainerTerminal name={term.user} path={termPath} what="command" /></div>
      {/key}
    </div>
  </div>
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 12px; margin-bottom: 12px; }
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
  .addr { font-size: 11.5px; }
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
  .log .cmd { color: var(--accent); }
  .form { display: flex; align-items: flex-end; gap: 12px; flex-wrap: wrap; margin-top: 10px; }
  .form label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  .btns { display: flex; gap: 8px; flex-wrap: wrap; }
  .groups { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 18px; }
  @media (max-width: 1100px) { .groups { grid-template-columns: 1fr; } }
  .group h3 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .row { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; margin-bottom: 8px; }
  .grow { flex: 1; min-width: 140px; }
  .check { display: flex; align-items: center; gap: 5px; font-size: 12.5px; color: var(--muted); white-space: nowrap; }
  .banner { display: flex; align-items: center; gap: 10px; padding: 10px 14px; margin: 0 0 12px; border-radius: var(--radius-sm); background: var(--accent-dim); font-size: 13px; border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .banner :global(svg) { color: var(--accent); flex: none; }
  .banner span { flex: 1; }
  .banner.bad { background: var(--bad-dim); border-color: color-mix(in srgb, var(--bad) 35%, transparent); }
  .banner.bad :global(svg) { color: var(--bad); }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .term { width: min(1100px, calc(100vw - 40px)); height: min(680px, calc(100vh - 60px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; display: flex; flex-direction: column; overflow: hidden; }
  .term-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 10px 14px; border-bottom: 1px solid var(--border); }
  .term-body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; max-width: min(720px, 90vw); }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
