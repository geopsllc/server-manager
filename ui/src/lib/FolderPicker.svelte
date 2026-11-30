<script lang="ts">
  /** A path input with a browse button that walks the server's folders. */
  import { api } from './api';
  import Icon from './Icon.svelte';

  let { value = $bindable(''), placeholder = '/tank/share' }: { value: string; placeholder?: string } = $props();

  let open = $state(false);
  let at = $state('/');
  let dirs = $state<string[]>([]);
  let error = $state('');

  async function go(path: string) {
    error = '';
    try {
      const r = await api<{ path: string; dirs: string[] }>(`/dirs?path=${encodeURIComponent(path)}`);
      at = r.path;
      dirs = r.dirs;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  function browse() {
    open = !open;
    if (open) go(value.startsWith('/') ? value : '/');
  }

  const join = (a: string, b: string) => (a === '/' ? `/${b}` : `${a}/${b}`);
  const up = (p: string) => p.replace(/\/[^/]+\/?$/, '') || '/';
</script>

<div class="picker">
  <div class="row">
    <input class="mono" bind:value {placeholder} spellcheck="false" autocomplete="off" />
    <button type="button" onclick={browse}>{open ? 'Close' : 'Browse…'}</button>
  </div>
  {#if open}
    <div class="browser">
      <div class="crumbs">
        <button type="button" class="ghost sm" disabled={at === '/'} onclick={() => go(up(at))}>↑ Up</button>
        <span class="mono">{at}</span>
        <button type="button" class="sm primary" onclick={() => ((value = at), (open = false))}>Use this folder</button>
      </div>
      {#if error}
        <p class="err">{error}</p>
      {:else if !dirs.length}
        <p class="faint empty">No subfolders</p>
      {:else}
        <ul>
          {#each dirs as d}
            <li><button type="button" class="dir" ondblclick={() => ((value = join(at, d)), (open = false))} onclick={() => go(join(at, d))}><Icon name="shares" size={14} />{d}</button></li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>

<style>
  .picker { display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; gap: 8px; }
  .row input { flex: 1; min-width: 0; }
  .browser { border: 1px solid var(--border-strong); border-radius: 9px; background: var(--surface); overflow: hidden; }
  .crumbs { display: flex; align-items: center; gap: 8px; padding: 6px 8px; border-bottom: 1px solid var(--border); font-size: 12.5px; }
  .crumbs span { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  ul { list-style: none; margin: 0; padding: 4px; max-height: 210px; overflow-y: auto; }
  .dir { width: 100%; text-align: left; background: transparent; border: 0; padding: 5px 8px; font-size: 13px; display: flex; gap: 8px; border-radius: 6px; }
  .dir:hover { background: var(--surface-2) !important; }
  .dir :global(svg) { color: var(--faint); }
  .empty, .err { margin: 0; padding: 10px 12px; font-size: 12.5px; }
  .err { color: var(--bad); }
</style>
