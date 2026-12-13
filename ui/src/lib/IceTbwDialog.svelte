<script lang="ts">
  /** root-tbw: install it for an account (from GitHub, rootless, in shadow mode), change its
   * settings, or set the payout address's recovery phrase. */
  import { onMount, untrack } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import type { IceTbwSettings } from './types';

  let {
    kind,
    user,
    network,
    validator = '',
    settings = null,
    onclose,
    onstarted,
    onsaved,
  }: {
    kind: 'install' | 'settings' | 'phrase';
    user: string;
    network: string;
    /** For install: the node's validator name, if it has one. */
    validator?: string;
    settings?: IceTbwSettings | null;
    onclose: () => void;
    /** A job was started (install, or applying the settings). */
    onstarted: () => void;
    onsaved?: (text: string) => void;
  } = $props();

  let busy = $state(false);
  let error = $state('');
  let first = $state<HTMLElement>();
  onMount(() => first?.focus());

  const init = untrack(() => ({ ...(settings ?? { api: '', name: validator, enabled: false, memo: '', keep_address: '', sweep: true, delay_minutes: 0, min_amount: '0', max_fee: '1', phrase: false }) }));
  // install
  let name = $state(init.name);
  let api = $state('');
  let keep = $state('');
  // settings
  let f = $state<IceTbwSettings>(init);
  let delay = $state(String(init.delay_minutes));
  let liveOk = $state(false);
  // phrase
  let phrase = $state('');

  const tice = (s: string) => /^tice1[02-9ac-hj-np-z]{58}$/.test(s.trim());
  const nameOk = (s: string) => tice(s) || /^[A-Za-z0-9._-]{1,64}$/.test(s.trim());
  const apiOk = (s: string) => /^https?:\/\/[A-Za-z0-9.:/\-_[\]%]+$/.test(s.trim());
  const amountOk = (s: string) => /^\d{1,12}(\.\d{1,18})?$/.test(s.trim());
  const words = $derived(phrase.trim().split(/\s+/).filter(Boolean));
  const goingLive = $derived(kind === 'settings' && f.enabled && !settings?.enabled);

  const titles = { install: 'Install root-tbw', settings: 'root-tbw settings', phrase: 'Payout recovery phrase' };

  function invalid(): string {
    if (kind === 'install') {
      if (!nameOk(name)) return 'Enter the validator name (or its tice1 address).';
      if (api.trim() && !apiOk(api)) return 'The API is an http(s) address, or empty for automatic.';
      if (keep.trim() && !tice(keep)) return 'The keep address is a tice1 address, or empty.';
    } else if (kind === 'settings') {
      if (!apiOk(f.api)) return 'The API is an http(s) address.';
      if (!nameOk(f.name)) return 'Enter the validator name (or its tice1 address).';
      if (new TextEncoder().encode(f.memo).length > 255) return 'The memo is at most 255 bytes.';
      if (f.keep_address.trim() && !tice(f.keep_address)) return 'The keep address is a tice1 address, or empty.';
      const d = Number(delay);
      if (!Number.isInteger(d) || d < 0 || d > 720) return 'The delay is 0 to 720 minutes.';
      if (!amountOk(f.min_amount) || !amountOk(f.max_fee)) return 'Amounts are ROOT, like 0 or 0.25.';
      if (!/[1-9]/.test(f.max_fee)) return 'The maximum fee must be above zero.';
      if (goingLive && !settings?.phrase) return 'Set the payout recovery phrase first: live payouts are signed with it.';
      if (goingLive && !liveOk) return 'Confirm that root-tbw may send payouts.';
    } else {
      if (![12, 15, 18, 21, 24].includes(words.length)) return `A recovery phrase is 12 to 24 words (usually 24); this has ${words.length}.`;
      if (words.some((w) => !/^[a-zA-Z]+$/.test(w))) return 'The words are letters only.';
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
        await post('/iceroot/job', { user, network, args: ['tbw-install', name.trim(), api.trim() || '-', keep.trim() || '-'] });
        onstarted();
      } else if (kind === 'settings') {
        const s: IceTbwSettings = { ...f, api: f.api.trim(), name: f.name.trim(), keep_address: f.keep_address.trim(), min_amount: f.min_amount.trim(), max_fee: f.max_fee.trim(), delay_minutes: Number(delay) };
        await post('/iceroot/tbw/settings', { user, settings: s });
        await post('/iceroot/job', { user, network, args: ['tbw', 'apply'] });
        onstarted();
      } else {
        await post('/iceroot/tbw/phrase', { user, phrase: words.join(' ').toLowerCase() });
        phrase = '';
        onsaved?.('Saved the recovery phrase. Run Check to see which address it signs as.');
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
    <h2><Icon name="users" size={17} /> {titles[kind]}<span class="faint"> · {user}</span></h2>

    {#if kind === 'install'}
      <p class="muted">Pays voters what the network measures as owed, for every interval of the validator's declared terms. It's installed from <span class="mono">github.com/geopsllc/root-tbw</span> as {user}: rootless, with a user service and the binary in <span class="mono">~/.local/bin</span>.</p>
      <label>
        Validator
        <input bind:this={first} bind:value={name} placeholder="name or tice1…" spellcheck="false" />
      </label>
      <label>
        Node API
        <input class="mono" bind:value={api} placeholder="automatic: this node's API if it answers, else the public gateway" spellcheck="false" />
      </label>
      <label>
        Keep address <span class="hint">optional: where the rest of each interval's pool goes, when the payout address is the validator account</span>
        <input class="mono" bind:value={keep} placeholder="tice1… (empty: it stays there)" spellcheck="false" />
      </label>
      <div class="note">
        <Icon name="shield" size={15} />
        <span>It starts in <strong>shadow mode</strong>: every interval is checked and every payout recorded, nothing is sent. To go live: declare the terms in the wallet, fund the payout address, set its recovery phrase here, then switch on payouts in Settings.</span>
      </div>
    {:else if kind === 'settings'}
      <p class="muted">Written to <span class="mono">~/.root-tbw/config.toml</span>; the share, the interval and the payout address are the on-chain terms, set from the wallet. Saving runs <span class="mono">root-tbw check</span>, then reloads the service.</p>
      <div class="row2">
        <label>Validator<input bind:this={first} bind:value={f.name} spellcheck="false" /></label>
        <label>Node API<input class="mono" bind:value={f.api} spellcheck="false" /></label>
      </div>
      <label>Payout memo <span class="hint">public, on every payout</span><input bind:value={f.memo} maxlength="255" /></label>
      <label>Keep address <span class="hint">empty: the rest of the pool stays with the validator account</span><input class="mono" bind:value={f.keep_address} placeholder="tice1…" spellcheck="false" /></label>
      <label class="check" class:dim={!f.keep_address.trim()} title={f.keep_address.trim() ? '' : 'Needs a keep address'}>
        <input type="checkbox" bind:checked={f.sweep} disabled={!f.keep_address.trim()} />
        <span>Sweep the validator account to the keep address on every payout <span class="hint">everything beyond what voters are still owed; applies when the payout address is the validator account</span></span>
      </label>
      <div class="row3">
        <label title="Extra minutes after the interval's last block is final (default 0)">Extra wait (minutes)<input type="number" min="0" max="720" bind:value={delay} /></label>
        <label>Smallest payout (ROOT)<input class="mono" bind:value={f.min_amount} /></label>
        <label>Maximum fee (ROOT)<input class="mono" bind:value={f.max_fee} /></label>
      </div>
      <div class="choices">
        <label class="choice" class:on={!f.enabled}>
          <input type="radio" bind:group={f.enabled} value={false} />
          <span><strong>Shadow</strong><br /><span class="hint">Checks and records every payout, sends nothing.</span></span>
        </label>
        <label class="choice" class:on={f.enabled}>
          <input type="radio" bind:group={f.enabled} value={true} />
          <span><strong>Live payouts</strong><br /><span class="hint">Sends them from the payout address.{settings?.phrase ? '' : ' Needs its recovery phrase.'}</span></span>
        </label>
      </div>
      {#if goingLive}
        <label class="check danger-box">
          <input type="checkbox" bind:checked={liveOk} />
          <span>Send real payouts from the payout address, for every interval that ends from now on. <span class="hint">Check first that the phrase signs as the payout address in the terms (Check, in the tile).</span></span>
        </label>
      {/if}
    {:else}
      <p class="muted">The recovery phrase of the <strong>payout address</strong> that the declared terms name (usually the validator account, as imported in the wallet) — not the forging keys. It's written to root-tbw's secret file as {user}, readable only by {user}, and replaces any phrase there. This page never shows it again.</p>
      {#if settings?.phrase}<p class="warn-text">A phrase is already set; this replaces it.</p>{/if}
      <label>
        Recovery phrase
        <textarea bind:this={first} class="mono" rows="3" bind:value={phrase} spellcheck="false" autocapitalize="off" autocomplete="off"></textarea>
        <span class="hint">{words.length} word{words.length === 1 ? '' : 's'}</span>
      </label>
    {/if}

    {#if error}<p class="err">{error}</p>{/if}
    <div class="actions">
      <button type="button" disabled={busy} onclick={onclose}>Cancel</button>
      <button type="submit" class="primary" disabled={busy}>{busy ? 'Working…' : kind === 'install' ? 'Install' : 'Save'}</button>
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
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; }
  .row2 { display: grid; grid-template-columns: 1fr 1.4fr; gap: 12px; }
  .row3 { display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 12px; }
  .mono { font-family: var(--mono); }
  textarea { resize: vertical; }
  .choices { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .choice { flex-direction: row; align-items: flex-start; gap: 8px; padding: 10px 12px; border: 1px solid var(--border); border-radius: 10px; cursor: pointer; color: var(--text); font-size: 13px; }
  .choice.on { border-color: color-mix(in srgb, var(--accent) 55%, transparent); background: var(--accent-dim); }
  .choice input { margin-top: 2px; accent-color: var(--accent); }
  .note { display: flex; gap: 10px; align-items: flex-start; padding: 10px 12px; border-radius: 10px; background: var(--bg-2); border: 1px solid var(--border); font-size: 12.5px; color: var(--muted); line-height: 1.6; }
  .note :global(svg) { color: var(--accent); flex: none; margin-top: 2px; }
  .check { flex-direction: row; align-items: flex-start; gap: 8px; color: var(--text); font-size: 13px; }
  .check.dim { opacity: 0.5; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); flex: none; margin-top: 3px; }
  .danger-box { padding: 10px 12px; border-radius: 10px; border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent); background: color-mix(in srgb, var(--warn) 8%, transparent); line-height: 1.5; }
  .err { color: var(--bad); white-space: pre-wrap; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
