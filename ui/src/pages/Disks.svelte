<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import DiskDrawer from '../lib/DiskDrawer.svelte';
  import DiskTile from '../lib/DiskTile.svelte';
  import { ago } from '../lib/format';
  import type { Disk, Me } from '../lib/types';

  let { me, selected = '' }: { me: Me; selected?: string } = $props();

  let disks = $state<Disk[] | null>(null);
  let error = $state('');
  let refreshing = $state(false);

  async function load(refresh = false) {
    try {
      disks = await api<Disk[]>(`/disks${refresh ? '?refresh=true' : ''}`);
      error = '';
    } catch (e) {
      error = (e as Error).message;
    }
  }

  async function refresh() {
    refreshing = true;
    await load(true);
    refreshing = false;
  }

  onMount(() => {
    load();
    // Cheap: the agent serves its cache. Keeps self-test progress moving.
    const t = setInterval(load, 15_000);
    return () => clearInterval(t);
  });

  let open = $derived(disks?.find((d) => d.name === selected) ?? null);
  let counts = $derived({
    ok: disks?.filter((d) => d.health === 'ok').length ?? 0,
    warn: disks?.filter((d) => d.health === 'warn').length ?? 0,
    bad: disks?.filter((d) => d.health === 'bad').length ?? 0,
    asleep: disks?.filter((d) => d.standby).length ?? 0,
  });
  let lastRead = $derived(Math.max(0, ...(disks ?? []).map((d) => d.smart?.updated_ms ?? 0)));
  // Worst first, then by name.
  const rank = { bad: 0, warn: 1, unknown: 2, ok: 3 } as const;
  let sorted = $derived([...(disks ?? [])].sort((a, b) => rank[a.health] - rank[b.health] || a.name.length - b.name.length || a.name.localeCompare(b.name)));
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Disks</h1>
      <p>SMART health of every physical drive. Checked every 15 minutes; sleeping disks are never woken.</p>
    </div>
    <div class="head-actions">
      {#if lastRead}<span class="faint">Last read {ago(lastRead)}</span>{/if}
      <button onclick={refresh} disabled={refreshing}>{refreshing ? 'Reading…' : 'Refresh now'}</button>
    </div>
  </div>

  {#if error}
    <p class="err">{error}</p>
  {:else if disks === null}
    <p class="muted">Loading…</p>
  {:else}
    <div class="summary">
      <span class="pill ok">{counts.ok} healthy</span>
      {#if counts.warn}<span class="pill warn">{counts.warn} warning</span>{/if}
      {#if counts.bad}<span class="pill bad">{counts.bad} failing</span>{/if}
      {#if counts.asleep}<span class="pill plain">{counts.asleep} asleep</span>{/if}
    </div>
    <div class="tiles">
      {#each sorted as d (d.name)}
        <DiskTile disk={d} onclick={() => (location.hash = `#/disks/${d.name}`)} />
      {/each}
    </div>
  {/if}
</div>

{#if open}
  <DiskDrawer disk={open} admin={me.role === 'admin'} onClose={() => (location.hash = '#/disks')} onChanged={() => load()} />
{/if}

<style>
  .head-actions { display: flex; align-items: center; gap: 12px; font-size: 13px; }
  .summary { display: flex; gap: 8px; margin-bottom: 16px; flex-wrap: wrap; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 12px; }
  .err { color: var(--bad); }
</style>
