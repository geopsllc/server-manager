<script lang="ts">
  /** The ARK page's dialogs: the forging passphrase Core forges with (write-only), and the
   * validator this page shows when neither the node nor core3-tbw says. */
  import { onMount } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';

  export type ArkDialogKind = 'passphrase' | 'validator';

  let {
    kind,
    user,
    validator = '',
    secret = false,
    onclose,
    onstarted,
    onsaved,
  }: {
    kind: ArkDialogKind;
    user: string;
    validator?: string;
    /** For passphrase: one is set already. */
    secret?: boolean;
    onclose: () => void;
    onstarted: () => void;
    onsaved?: (text: string) => void;
  } = $props();

  let busy = $state(false);
  let error = $state('');
  let first = $state<HTMLElement>();
  onMount(() => first?.focus());
  // svelte-ignore state_referenced_locally
  let name = $state(validator);
  let phrase = $state('');
  let oneNode = $state(false);
  const words = $derived(phrase.trim().split(/\s+/).filter(Boolean));
  const nameOk = (s: string) => /^[a-z0-9_.\-!$&*@]{1,20}$/.test(s) || /^A[1-9A-HJ-NP-Za-km-z]{33}$/.test(s) || /^0[23][0-9a-fA-F]{64}$/.test(s);

  function invalid(): string {
    if (kind === 'validator') return name.trim() && !nameOk(name.trim()) ? 'Enter a username, an address or a public key, or leave it empty.' : '';
    if (![12, 24].includes(words.length)) return `It's 12 or 24 words; this has ${words.length}.`;
    if (words.some((w) => !/^[a-zA-Z]+$/.test(w))) return 'The words are letters only.';
    if (!oneNode) return 'Confirm that no other node forges with it.';
    return '';
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = invalid();
    if (error) return;
    busy = true;
    try {
      if (kind === 'passphrase') {
        await post('/ark/secret', { user, phrase: words.join(' ') });
        phrase = '';
        onstarted();
      } else {
        const r = await post<{ message: string }>('/ark/validator', { user, name: name.trim() });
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
    <h2><Icon name={kind === 'passphrase' ? 'key' : 'star'} size={17} /> {kind === 'passphrase' ? 'Forging passphrase' : 'Validator to show'}<span class="faint"> · {user}</span></h2>
    {#if kind === 'passphrase'}
      <p class="muted">The validator's 12 or 24 words, that the forger signs blocks with. core-control writes them to <span class="mono">delegates.json</span> as {user} (<span class="mono">ccontrol secret set</span>, reading them on stdin). Core isn't restarted: the forger uses them once you restart it. This page never shows them again.</p>
      {#if secret}<p class="warn-text">A passphrase is already set; this replaces it.</p>{/if}
      <label>
        Passphrase
        <textarea bind:this={first} class="mono" rows="3" bind:value={phrase} spellcheck="false" autocapitalize="off" autocomplete="off"></textarea>
        <span class="hint">{words.length} word{words.length === 1 ? '' : 's'}</span>
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={oneNode} />
        <span>No other node forges with this passphrase. <span class="hint">Two forgers for one validator forge twice in a slot.</span></span>
      </label>
    {:else}
      <p class="muted">Which validator this page shows for {user}, from the relay's API. The node's own forging key, then core3-tbw's validator, come first; this is for a relay without either. Empty: none.</p>
      <label>Validator<input bind:this={first} bind:value={name} placeholder="username, address or public key" spellcheck="false" /></label>
    {/if}
    {#if error}<p class="err">{error}</p>{/if}
    <div class="actions">
      <button type="button" disabled={busy} onclick={onclose}>Cancel</button>
      <button type="submit" class="primary" disabled={busy}>{busy ? 'Working…' : kind === 'passphrase' ? 'Set' : 'Save'}</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 40; overflow: auto; padding: 20px 0; }
  .dialog { width: min(560px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); }
  .dialog h2 { margin: 0; font-size: 16px; display: flex; align-items: center; gap: 8px; }
  .dialog h2 :global(svg) { color: var(--accent); }
  .faint { color: var(--faint); font-weight: 400; }
  p { margin: 0; font-size: 13px; line-height: 1.5; }
  .muted { color: var(--muted); }
  .warn-text { color: var(--warn); }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; }
  .mono { font-family: var(--mono); }
  textarea { resize: vertical; }
  .check { flex-direction: row; align-items: flex-start; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); flex: none; margin-top: 3px; }
  .err { color: var(--bad); white-space: pre-wrap; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
