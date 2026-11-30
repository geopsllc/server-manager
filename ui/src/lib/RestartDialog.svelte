<script lang="ts">
  /** Reboot the server. Always asks for the password, even inside the re-auth window. */
  import { onMount } from 'svelte';
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';

  let { username, hostname, onclose }: { username: string; hostname: string; onclose: () => void } = $props();
  let password = $state('');
  let error = $state('');
  let busy = $state(false);
  let done = $state('');
  let input = $state<HTMLInputElement>();

  onMount(() => input?.focus());

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      await post('/reauth', { password });
      const r = await post<{ message: string }>('/system/reboot');
      done = r.message;
    } catch (err) {
      error = err instanceof ApiError ? err.message : 'Could not restart';
      password = '';
      input?.focus();
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={submit} aria-labelledby="restart-title">
    <div class="icon"><Icon name="power" size={22} /></div>
    {#if done}
      <h2 id="restart-title">Restarting {hostname}</h2>
      <p>{done}. Shares, containers and this page are unavailable for a minute or two; the page reconnects by itself, then you sign in again.</p>
      <div class="actions"><button type="button" class="primary" onclick={onclose}>OK</button></div>
    {:else}
      <h2 id="restart-title">Restart {hostname}?</h2>
      <p>Shares, containers and VMs go down for a minute or two, open Mac connections drop and Time Machine retries later, and everyone is signed out of this page.</p>
      <p>Enter the password for <strong>{username}</strong> to restart.</p>
      <input bind:this={input} type="password" autocomplete="current-password" placeholder="Password" bind:value={password} />
      {#if error}<div class="error">{error}</div>{/if}
      <div class="actions">
        <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
        <button type="submit" class="danger" disabled={busy || !password}>{busy ? 'Restarting…' : 'Restart'}</button>
      </div>
    {/if}
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; animation: fade 0.15s; }
  .dialog { width: min(420px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 24px; display: flex; flex-direction: column; gap: 12px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); animation: rise 0.18s ease; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .icon { width: 42px; height: 42px; border-radius: 11px; background: var(--bad-dim); color: var(--bad); display: grid; place-items: center; }
  p { margin: 0; color: var(--muted); font-size: 13.5px; }
  p strong { color: var(--text); }
  .error { color: var(--bad); font-size: 13px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
  @keyframes fade { from { opacity: 0; } }
  @keyframes rise { from { opacity: 0; transform: translateY(8px) scale(0.98); } }
</style>
