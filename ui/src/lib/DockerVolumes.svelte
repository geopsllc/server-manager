<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import { bytes } from './format';
  import type { DockerVolume } from './types';

  let { admin, flash }: { admin: boolean; flash: (cls: string, text: string) => void } = $props();

  let vols = $state<DockerVolume[] | null>(null);
  let busy = $state<string | null>(null);

  const load = () =>
    api<DockerVolume[]>('/docker/volumes')
      .then((v) => (vols = v))
      .catch((e) => flash('bad', e.message));
  onMount(() => {
    load();
  });

  async function run(key: string, path: string, sure: string) {
    if (!confirm(sure)) return;
    busy = key;
    try {
      flash('ok', (await post<{ message: string }>(path)).message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  let orphans = $derived((vols ?? []).filter((v) => !v.used_by.length && v.anonymous));
  const sum = (l: DockerVolume[]) => l.reduce((a, v) => a + (v.size ?? 0), 0);
  const label = (v: DockerVolume) => (v.anonymous ? `anonymous ${v.name.slice(0, 12)}` : v.name);
</script>

<div class="toolbar">
  <span class="muted">
    {#if vols}{vols.length} volumes · {bytes(sum(vols))}{orphans.length ? ` · ${orphans.length} unused anonymous (${bytes(sum(orphans))})` : ''}{:else}Measuring volume sizes…{/if}
  </span>
  {#if admin}
    <button class="sm danger acts" disabled={!!busy || !orphans.length} onclick={() => run('prune', '/docker/volumes/prune', `Delete ${orphans.length} unused anonymous volume(s) (${bytes(sum(orphans))})?\n\nTheir data is gone for good. Named volumes are never touched by this.`)}>{busy === 'prune' ? 'Removing…' : 'Remove unused anonymous'}</button>
  {/if}
</div>

<div class="panel">
  <table>
    <thead><tr><th>Volume</th><th>Used by</th><th class="num">Size</th><th>Location</th>{#if admin}<th></th>{/if}</tr></thead>
    <tbody>
      {#each vols ?? [] as v (v.name)}
        <tr class:dim={!v.used_by.length}>
          <td class="mono" title={v.name}>{label(v)}</td>
          <td>{#if v.used_by.length}{v.used_by.join(', ')}{:else}<span class="warn-text">unused</span>{/if}</td>
          <td class="num">{v.size != null ? bytes(v.size) : '—'}</td>
          <td class="mono faint small" title={v.mountpoint}>{v.mountpoint}</td>
          {#if admin}
            <td class="r">
              {#if !v.used_by.length}
                <button class="sm ghost" disabled={!!busy} onclick={() => run(v.name, `/docker/volumes/${v.name}/remove`, `Delete volume ${label(v)}${v.size != null ? ` (${bytes(v.size)})` : ''}?\n\nIts data is gone for good.`)}>Delete…</button>
              {/if}
            </td>
          {/if}
        </tr>
      {:else}
        <tr><td colspan="5" class="muted">{vols ? 'No volumes.' : 'Loading…'}</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .toolbar { display: flex; align-items: center; gap: 12px; margin: 0 0 12px; font-size: 13px; }
  .acts { margin-left: auto; }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  td { padding-top: 7px; padding-bottom: 7px; font-size: 13px; }
  tr.dim td { color: var(--muted); }
  .warn-text { color: var(--warn); }
  .small { font-size: 12px; max-width: 360px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .num { text-align: right; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .r { text-align: right; width: 1%; white-space: nowrap; }
</style>
