<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, api, post } from '../lib/api';
  import Icon from '../lib/Icon.svelte';
  import { time } from '../lib/format';
  import type { JournalLine, Me, Unit } from '../lib/types';

  let { me }: { me: Me } = $props();

  let units = $state<Unit[] | null>(null);
  let query = $state('');
  let filter = $state<'all' | 'running' | 'failed' | 'inactive'>('running');
  let kind = $state<'service' | 'timer' | 'all'>('service');
  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);
  let selected = $state<Unit | null>(null);
  let journal = $state<JournalLine[] | null>(null);
  let admin = $derived(me.role === 'admin');

  const load = () =>
    api<Unit[]>('/services')
      .then((u) => (units = u.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))))
      .catch(() => {});

  onMount(() => {
    load();
    const t = setInterval(load, 5000);
    return () => clearInterval(t);
  });

  let shown = $derived(
    (units ?? []).filter((u) => {
      if (kind !== 'all' && !u.name.endsWith('.' + kind)) return false;
      if (filter === 'running' && u.active_state !== 'active') return false;
      if (filter === 'failed' && u.active_state !== 'failed') return false;
      if (filter === 'inactive' && u.active_state !== 'inactive') return false;
      const q = query.trim().toLowerCase();
      return !q || u.name.toLowerCase().includes(q) || u.description.toLowerCase().includes(q);
    }),
  );
  let counts = $derived({
    all: (units ?? []).filter((u) => kind === 'all' || u.name.endsWith('.' + kind)).length,
    failed: (units ?? []).filter((u) => u.active_state === 'failed').length,
  });

  const stateCls = (u: Unit) =>
    u.active_state === 'failed' ? 'bad' : u.active_state === 'active' ? 'ok' : u.active_state.endsWith('ing') ? 'warn' : '';

  async function act(u: Unit, action: string) {
    busy = u.name + action;
    try {
      await post(`/services/${encodeURIComponent(u.name)}/${action}`);
      const past: Record<string, string> = {
        start: 'Started', stop: 'Stopped', restart: 'Restarted', enable: 'Enabled', disable: 'Disabled', 'reset-failed': 'Cleared',
      };
      flash('ok', `${past[action] ?? action} ${u.name}`);
      await load();
      if (selected?.name === u.name) openJournal(u);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
  }

  async function clearAll() {
    busy = 'reset-all';
    try {
      await post('/services/reset-failed');
      flash('ok', 'Cleared failed state of all units');
      await load();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
  }

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), 3500);
  }

  async function openJournal(u: Unit) {
    selected = u;
    journal = null;
    try {
      journal = await api<JournalLine[]>(`/services/${encodeURIComponent(u.name)}/journal?lines=200`);
    } catch (e) {
      journal = [];
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
  }

  const prioCls = (p: number) => (p <= 3 ? 'bad' : p === 4 ? 'warn' : '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && (selected = null)} />

<div class="page">
  <div class="page-head">
    <div>
      <h1>Services</h1>
      <p>systemd units on this server.{#if !admin} You have read-only access.{/if}</p>
    </div>
  </div>

  <div class="toolbar">
    <div class="search">
      <Icon name="search" size={15} />
      <input placeholder="Filter units…" bind:value={query} />
    </div>
    <div class="seg">
      {#each [['service', 'Services'], ['timer', 'Timers'], ['all', 'All units']] as [k, l]}
        <button class:on={kind === k} onclick={() => (kind = k as typeof kind)}>{l}</button>
      {/each}
    </div>
    <div class="seg">
      {#each [['all', `All ${counts.all}`], ['running', 'Active'], ['failed', `Failed ${counts.failed}`], ['inactive', 'Inactive']] as [k, l]}
        <button class:on={filter === k} class:warnbtn={k === 'failed' && counts.failed > 0} onclick={() => (filter = k as typeof filter)}>{l}</button>
      {/each}
    </div>
    {#if admin && counts.failed > 0}
      <button class="sm clear" disabled={!!busy} onclick={clearAll} title="systemctl reset-failed: forget failures so the units show as inactive. Units that fail again will reappear.">
        Clear failed
      </button>
    {/if}
  </div>

  <div class="panel">
    <table>
      <thead>
        <tr><th>Unit</th><th>State</th><th>Startup</th>{#if admin}<th class="right" style="padding-right: 20px">Actions</th>{/if}</tr>
      </thead>
      <tbody>
        {#each shown as u (u.name)}
          {@const active = u.active_state === 'active'}
          <tr class:sel={selected?.name === u.name}>
            <td>
              <button class="unit" onclick={() => openJournal(u)}>
                <span class="mono">{u.name}</span>
                <span class="faint desc">{u.description}</span>
                {#if u.failure}<span class="why" title={u.failure}>{u.failure}</span>{/if}
              </button>
            </td>
            <td class="state"><span class="pill {stateCls(u)}">{u.active_state}</span><span class="faint sub">{u.sub_state}</span></td>
            <td class="muted">{u.file_state ?? '—'}</td>
            {#if admin}
              <td class="actions">
                <div class="btns">
                  {#if active}
                    <button class="sm" disabled={!!busy} onclick={() => act(u, 'restart')}>Restart</button>
                    <button class="sm danger" disabled={!!busy} onclick={() => act(u, 'stop')}>Stop</button>
                  {:else}
                    {#if u.active_state === 'failed'}
                      <button class="sm ghost" disabled={!!busy} onclick={() => act(u, 'reset-failed')} title="Forget the failure (systemctl reset-failed)">Clear</button>
                    {:else}
                      <span></span>
                    {/if}
                    <button class="sm" disabled={!!busy} onclick={() => act(u, 'start')}>Start</button>
                  {/if}
                  {#if u.file_state === 'enabled'}
                    <button class="sm ghost" disabled={!!busy} onclick={() => act(u, 'disable')}>Disable</button>
                  {:else if u.file_state === 'disabled'}
                    <button class="sm ghost" disabled={!!busy} onclick={() => act(u, 'enable')}>Enable</button>
                  {:else}
                    <span></span>
                  {/if}
                </div>
              </td>
            {/if}
          </tr>
        {:else}
          <tr><td colspan="4" class="muted">{units === null ? 'Loading…' : 'No matching units.'}</td></tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>

{#if selected}
  <div class="drawer">
    <header>
      <div>
        <h2 class="mono">{selected.name}</h2>
        <p class="muted">{selected.description}</p>
      </div>
      <button class="ghost sm" onclick={() => (selected = null)} aria-label="Close"><Icon name="x" size={16} /></button>
    </header>
    <div class="log">
      {#if journal === null}
        <p class="muted">Loading journal…</p>
      {:else if journal.length === 0}
        <p class="muted">No journal entries.</p>
      {:else}
        {#each journal as l}
          <div class="line {prioCls(l.priority)}"><span class="ts">{time(l.timestamp_ms)}</span><span>{l.message}</span></div>
        {/each}
      {/if}
    </div>
  </div>
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .toolbar { display: flex; gap: 10px; margin-bottom: 14px; flex-wrap: wrap; }
  .search { display: flex; align-items: center; gap: 8px; background: var(--bg-2); border: 1px solid var(--border-strong); border-radius: var(--radius-sm); padding: 0 10px; color: var(--faint); flex: 1; min-width: 220px; max-width: 380px; }
  .search input { border: none; background: transparent; padding: 7px 0; flex: 1; box-shadow: none; }
  .seg { display: flex; background: var(--bg-2); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 5px 11px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .seg button.warnbtn { color: var(--bad); }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .unit { all: unset; cursor: pointer; display: flex; flex-direction: column; gap: 1px; }
  .unit:hover .mono { color: var(--accent); }
  .desc { font-size: 12.5px; }
  .why { font-size: 12px; color: var(--bad); font-family: var(--mono); max-width: 640px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; margin-top: 2px; }
  .clear { margin-left: auto; }
  .state { white-space: nowrap; }
  .sub { font-size: 12px; margin-left: 8px; }
  .right { text-align: right; }
  .actions { width: 1%; }
  .btns { display: grid; grid-template-columns: 72px 56px 68px; gap: 4px; justify-items: stretch; }
  tr.sel td { background: var(--accent-dim) !important; }
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(640px, 92vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.4); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  .drawer header { display: flex; justify-content: space-between; gap: 12px; padding: 18px 20px; border-bottom: 1px solid var(--border); }
  .drawer p { margin: 2px 0 0; font-size: 13px; }
  .log { flex: 1; overflow: auto; padding: 12px 20px; font-family: var(--mono); font-size: 12px; line-height: 1.6; }
  .line { display: flex; gap: 12px; }
  .line .ts { color: var(--faint); white-space: nowrap; }
  .line.bad { color: var(--bad); }
  .line.warn { color: var(--warn); }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
