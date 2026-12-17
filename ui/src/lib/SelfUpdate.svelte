<script lang="ts">
  /** Server Manager's own updates, for an install from a GitHub release: a pill in the
   * Overview header when a newer release is out on its channel, a dialog to install it,
   * and the install job's pop-up. A source build shows nothing. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import JobChip from './JobChip.svelte';
  import { JobView } from './jobview.svelte';
  import { ago } from './format';
  import type { SelfUpdate } from './types';

  let { admin }: { admin: boolean } = $props();

  let su = $state<SelfUpdate | null>(null);
  let asking = $state(false);
  let busy = $state(false);
  let error = $state('');
  const jv = new JobView();
  /** The release this page was loaded with: once the server runs another, reload. */
  let first = '';

  async function load(check = false) {
    try {
      const u = await api<SelfUpdate>(`/self-update${check ? '?check=true' : ''}`);
      if (!first) first = u.release;
      else if (u.release && u.release !== first) location.reload();
      su = u;
    } catch (e) {
      if (check) error = e instanceof ApiError ? e.message : String(e);
    }
  }

  onMount(() => {
    let t: ReturnType<typeof setTimeout>;
    let alive = true;
    // Every few seconds while an update runs (the server restarts during it) or until the
    // first check is in, else every minute: the agent asks GitHub once its last check is
    // ten minutes old, so the pill is never more than about eleven minutes behind.
    const tick = () => {
      t = setTimeout(() => load().finally(() => alive && tick()), su?.job?.running || jv.open ? 2000 : su?.release && !su.checked ? 4000 : 60_000);
    };
    load().finally(tick);
    return () => {
      alive = false;
      clearTimeout(t);
    };
  });

  async function checkAgain() {
    busy = true;
    error = '';
    await load(true);
    busy = false;
  }

  async function install() {
    if (!su) return;
    busy = true;
    error = '';
    try {
      await post('/self-update/install', { tag: su.latest });
      asking = false;
      jv.starting();
      await load();
      jv.started();
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  const when = (t: number) => (t ? ago(t * 1000) : '');
</script>

{#if su?.release}
  {#if su.installed_not_running}
    <span class="pill warn" title="The update installed {su.installed_not_running}, but the agent still runs {su.release}. Restart it on the server: sudo systemctl restart server-manager-agent">Restart needed: {su.installed_not_running} installed</span>
  {:else if su.job && jv.chip(su.job)}
    <JobChip job={su.job} title="Updating Server Manager" onclick={() => jv.show()} />
  {:else if su.available}
    {#if admin}
      <button class="pill accent upd" title="Server Manager {su.release} is installed. Click to update." onclick={() => ((asking = true), (error = ''))}>
        Server Manager {su.latest} available
      </button>
    {:else}
      <span class="pill accent" title="Server Manager {su.release} is installed; an administrator can update it here.">Server Manager {su.latest} available</span>
    {/if}
  {/if}
{/if}

<svelte:window onkeydown={(e) => asking && e.key === 'Escape' && !busy && (asking = false)} />

{#if asking && su}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && (asking = false)}>
    <div class="dialog" role="dialog" aria-labelledby="su-title">
      <div class="icon"><Icon name="download" size={22} /></div>
      <h2 id="su-title">Update Server Manager?</h2>
      <p class="vers"><span class="mono">{su.release}</span> → <span class="mono">{su.latest}</span>{#if su.published}<span class="faint"> · released {when(su.published)}</span>{/if}</p>
      {#if su.latest_url}<p><a href={su.latest_url} target="_blank" rel="noopener noreferrer">What's new in {su.latest} <Icon name="link" size={12} /></a></p>{/if}
      <p>This downloads the {su.latest} build for this server from GitHub, checks its SHA-256, installs it and restarts Server Manager. Shares, containers and VMs keep running. Everyone is signed out; sign in again once it's back, in about a minute.</p>
      {#if error}<div class="error">{error}</div>{/if}
      <div class="actions">
        <button type="button" class="ghost" disabled={busy} title={su.checked ? `Last checked ${when(su.checked)}` : ''} onclick={checkAgain}>Check again</button>
        <span class="grow"></span>
        <button type="button" disabled={busy} onclick={() => (asking = false)}>Cancel</button>
        <button type="button" class="primary" disabled={busy || !su.available} onclick={install}>{busy ? 'Starting…' : `Install ${su.latest}`}</button>
      </div>
    </div>
  </div>
{/if}

{#if jv.open && su}
  {@const job = jv.shown(su.job)}
  {@const failed = job?.ok === false}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && jv.close(su?.job)}>
    <div class="dialog small" role="dialog" aria-labelledby="su-run">
      <div class="icon" class:bad={failed}><Icon name={failed ? 'alert' : 'download'} size={22} /></div>
      <h2 id="su-run">{failed ? 'The update failed' : job?.ok ? 'Server Manager is updated' : `Updating to ${su.latest}…`}</h2>
      {#if failed}
        <p>{job?.log.filter((l) => l.trim()).at(-1) ?? 'See the agent log on the server.'}</p>
      {:else if !job?.ok}
        <p>Server Manager restarts and signs everyone out. Sign in again in about a minute.</p>
      {/if}
      <div class="actions">
        <span class="grow"></span>
        <button type="button" class:primary={!failed} onclick={() => jv.close(su?.job)}>{failed || job?.ok ? 'Close' : 'Hide'}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .upd { cursor: pointer; border: none; font: inherit; }
  .upd:hover { filter: brightness(1.15); }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 40; }
  .dialog { width: min(460px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 24px; display: flex; flex-direction: column; gap: 10px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); text-align: left; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; font-size: 13px; color: var(--muted); line-height: 1.55; }
  .dialog p.vers { color: var(--text); font-size: 14px; }
  .icon { color: var(--accent); }
  .icon.bad { color: var(--bad); }
  .dialog.small { width: min(380px, calc(100vw - 32px)); }
  .error { color: var(--bad); font-size: 13px; }
  .actions { display: flex; gap: 8px; align-items: center; margin-top: 6px; }
  .grow { flex: 1; }
  a { color: var(--accent); display: inline-flex; align-items: center; gap: 4px; }
</style>
