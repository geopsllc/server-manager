<script lang="ts">
  import { ApiError, post } from '../lib/api';
  import type { Me } from '../lib/types';

  let { onLogin }: { onLogin: (me: Me) => void } = $props();
  let username = $state('');
  let password = $state('');
  let error = $state('');
  let busy = $state(false);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      onLogin(await post<Me>('/login', { username, password }));
    } catch (err) {
      error = err instanceof ApiError ? err.message : 'Cannot reach the server';
      password = '';
    } finally {
      busy = false;
    }
  }
</script>

<div class="wrap">
  <form onsubmit={submit}>
    <img src="/favicon.svg" alt="" width="48" height="48" />
    <h1>Server Manager</h1>
    <p>Sign in with your Linux account on this server.</p>
    <label>
      <span>Username</span>
      <!-- svelte-ignore a11y_autofocus -->
      <input bind:value={username} autocomplete="username" autocapitalize="off" spellcheck="false" autofocus />
    </label>
    <label>
      <span>Password</span>
      <input type="password" bind:value={password} autocomplete="current-password" />
    </label>
    {#if error}<div class="error">{error}</div>{/if}
    <button class="primary" disabled={busy || !username || !password}>{busy ? 'Signing in…' : 'Sign in'}</button>
    <small>Accounts in the <code>sudo</code> group get full access.</small>
  </form>
</div>

<style>
  .wrap {
    height: 100%;
    display: grid;
    place-items: center;
    background:
      radial-gradient(900px 500px at 50% -10%, rgba(115, 191, 255, 0.09), transparent 70%),
      var(--bg);
  }
  form {
    width: min(360px, calc(100vw - 32px));
    display: flex; flex-direction: column; gap: 14px;
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 16px; padding: 32px 28px 26px;
    box-shadow: 0 30px 80px rgba(0, 0, 0, 0.35);
  }
  img { align-self: center; margin-bottom: 4px; }
  h1 { text-align: center; }
  p { margin: -6px 0 6px; text-align: center; color: var(--muted); }
  label { display: flex; flex-direction: column; gap: 6px; }
  label span { font-size: 12.5px; color: var(--muted); font-weight: 500; }
  button { padding: 10px; margin-top: 4px; }
  .error { color: var(--bad); font-size: 13px; background: var(--bad-dim); padding: 8px 11px; border-radius: var(--radius-sm); }
  small { text-align: center; color: var(--faint); font-size: 12px; }
  code { font-family: var(--mono); color: var(--muted); }
</style>
