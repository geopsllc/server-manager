<script lang="ts" module>
  export type IceKind = 'install' | 'consensus' | 'configure' | 'first' | 'enable' | 'allow' | 'upgrade' | 'rollback' | 'level' | 'service';
  export interface IceTarget {
    user: string;
    network: string;
    address: string;
    relay: boolean;
    p2p_port: number;
    firewall: string;
    /** Heartwood's installed and newest release, from root-control's update check. */
    heartwood?: { installed: string; available: string } | null;
    /** none | present | signed */
    signing_record?: string;
  }
</script>

<script lang="ts">
  /** One root-control command, asked as a dialog; the agent then runs it as a job
   * (answering yes to the tool's own questions, which this dialog asked). */
  import { onMount, untrack } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';

  let {
    kind,
    node = null,
    accounts = [],
    toolUsers = [],
    networks = [],
    service = 'restart',
    onclose,
    onstarted,
  }: {
    kind: IceKind;
    node?: IceTarget | null;
    accounts?: string[];
    /** Accounts that have root-control; for the others, installing clones it first. */
    toolUsers?: string[];
    networks?: string[];
    service?: 'start' | 'stop' | 'restart';
    onclose: () => void;
    onstarted: (user: string, network: string) => void;
  } = $props();

  let busy = $state(false);
  let error = $state('');
  let first = $state<HTMLElement>();
  onMount(() => first?.focus());

  // install
  // Initial values only: the dialog is created afresh each time.
  const init = untrack(() => ({ user: node?.user ?? accounts[0] ?? '', network: node?.network ?? networks[0] ?? 'testnet', address: node?.address ?? '', relay: !!node?.relay }));
  let user = $state(init.user);
  let network = $state(init.network);
  let hostKind = $state<'relay' | 'forger-host'>('relay');
  // passphrases (node key on install, consensus key)
  let passMode = $state<'generate' | 'type'>('generate');
  let pass1 = $state('');
  let pass2 = $state('');
  // configure
  let address = $state(init.address);
  let relayMode = $state<'here' | 'remote'>(init.relay ? 'here' : 'remote');
  let relays = $state([{ ip: '', port: '17668', id: '' }]);
  // first start
  let neverSigned = $state(false);
  let force = $state(false);
  // allow forger
  let forgerIp = $state('');
  // upgrade
  let tag = $state('');
  let backupDb = $state(false);
  let rollback = $state(untrack(() => kind === 'rollback'));
  let syncWait = $state('');
  // log level
  let level = $state('info');
  let where = $state<'' | '--file' | '--all'>('');
  let restart = $state(true);
  // service
  let role = $state<'all' | 'relay' | 'forger'>('all');

  const port = $derived(node?.p2p_port || 17668);
  const passKind = $derived(kind === 'consensus' ? 'consensus' : 'node');
  const needsPass = $derived(kind === 'consensus' || (kind === 'install' && hostKind === 'relay'));
  const passFile = $derived(`~/heartwood-${network}-${passKind}.pass`);
  const needsTool = $derived(kind === 'install' && !!user && !toolUsers.includes(user));

  const ipOk = (s: string) => /^(\d{1,3}(\.\d{1,3}){3}|[0-9a-fA-F:]+:[0-9a-fA-F:.]*)$/.test(s.trim());
  const addrOk = (s: string) => /^tice1[0-9a-z]{20,}$/.test(s.trim());

  const titles: Record<IceKind, string> = {
    install: 'Add a node',
    consensus: 'Create the consensus key',
    configure: 'Configure the forger',
    first: 'First start of the forger',
    enable: 'Enable the forger service',
    allow: 'Allow a forger',
    upgrade: 'Update Heartwood',
    rollback: 'Roll back Heartwood',
    level: 'Log level',
    service: '',
  };
  const svcWhat = $derived(role === 'all' ? 'relay and forger' : role);
  const title = $derived(kind === 'service' ? `${service[0].toUpperCase()}${service.slice(1)} the ${svcWhat}` : titles[kind]);

  /** The command line, or an error to show. */
  function build(): string[] | string {
    switch (kind) {
      case 'install':
        if (!user) return 'Pick an account.';
        return [...(needsTool ? ['tool-install'] : []), hostKind === 'relay' ? 'install-relay' : 'install-forger-host'];
      case 'consensus':
        return ['consensus-key'];
      case 'configure': {
        if (!addrOk(address)) return 'Enter the validator address (tice1…).';
        const args = ['configure-forger', '--address', address.trim()];
        if (relayMode === 'remote') {
          const rs = relays.filter((r) => r.ip.trim() || r.id.trim());
          if (!rs.length) return 'Add at least one relay.';
          for (const r of rs) {
            if (!ipOk(r.ip)) return `${r.ip || 'A relay'} isn't a plain IP address; host names aren't accepted.`;
            const p = Number(r.port);
            if (!Number.isInteger(p) || p < 1 || p > 65535) return `Bad port for ${r.ip}.`;
            if (!/^[A-Za-z0-9]{20,}$/.test(r.id.trim())) return `Enter the node id of ${r.ip} (its "Node id" on the relay host).`;
            args.push('--relay', `${r.ip.trim()},${p},${r.id.trim()}`);
          }
        }
        return args;
      }
      case 'first':
        if (!neverSigned) return 'Confirm that this validator has never signed.';
        return ['forger-enable', '--never-signed'];
      case 'enable':
        return node?.signing_record === 'present' ? (force ? ['forger-enable', '--force'] : 'Confirm that the signing record is right.') : ['forger-enable'];
      case 'allow':
        if (!ipOk(forgerIp)) return 'Enter the forger host\'s IP address.';
        return ['allow-forger', forgerIp.trim()];
      case 'upgrade':
      case 'rollback': {
        const args = ['update', 'core'];
        if (rollback) return [...args, '--rollback'];
        if (tag.trim()) {
          if (!/^[A-Za-z0-9._-]+$/.test(tag.trim())) return 'Bad tag.';
          args.push('--tag', tag.trim());
        }
        if (backupDb) args.push('--backup-db');
        if (syncWait.trim()) {
          if (!/^\d+$/.test(syncWait.trim())) return 'The sync wait is in whole seconds.';
          args.push('--sync-wait', syncWait.trim());
        }
        return args;
      }
      case 'level': {
        const args = ['log-level', level];
        if (where) args.push(where);
        if (!restart) args.push('--no-restart');
        return args;
      }
      case 'service':
        return [service, role];
    }
  }

  function check() {
    run(['check']);
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    const args = build();
    if (typeof args === 'string') {
      error = args;
      return;
    }
    let passphrase: string | undefined;
    if (needsPass && passMode === 'type') {
      if (pass1.length < 12) return void (error = 'The passphrase needs 12 characters or more.');
      if (pass1 !== pass2) return void (error = "The passphrases don't match.");
      passphrase = pass1;
    }
    run(args, passphrase);
  }

  async function run(args: string[], passphrase?: string) {
    busy = true;
    error = '';
    try {
      const r = await post<{ message?: string }>('/iceroot/job', { user, network, args, passphrase, pass_kind: passphrase ? passKind : '' });
      onstarted(user, network);
      onclose();
    } catch (err) {
      error = err instanceof ApiError ? err.message : String(err);
    } finally {
      busy = false;
    }
  }

  const danger = $derived(kind === 'service' && service === 'stop');
  const go = $derived(
    kind === 'install' ? 'Install' : kind === 'service' ? title.split(' ')[0] : (kind === 'upgrade' || kind === 'rollback') ? (rollback ? 'Roll back' : 'Update') : kind === 'first' ? 'Start the forger' : kind === 'level' ? 'Set level' : kind === 'allow' ? 'Allow' : kind === 'enable' ? 'Enable' : kind === 'configure' ? 'Configure' : 'Create',
  );
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={submit}>
    <h2><Icon name="snow" size={17} /> {title}{#if node}<span class="faint"> · {node.user} on {node.network}</span>{/if}</h2>

    {#if kind === 'install'}
      <p class="muted">root-control runs as the account (never as root). It downloads a verified Heartwood release, checks its signature and hashes, and installs it into that account with its config, keys and a systemd user service that keeps running after logout.</p>
      <div class="row2">
        <label>
          Account
          <select bind:this={first} bind:value={user}>
            {#each accounts as a}<option value={a}>{a}</option>{/each}
          </select>
        </label>
        <label>
          Network
          <select bind:value={network}>
            {#each networks as n}<option value={n}>{n}</option>{/each}
          </select>
        </label>
      </div>
      {#if !accounts.length}<p class="err">No regular account with a login shell: create one on the Users page first.</p>{/if}
      {#if needsTool}
        <div class="note">
          <Icon name="download" size={15} />
          <span>{user} doesn't have root-control yet. It's cloned first, as {user}, from <span class="mono">github.com/geopsllc/root-control</span> into <span class="mono">~/root-control</span>, with the <span class="mono">rcontrol</span> alias in <span class="mono">~/.bashrc</span>.</span>
        </div>
      {/if}
      <div class="choices">
        <label class="choice" class:on={hostKind === 'relay'}>
          <input type="radio" bind:group={hostKind} value="relay" />
          <span><strong>Relay</strong><br /><span class="hint">A full node. A forger can run beside it later, on the same account.</span></span>
        </label>
        <label class="choice" class:on={hostKind === 'forger-host'}>
          <input type="radio" bind:group={hostKind} value="forger-host" />
          <span><strong>Forger-only host</strong><br /><span class="hint">Only the binary and config, for a forger whose relays run on other hosts.</span></span>
        </label>
      </div>
      {#if hostKind === 'relay'}
        <div class="note">
          <Icon name="shield" size={15} />
          <span>Other nodes reach the relay on <span class="mono">{port}/tcp</span>. Server Manager doesn't change the firewall; if ufw is on, open the port yourself:<br /><code>sudo ufw allow {port}/tcp</code><br /><span class="hint">The API port, {port + 1}, stays local.</span></span>
        </div>
      {/if}
    {:else if kind === 'consensus'}
      <p class="muted">The consensus key signs blocks for the validator. It's created as <span class="mono">consensus-1.key</span> in the account's Heartwood config, at 0600. Then register in the IceRoot wallet's Validator tab with this key and the node key.</p>
    {:else if kind === 'configure'}
      <p class="muted">Writes <span class="mono">validators.json</span> with <span class="mono">heartwood config forger</span>. Do this once the registration is on chain, then check that the key id in the log equals the registered consensus key.</p>
      <label>
        Validator address
        <input bind:this={first} class="mono" placeholder="tice1…" bind:value={address} spellcheck="false" autocomplete="off" />
      </label>
      <div class="choices">
        {#if node?.relay}
          <label class="choice" class:on={relayMode === 'here'}>
            <input type="radio" bind:group={relayMode} value="here" />
            <span><strong>This relay</strong><br /><span class="hint mono">127.0.0.1:{port}</span></span>
          </label>
        {/if}
        <label class="choice" class:on={relayMode === 'remote'}>
          <input type="radio" bind:group={relayMode} value="remote" />
          <span><strong>Relays on other hosts</strong><br /><span class="hint">One to three, by IP. Each relay host must allow this forger.</span></span>
        </label>
      </div>
      {#if relayMode === 'remote'}
        <div class="relays">
          <span class="hint">IP</span><span class="hint">Port</span><span class="hint">Node id</span><span></span>
          {#each relays as r, i}
            <input class="mono" placeholder="203.0.113.10" bind:value={r.ip} spellcheck="false" />
            <input class="mono" bind:value={r.port} inputmode="numeric" />
            <input class="mono" placeholder="the relay's node id" bind:value={r.id} spellcheck="false" />
            <button type="button" class="ghost sm" disabled={relays.length === 1} onclick={() => relays.splice(i, 1)} aria-label="Remove"><Icon name="x" size={14} /></button>
          {/each}
        </div>
        {#if relays.length < 3}<button type="button" class="ghost sm add" onclick={() => relays.push({ ip: '', port: '17668', id: '' })}><Icon name="plus" size={14} /> Add a relay</button>{/if}
        <p class="hint">The docs advise a private link, such as WireGuard, between the forger and its relays.</p>
      {/if}
    {:else if kind === 'first'}
      <p class="muted">Runs <span class="mono">root-control forger-enable --never-signed</span>: installs <span class="mono">heartwood-{node?.network}-forger.service</span>, enabled at boot, for a validator with no signing record. The forger waits for a synced relay and signs once the validator holds a seat and its slot comes; that first signature writes the signing record. Nothing else to switch afterwards.</p>
      <label class="check danger-box">
        <input type="checkbox" bind:checked={neverSigned} />
        <span>This validator has never signed on this chain, and no other forger uses this consensus key. <span class="hint">Two forgers signing with one key, or a forger without its signing record, can sign twice and get the validator jailed.</span></span>
      </label>
    {:else if kind === 'enable'}
      <p class="muted">Runs <span class="mono">root-control forger-enable</span>: installs or rewrites <span class="mono">heartwood-{node?.network}-forger.service</span> from the signing record, enabled at boot (a unit from the first start loses its <span class="mono">--never-signed</span>), and restarts the forger.</p>
      {#if node?.signing_record === 'present'}
        <label class="check danger-box">
          <input type="checkbox" bind:checked={force} />
          <span>The signing record shows no signature yet, and I know it's this validator's. <span class="hint">Passes --force. If in doubt, wait for the first signature.</span></span>
        </label>
      {/if}
    {:else if kind === 'allow'}
      <p class="muted">Adds a forger on another host to this relay's allowed forgers, so it can connect. The relay restarts to pick it up.</p>
      <label>
        Forger host IP
        <input bind:this={first} class="mono" placeholder="203.0.113.20" bind:value={forgerIp} spellcheck="false" />
      </label>
    {:else if kind === 'upgrade' || kind === 'rollback'}
      {#if node?.heartwood?.installed || node?.heartwood?.available}
        <p class="vers">Installed <span class="mono">{node.heartwood.installed || '—'}</span> · newest <span class="mono">{node.heartwood.available || '—'}</span></p>
      {/if}
      <label class="check"><input type="checkbox" bind:checked={rollback} /> Roll back to the previous binary <span class="hint">(heartwood.prev, kept by the last update)</span></label>
      {#if rollback}
        <p class="muted">Runs <span class="mono">root-control update core --rollback</span>: puts the previous Heartwood back and restarts the running roles. A forger that was stopped stays stopped.</p>
      {:else}
      <p class="muted">Runs <span class="mono">root-control update core</span> (nothing happens if that release is installed), which hands over to <span class="mono">heartwood update</span>: it checks the signed release, swaps the binary (keeping the old one as <span class="mono">heartwood.prev</span>), restarts the relay, waits for it to sync, then restarts a forger that was running. The forger misses slots while it's down. Read the release announcement first: it lists activation heights and store layout changes.</p>
      <div class="row2">
        <label>
          Release tag
          <input bind:this={first} class="mono" placeholder="newest (v0.1.0-testnet.3 or later)" bind:value={tag} spellcheck="false" />
        </label>
        <label>
          Sync wait (seconds)
          <input class="mono" placeholder="900" bind:value={syncWait} inputmode="numeric" />
        </label>
      </div>
      <label class="check"><input type="checkbox" bind:checked={backupDb} /> Copy the database first <span class="hint">(stops the node for the copy; needs free space for a second copy)</span></label>
      {/if}
    {:else if kind === 'level'}
      <p class="muted">The console level is what the log viewer shows. The log file level is what the doctor reads; keep it at info or debug.</p>
      <div class="row2">
        <label>
          Level
          <select bind:this={first} bind:value={level}>
            {#each ['debug', 'info', 'notice', 'warning', 'error', 'critical', 'alert', 'emergency'] as l}<option value={l}>{l}</option>{/each}
          </select>
        </label>
        <label>
          Applies to
          <select bind:value={where}>
            <option value="">console</option>
            <option value="--file">log file</option>
            <option value="--all">both</option>
          </select>
        </label>
      </div>
      <label class="check"><input type="checkbox" bind:checked={restart} /> Restart the running relay and forger so it takes effect</label>
    {:else if kind === 'service'}
      <label>
        Which
        <select bind:this={first} bind:value={role}>
          <option value="all">relay and forger</option>
          {#if node?.relay}<option value="relay">relay</option>{/if}
          <option value="forger">forger</option>
        </select>
      </label>
      <p class="muted">
        {#if service === 'stop'}A stopped forger misses its slots; a stopped relay stops serving its peers and forgers.{:else if service === 'restart'}Stops in the order forger, relay and starts relay, then forger. The forger misses slots meanwhile.{:else}Starts in the order relay, then forger.{/if}
      </p>
    {/if}

    {#if needsPass}
      <fieldset>
        <legend>{passKind === 'node' ? 'Node key' : 'Consensus key'} passphrase</legend>
        <div class="checks">
          <label class="check"><input type="radio" bind:group={passMode} value="generate" /> Generate one</label>
          <label class="check"><input type="radio" bind:group={passMode} value="type" /> Type my own</label>
        </div>
        {#if passMode === 'type'}
          <div class="row2">
            <input type="password" autocomplete="new-password" placeholder="Passphrase (12+ characters)" bind:value={pass1} />
            <input type="password" autocomplete="new-password" placeholder="Again" bind:value={pass2} />
          </div>
        {/if}
        <p class="hint">
          Kept in <span class="mono">{passFile}</span> (0600, readable only by the account); Heartwood reads it from there. It's never shown on this page: read it on the server when you register in the wallet. If that file already exists, it's used as it is.
        </p>
      </fieldset>
    {/if}

    {#if error}<div class="err">{error}</div>{/if}
    <div class="actions">
      {#if kind === 'install'}<button type="button" class="ghost left" disabled={busy || !user} onclick={check}>Check this host first</button>{/if}
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
      <button type="submit" class={danger ? 'danger' : 'primary'} disabled={busy || (kind === 'first' && !neverSigned) || (kind === 'enable' && node?.signing_record === 'present' && !force) || (kind === 'install' && !user)}>{busy ? 'Starting…' : go}</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; overflow: auto; padding: 20px 0; }
  .dialog { width: min(600px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); }
  .dialog h2 { margin: 0; font-size: 16px; display: flex; align-items: center; gap: 8px; }
  .dialog h2 :global(svg) { color: var(--accent); }
  .faint { color: var(--faint); font-weight: 400; }
  p { margin: 0; font-size: 13px; }
  .muted { color: var(--muted); }
  .vers { margin: 0; font-size: 13px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  .mono { font-family: var(--mono); }
  code { font-family: var(--mono); font-size: 12px; color: var(--text); background: var(--bg-2); padding: 1px 6px; border-radius: 5px; user-select: all; }
  .choices { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .choice { flex-direction: row; align-items: flex-start; gap: 8px; padding: 10px 12px; border: 1px solid var(--border); border-radius: 10px; cursor: pointer; color: var(--text); font-size: 13px; }
  .choice.on { border-color: color-mix(in srgb, var(--accent) 55%, transparent); background: var(--accent-dim); }
  .choice input { margin-top: 2px; accent-color: var(--accent); }
  .note { display: flex; gap: 10px; align-items: flex-start; padding: 10px 12px; border-radius: 10px; background: var(--bg-2); border: 1px solid var(--border); font-size: 12.5px; color: var(--muted); line-height: 1.6; }
  .note :global(svg) { color: var(--accent); flex: none; margin-top: 2px; }
  fieldset { border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px 12px; margin: 0; display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  legend { font-size: 12.5px; color: var(--text); padding: 0 4px; }
  .checks { display: flex; gap: 20px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); flex: none; }
  .danger-box { align-items: flex-start; padding: 10px 12px; border-radius: 10px; border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent); background: color-mix(in srgb, var(--warn) 8%, transparent); line-height: 1.5; }
  .danger-box input { margin-top: 3px; }
  .relays { display: grid; grid-template-columns: minmax(0, 1.3fr) minmax(0, 0.6fr) minmax(0, 2fr) auto; gap: 6px; align-items: center; }
  .relays input { min-width: 0; width: 100%; box-sizing: border-box; }
  .add { align-self: flex-start; display: inline-flex; align-items: center; gap: 5px; }
  .err { color: var(--bad); white-space: pre-wrap; font-size: 13px; }
  .actions { display: flex; justify-content: flex-end; align-items: center; gap: 8px; }
  .actions .left { margin-right: auto; }
</style>
