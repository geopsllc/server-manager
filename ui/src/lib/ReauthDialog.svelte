<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';

  let { username, onDone }: { username: string; onDone: (ok: boolean) => void } = $props();
  let password = $state('');
  let error = $state('');
  let busy = $state(false);
  let input: HTMLInputElement;

  onMount(() => input.focus());

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      await post('/reauth', { password });
      onDone(true);
    } catch (err) {
      error = err instanceof ApiError ? err.message : 'Could not confirm password';
      password = '';
      input.focus();
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onDone(false)} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onDone(false)}>
  <form class="dialog" onsubmit={submit} aria-labelledby="reauth-title">
    <div class="icon"><Icon name="shield" size={22} /></div>
    <h2 id="reauth-title">Confirm it's you</h2>
    <p>This action can interrupt or change the system. Enter the password for <strong>{username}</strong> to continue. You won't be asked again for 5 minutes.</p>
    <input bind:this={input} type="password" autocomplete="current-password" placeholder="Password" bind:value={password} />
    {#if error}<div class="error">{error}</div>{/if}
    <div class="actions">
      <button type="button" onclick={() => onDone(false)}>Cancel</button>
      <button type="submit" class="primary" disabled={busy || !password}>Confirm</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; animation: fade 0.15s; }
  .dialog { width: min(400px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 24px; display: flex; flex-direction: column; gap: 12px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); animation: rise 0.18s ease; }
  .icon { width: 42px; height: 42px; border-radius: 11px; background: var(--accent-dim); color: var(--accent); display: grid; place-items: center; }
  p { margin: 0; color: var(--muted); }
  p strong { color: var(--text); }
  .error { color: var(--bad); font-size: 13px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
  @keyframes fade { from { opacity: 0; } }
  @keyframes rise { from { opacity: 0; transform: translateY(8px) scale(0.98); } }
</style>
