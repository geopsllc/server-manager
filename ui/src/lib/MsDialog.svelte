<script lang="ts">
  /** Mainsail's dialogs: install ark-tbw, its settings, its wallet passphrase; the validator
   * mnemonic Mainsail produces blocks with (write-only); the validator this page shows. */
  import { onMount, untrack } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import type { ArkTbwSettings } from './types';

  export type MsDialogKind = 'install' | 'settings' | 'phrase' | 'mnemonic' | 'validator';

  let {
    kind,
    user,
    validator = '',
    settings = null,
    secret = false,
    onclose,
    onstarted,
    onsaved,
  }: {
    kind: MsDialogKind;
    user: string;
    /** For install and validator: the validator name known so far. */
    validator?: string;
    settings?: ArkTbwSettings | null;
    /** For mnemonic: one is set already. */
    secret?: boolean;
    onclose: () => void;
    /** A job was started. */
    onstarted: () => void;
    onsaved?: (text: string) => void;
  } = $props();

  let busy = $state(false);
  let error = $state('');
  let first = $state<HTMLElement>();
  onMount(() => first?.focus());

  const init = untrack(() => ({ ...(settings ?? { api: '', name: validator, enabled: false, memo: '', keep_address: '', every_blocks: 160, min_amount: '0', max_fee: '0.1', share: '50', passphrase: false, sweep: false, include_self: false, can_sweep: false }) }));
  // install
  let name = $state(init.name);
  let api = $state('https://testnet.mainsailhq.com/api');
  let share = $state('50');
  let keep = $state('');
  // settings
  let f = $state<ArkTbwSettings>(init);
  let every = $state(String(init.every_blocks));
  let liveOk = $state(false);
  // phrase, mnemonic
  let phrase = $state('');
  let restartOk = $state(false);

  const nameOk = (s: string) => /^0x[0-9a-fA-F]{40}$/.test(s.trim()) || /^[a-z0-9_]{1,20}$/.test(s.trim());
  const addrOk = (s: string) => /^0x[0-9a-fA-F]{40}$/.test(s.trim());
  const apiOk = (s: string) => /^https?:\/\/[A-Za-z0-9.:/\-_[\]%]+$/.test(s.trim());
  const amountOk = (s: string) => /^\d{1,12}(\.\d{1,18})?$/.test(s.trim());
  const pctOk = (s: string) => /^\d{1,3}(\.\d{1,2})?$/.test(s.trim()) && Number(s) <= 100;
  const words = $derived(phrase.trim().split(/\s+/).filter(Boolean));
  const goingLive = $derived(kind === 'settings' && f.enabled && !settings?.enabled);
  /** Why the sweep can't be switched on, or ''. */
  const noSweep = $derived(
    !f.can_sweep ? 'Needs a newer ark-tbw: update it first.' : f.include_self ? "Can't go with share.include_self = true in the config." : !f.keep_address.trim() ? 'Needs a keep address to send to.' : '',
  );

  const titles: Record<MsDialogKind, string> = { install: 'Install ark-tbw', settings: 'ark-tbw settings', phrase: 'Validator wallet passphrase', mnemonic: 'Validator mnemonic', validator: 'Validator to show' };
  const icons: Record<MsDialogKind, string> = { install: 'users', settings: 'users', phrase: 'key', mnemonic: 'key', validator: 'star' };

  function invalid(): string {
    if (kind === 'install') {
      if (!nameOk(name)) return 'Enter the validator username (lowercase letters, digits, _) or its 0x address.';
      if (api.trim() && !apiOk(api)) return 'The API is an http(s) address, or empty for automatic.';
      if (!pctOk(share)) return 'The voter share is a percentage, 0 to 100.';
      if (keep.trim() && !addrOk(keep)) return 'The keep address is a 0x address, or empty.';
    } else if (kind === 'settings') {
      if (!apiOk(f.api)) return 'The API is an http(s) address.';
      if (!nameOk(f.name)) return 'Enter the validator username or its 0x address.';
      if (!pctOk(f.share)) return 'The voter share is a percentage, 0 to 100, at most 2 decimals.';
      if (new TextEncoder().encode(f.memo).length > 255) return 'The memo is at most 255 bytes.';
      if (f.keep_address.trim() && !addrOk(f.keep_address)) return 'The keep address is a 0x address, or empty.';
      const e = Number(every);
      if (!Number.isInteger(e) || e < 1 || e > 100000) return 'Pay every 1 to 100,000 forged blocks.';
      if (!amountOk(f.min_amount) || !amountOk(f.max_fee)) return 'Amounts are TARK, like 0 or 0.25.';
      if (!/[1-9]/.test(f.max_fee)) return 'The maximum fee must be above zero.';
      if (f.sweep && noSweep) return `Sweeping: ${noSweep[0].toLowerCase()}${noSweep.slice(1)}`;
      if (goingLive && !settings?.passphrase) return 'Set the validator wallet passphrase first: live payouts are signed with it.';
      if (goingLive && !liveOk) return 'Confirm that ark-tbw may send payouts.';
    } else if (kind === 'validator') {
      if (name.trim() && !nameOk(name)) return 'Enter a username (lowercase letters, digits, _) or a 0x address, or leave it empty.';
    } else {
      if (![12, 24].includes(words.length)) return `It's 12 or 24 words; this has ${words.length}.`;
      if (words.some((w) => !/^[a-zA-Z]+$/.test(w))) return 'The words are letters only.';
      if (kind === 'mnemonic' && !restartOk) return 'Confirm the restart.';
    }
    return '';
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = invalid();
    if (error) return;
    busy = true;
    try {
      if (kind === 'install') {
        await post('/mainsail/job', { user, args: ['tbw-install', name.trim(), api.trim() || '-', share.trim(), keep.trim() || '-'] });
        onstarted();
      } else if (kind === 'settings') {
        const s: ArkTbwSettings = { ...f, api: f.api.trim(), name: f.name.trim(), keep_address: f.keep_address.trim(), min_amount: f.min_amount.trim(), max_fee: f.max_fee.trim(), share: f.share.trim(), every_blocks: Number(every) };
        const r = await post<{ message: string }>('/mainsail/tbw/settings', { user, settings: s });
        onsaved?.(r?.message || 'Saved');
      } else if (kind === 'phrase') {
        const r = await post<{ message: string }>('/mainsail/tbw/phrase', { user, phrase: words.join(' ').toLowerCase() });
        phrase = '';
        onsaved?.(r?.message || 'Saved');
      } else if (kind === 'mnemonic') {
        await post('/mainsail/secret', { user, phrase: words.join(' ').toLowerCase() });
        phrase = '';
        onstarted();
      } else {
        const r = await post<{ message: string }>('/mainsail/validator', { user, name: name.trim() });
        onsaved?.(r?.message || 'Saved');
      }
      onclose();
    } catch (err) {
      error = err instanceof ApiError ? err.message : String(err);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={submit} autocomplete="off">
    <h2><Icon name={icons[kind]} size={17} /> {titles[kind]}<span class="faint"> · {user}</span></h2>

    {#if kind === 'install'}
      <p class="muted">Shares each block the validator produces with its voters, by their vote weight, and pays them every so many blocks. It's installed from <span class="mono">github.com/geopsllc/ark-tbw</span> (the Mainsail branch) as {user}: rootless, with a user service and the binary in <span class="mono">~/.local/bin</span>.</p>
      <div class="row2">
        <label>Validator<input bind:this={first} bind:value={name} placeholder="username or 0x…" spellcheck="false" /></label>
        <label>Voter share (%) <span class="hint">the keep is the rest</span><input class="mono" bind:value={share} /></label>
      </div>
      <label>Node API <span class="hint">REST; this node has no local REST API unless you enabled one</span><input class="mono" bind:value={api} spellcheck="false" /></label>
      <label>Keep address <span class="hint">optional: where the keep is paid</span><input class="mono" bind:value={keep} placeholder="0x… (empty: it stays in the validator wallet)" spellcheck="false" /></label>
      <div class="note">
        <Icon name="shield" size={15} />
        <span>It starts in <strong>shadow mode</strong>: every block is split and every payout recorded, nothing is sent. To go live: set the validator wallet's passphrase here, then switch on payouts in Settings.</span>
      </div>
    {:else if kind === 'settings'}
      <p class="muted">Written to <span class="mono">~/.ark-tbw/config.toml</span>. Saving runs <span class="mono">ark-tbw check</span>, then reloads the service. A new voter share applies from the next block (<span class="mono">ark-tbw share set</span>); blocks already processed keep theirs.</p>
      <div class="row2">
        <label>Validator<input bind:this={first} bind:value={f.name} spellcheck="false" /></label>
        <label>Node API<input class="mono" bind:value={f.api} spellcheck="false" /></label>
      </div>
      <div class="row3">
        <label>Voter share (%)<input class="mono" bind:value={f.share} /></label>
        <label>Pay every (forged blocks)<input type="number" min="1" max="100000" bind:value={every} /></label>
        <label>Smallest payout (TARK)<input class="mono" bind:value={f.min_amount} /></label>
      </div>
      <div class="row2 wide">
        <label>Keep address<input class="mono" bind:value={f.keep_address} placeholder="empty: stays in the validator wallet" spellcheck="false" /></label>
        <label>Maximum fee (TARK)<input class="mono" bind:value={f.max_fee} /></label>
      </div>
      <label class="check sweep" class:off={!!noSweep && !f.sweep}>
        <input type="checkbox" bind:checked={f.sweep} disabled={!!noSweep && !f.sweep} />
        <span>
          <strong>Sweep the validator wallet</strong> <span class="hint">{noSweep || 'with every live payout'}</span><br />
          <span class="hint">Each live payout also sends what the wallet holds beyond what is owed to the keep address, in the same transaction. Unpaid rewards and one more block stay.</span>
          <span class="warn-text small">Everything else in the wallet goes too, a stake or coins you sent there included.</span>
        </span>
      </label>
      <label>Payout memo <span class="hint">public, on every payout</span><input bind:value={f.memo} maxlength="255" /></label>
      <div class="choices">
        <label class="choice" class:on={!f.enabled}>
          <input type="radio" bind:group={f.enabled} value={false} />
          <span><strong>Shadow</strong><br /><span class="hint">Splits and records every payout, sends nothing.</span></span>
        </label>
        <label class="choice" class:on={f.enabled}>
          <input type="radio" bind:group={f.enabled} value={true} />
          <span><strong>Live payouts</strong><br /><span class="hint">Sends them from the validator wallet.{settings?.passphrase ? '' : ' Needs its passphrase.'}</span></span>
        </label>
      </div>
      {#if goingLive}
        <label class="check danger-box">
          <input type="checkbox" bind:checked={liveOk} />
          <span>Send real payouts from the validator wallet from now on, including what voters are owed so far. <span class="hint">Run Check first: it shows the wallet the passphrase signs as.</span></span>
        </label>
      {/if}
    {:else if kind === 'phrase'}
      <p class="muted">The 12 or 24 words of the validator's <strong>wallet</strong> (its 0x address, as imported in a wallet) — not the BLS mnemonic Mainsail produces blocks with. ark-tbw signs the payouts with it. It's written to ark-tbw's secret file as {user}, readable only by {user}, and replaces any passphrase there. This page never shows it again.</p>
      {#if settings?.passphrase}<p class="warn-text">A passphrase is already set; this replaces it.</p>{/if}
      <label>
        Wallet passphrase
        <textarea bind:this={first} class="mono" rows="3" bind:value={phrase} spellcheck="false" autocapitalize="off" autocomplete="off"></textarea>
        <span class="hint">{words.length} word{words.length === 1 ? '' : 's'}</span>
      </label>
    {:else if kind === 'mnemonic'}
      <p class="muted">The validator's BIP39 <strong>consensus</strong> mnemonic, that Mainsail produces blocks with — not the wallet passphrase. core-control checks it and writes it to <span class="mono">validators.json</span> as {user} (<span class="mono">ccontrol secret set</span>, reading it on stdin), then restarts Mainsail. This page never shows it again.</p>
      {#if secret}<p class="warn-text">A mnemonic is already set; this replaces it.</p>{/if}
      <label>
        Mnemonic
        <textarea bind:this={first} class="mono" rows="3" bind:value={phrase} spellcheck="false" autocapitalize="off" autocomplete="off"></textarea>
        <span class="hint">{words.length} word{words.length === 1 ? '' : 's'}</span>
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={restartOk} />
        <span>Restart Mainsail with it. <span class="hint">Run one node per validator: two nodes producing with the same key sign twice.</span></span>
      </label>
    {:else}
      <p class="muted">Which validator this page shows for {user}, from the network's public API. ark-tbw's validator is shown when it's installed; this is for a node without it. Empty: none.</p>
      <label>Validator<input bind:this={first} bind:value={name} placeholder="username or 0x…" spellcheck="false" /></label>
    {/if}

    {#if error}<p class="err">{error}</p>{/if}
    <div class="actions">
      <button type="button" disabled={busy} onclick={onclose}>Cancel</button>
      <button type="submit" class="primary" disabled={busy}>{busy ? 'Working…' : kind === 'install' ? 'Install' : kind === 'mnemonic' ? 'Set and restart' : 'Save'}</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 40; overflow: auto; padding: 20px 0; }
  .dialog { width: min(600px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); }
  .dialog h2 { margin: 0; font-size: 16px; display: flex; align-items: center; gap: 8px; }
  .dialog h2 :global(svg) { color: var(--accent); }
  .faint { color: var(--faint); font-weight: 400; }
  p { margin: 0; font-size: 13px; line-height: 1.5; }
  .muted { color: var(--muted); }
  .warn-text { color: var(--warn); }
  .sweep { line-height: 1.5; }
  .sweep.off { opacity: 0.6; }
  .small { font-size: 12px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; }
  .row2 { display: grid; grid-template-columns: 1fr 1.4fr; gap: 12px; }
  .row3 { display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 12px; }
  .row2.wide { grid-template-columns: 2.6fr 1fr; }
  /* Inputs line up even when a label wraps. */
  .row2 > label, .row3 > label { justify-content: flex-end; }
  .mono { font-family: var(--mono); }
  textarea { resize: vertical; }
  .choices { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .choice { flex-direction: row; align-items: flex-start; gap: 8px; padding: 10px 12px; border: 1px solid var(--border); border-radius: 10px; cursor: pointer; color: var(--text); font-size: 13px; }
  .choice.on { border-color: color-mix(in srgb, var(--accent) 55%, transparent); background: var(--accent-dim); }
  .choice input { margin-top: 2px; accent-color: var(--accent); }
  .note { display: flex; gap: 10px; align-items: flex-start; padding: 10px 12px; border-radius: 10px; background: var(--bg-2); border: 1px solid var(--border); font-size: 12.5px; color: var(--muted); line-height: 1.6; }
  .note :global(svg) { color: var(--accent); flex: none; margin-top: 2px; }
  .check { flex-direction: row; align-items: flex-start; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); flex: none; margin-top: 3px; }
  .danger-box { padding: 10px 12px; border-radius: 10px; border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent); background: color-mix(in srgb, var(--warn) 8%, transparent); line-height: 1.5; }
  .err { color: var(--bad); white-space: pre-wrap; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
