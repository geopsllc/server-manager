<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import { bytes } from './format';
  import type { DockerImage } from './types';

  let { admin, flash, engine = '' }: { admin: boolean; flash: (cls: string, text: string) => void; engine?: string } = $props();
  /** `?engine=…` for a Podman; nothing for Docker. */
  let eq = $derived(engine ? `?engine=${encodeURIComponent(engine)}` : '');

  let images = $state<DockerImage[] | null>(null);
  let busy = $state<string | null>(null);

  const load = () =>
    api<DockerImage[]>(`/docker/images${eq}`)
      .then((i) => (images = i))
      .catch((e) => flash('bad', e.message));
  onMount(() => {
    load();
  });

  async function run(key: string, path: string, body: unknown, sure: string) {
    if (!confirm(sure)) return;
    busy = key;
    try {
      flash('ok', (await post<{ message: string }>(path, body)).message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  let unused = $derived((images ?? []).filter((i) => !i.used_by.length));
  let dangling = $derived(unused.filter((i) => i.dangling));
  const sum = (l: DockerImage[]) => l.reduce((a, i) => a + i.size, 0);
  const age = (t: number) => {
    const d = Math.floor((Date.now() / 1000 - t) / 86400);
    return d < 1 ? 'today' : d < 60 ? `${d} days ago` : `${Math.round(d / 30)} months ago`;
  };
</script>

<div class="toolbar">
  {#if images}
    <span class="muted">{images.length} images · {bytes(sum(images))}{unused.length ? ` · ${unused.length} unused (${bytes(sum(unused))})` : ''}</span>
  {/if}
  {#if admin}
    <span class="acts">
      <button class="sm" disabled={!!busy || !dangling.length} onclick={() => run('prune', `/docker/images/prune${eq}`, { all: false }, `Remove ${dangling.length} untagged image(s) no container uses (${bytes(sum(dangling))})?`)}>{busy === 'prune' ? 'Removing…' : 'Remove untagged'}</button>
      <button class="sm danger" disabled={!!busy || !unused.length} onclick={() => run('prune-all', `/docker/images/prune${eq}`, { all: true }, `Remove all ${unused.length} image(s) no container uses (${bytes(sum(unused))})?\n\nThey'd be downloaded again if you start something that needs them.\n\nWith many images this can take a few minutes.`)}>{busy === 'prune-all' ? 'Removing…' : 'Remove all unused'}</button>
    </span>
  {/if}
</div>

<div class="panel">
  <table>
    <thead><tr><th>Image</th><th>ID</th><th>Used by</th><th class="num">Size</th><th>Created</th>{#if admin}<th></th>{/if}</tr></thead>
    <tbody>
      {#each images ?? [] as i (i.id)}
        <tr class:dim={!i.used_by.length}>
          <td class="mono">{#if i.dangling}<span class="faint">untagged</span>{:else}{i.tags.join(', ')}{/if}</td>
          <td class="mono faint">{i.id.replace('sha256:', '').slice(0, 12)}</td>
          <td>{#if i.used_by.length}{i.used_by.join(', ')}{:else}<span class="faint">unused</span>{/if}</td>
          <td class="num">{bytes(i.size)}</td>
          <td class="faint">{age(i.created)}</td>
          {#if admin}
            <td class="r">{#if !i.used_by.length}<button class="sm ghost" disabled={!!busy} onclick={() => run(i.id, `/docker/images/${i.id}/remove${eq}`, undefined, `Remove image ${i.tags[0] ?? i.id.slice(7, 19)} (${bytes(i.size)})?`)}>Remove</button>{/if}</td>
          {/if}
        </tr>
      {:else}
        <tr><td colspan="6" class="muted">{images ? 'No images.' : 'Loading…'}</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .toolbar { display: flex; align-items: center; gap: 12px; margin: 0 0 12px; font-size: 13px; }
  .acts { margin-left: auto; display: inline-flex; gap: 6px; }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  td { padding-top: 7px; padding-bottom: 7px; font-size: 13px; }
  tr.dim td { color: var(--muted); }
  .num { text-align: right; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .r { text-align: right; width: 1%; white-space: nowrap; }
</style>
