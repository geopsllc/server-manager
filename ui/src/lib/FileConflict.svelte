<script lang="ts">
  /** "Already exists" dialog for a copy, move or upload. */
  import Icon from './Icon.svelte';
  import { bytes } from './format';
  import { baseOf, parentOf, when } from './fileUtil';
  import type { FsConflict } from './types';

  type Choice = 'keep_both' | 'replace' | 'skip' | 'merge' | 'stop';
  let { c, verb, onanswer }: { c: FsConflict; verb: string; onanswer: (choice: Choice, all: boolean) => void } = $props();
  let all = $state(false);
  let dirs = $derived(c.src_dir && c.dst_dir);
  const newer = (a: number, b: number) => a > b + 1;
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onanswer('stop', false)} />

<div class="backdrop">
  <div class="dialog">
    <h2><Icon name="alert" size={18} /> “{baseOf(c.dest)}” already exists</h2>
    <p class="muted">An item with this name is already in <span class="mono">{parentOf(c.dest)}</span>. What should happen to the one you're {verb}?</p>
    <div class="cmp">
      <div>
        <h4>{verb === 'uploading' ? 'Uploading' : 'Incoming'}</h4>
        <p>{c.src_dir ? 'Folder' : bytes(c.src_size)}</p>
        <p class:newer={newer(c.src_mtime, c.dst_mtime)}>{when(c.src_mtime)}{#if newer(c.src_mtime, c.dst_mtime)}{' · newer'}{/if}</p>
      </div>
      <div>
        <h4>Already there</h4>
        <p>{c.dst_dir ? 'Folder' : bytes(c.dst_size)}</p>
        <p class:newer={newer(c.dst_mtime, c.src_mtime)}>{when(c.dst_mtime)}{#if newer(c.dst_mtime, c.src_mtime)}{' · newer'}{/if}</p>
      </div>
    </div>
    {#if dirs}<p class="faint small">Merge puts the folder's contents into the existing folder, asking again about any files that clash.</p>{/if}
    <label class="check"><input type="checkbox" bind:checked={all} /> Apply to all {dirs ? 'folder conflicts' : 'conflicts'} in this transfer</label>
    <div class="actions">
      <button class="danger-text" onclick={() => onanswer('stop', false)}>Stop</button>
      <span class="grow"></span>
      <button onclick={() => onanswer('skip', all)}>Skip</button>
      <button onclick={() => onanswer('keep_both', all)}>Keep Both</button>
      <button onclick={() => onanswer('replace', all)}>Replace</button>
      {#if dirs}<button class="primary" onclick={() => onanswer('merge', all)}>Merge</button>{/if}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.55); backdrop-filter: blur(2px); display: grid; place-items: center; z-index: 70; }
  .dialog { width: min(520px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 18px 20px; display: flex; flex-direction: column; gap: 10px; }
  h2 { margin: 0; font-size: 15.5px; display: flex; align-items: center; gap: 8px; word-break: break-all; }
  h2 :global(svg) { color: var(--warn); flex: none; }
  p { margin: 0; font-size: 13px; overflow-wrap: anywhere; }
  .small { font-size: 12px; }
  .cmp { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
  .cmp div { background: var(--bg-2); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; display: flex; flex-direction: column; gap: 2px; }
  h4 { margin: 0 0 2px; font-size: 11px; text-transform: uppercase; letter-spacing: 0.05em; color: var(--faint); }
  .newer { color: var(--accent); }
  .check { display: flex; align-items: center; gap: 8px; font-size: 13px; }
  .check input { accent-color: var(--accent); }
  .actions { display: flex; gap: 8px; align-items: center; margin-top: 4px; }
  .grow { flex: 1; }
  .danger-text { color: var(--bad); }
</style>
