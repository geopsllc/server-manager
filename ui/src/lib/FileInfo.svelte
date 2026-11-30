<script lang="ts">
  /** Get Info: size (folders are counted), dates, owner, group and permissions. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import { bytes } from './format';
  import { iconOf, perms, when } from './fileUtil';
  import type { FsInfo } from './types';

  let { path, onclose, ondone }: { path: string; onclose: () => void; ondone: (msg: string) => void } = $props();
  let info = $state<FsInfo | null>(null);
  let err = $state('');
  let owner = $state('');
  let group = $state('');
  let mode = $state(0);
  let recursive = $state(false);
  let busy = $state(false);

  onMount(async () => {
    try {
      info = await api<FsInfo>(`/files/stat?path=${encodeURIComponent(path)}`);
      owner = info.entry.user;
      group = info.entry.group;
      mode = info.entry.mode & 0o7777;
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    }
  });

  let dir = $derived(info?.entry.type === 'dir');
  let changed = $derived(!!info && (owner !== info.entry.user || group !== info.entry.group || mode !== (info.entry.mode & 0o7777)));
  const bit = (b: number) => (mode & b) !== 0;
  const flip = (b: number) => (mode ^= b);
  let octal = $derived(mode.toString(8).padStart(3, '0'));

  async function apply() {
    if (!info) return;
    if (recursive && !confirm(`Apply to ${path} and everything inside it (${info.files.toLocaleString()} files, ${info.dirs.toLocaleString()} folders)?`)) return;
    busy = true;
    err = '';
    try {
      const r = await post<{ message: string }>('/files/attrs', {
        paths: [path],
        owner: owner !== info.entry.user ? owner.trim() : null,
        group: group !== info.entry.group ? group.trim() : null,
        mode: mode !== (info.entry.mode & 0o7777) || recursive ? mode : null,
        recursive,
      });
      ondone(r.message);
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="dialog">
    {#if !info}
      <p class={err ? 'err' : 'muted'}>{err || 'Reading…'}</p>
    {:else}
      <div class="head">
        <span class="big"><Icon name={iconOf(info.entry)} size={30} /></span>
        <div>
          <h2>{info.entry.name}</h2>
          <p class="muted">{dir ? `Folder · ${info.files.toLocaleString()} files, ${info.dirs.toLocaleString()} folders` : info.entry.type === 'link' ? 'Symbolic link' : 'File'}</p>
        </div>
      </div>
      <dl>
        <dt>Size</dt><dd>{bytes(info.total)} <span class="faint">({info.total.toLocaleString()} bytes){#if info.partial}{' · still counting when time ran out'}{/if}</span></dd>
        <dt>Where</dt><dd class="mono">{info.path}</dd>
        {#if info.entry.target}<dt>Points to</dt><dd class="mono">{info.entry.target}</dd>{/if}
        <dt>Modified</dt><dd>{when(info.entry.mtime)}</dd>
        <dt>Filesystem</dt><dd class="mono">{info.mount}</dd>
      </dl>
      <h3>Ownership and permissions</h3>
      <div class="own">
        <label>Owner <input bind:value={owner} spellcheck="false" /></label>
        <label>Group <input bind:value={group} spellcheck="false" /></label>
      </div>
      <table class="perm">
        <thead><tr><th></th><th>Read</th><th>Write</th><th>{dir ? 'Open' : 'Run'}</th></tr></thead>
        <tbody>
          {#each [['Owner', 6], ['Group', 3], ['Everyone', 0]] as [who, sh]}
            <tr>
              <td>{who}</td>
              {#each [4, 2, 1] as b}<td><input type="checkbox" checked={bit(b << (sh as number))} onchange={() => flip(b << (sh as number))} /></td>{/each}
            </tr>
          {/each}
        </tbody>
      </table>
      <p class="faint small mono">{perms(mode, info.entry.type)} · {octal}</p>
      {#if dir}<label class="check"><input type="checkbox" bind:checked={recursive} /> Also apply to everything inside (files keep execute only where they had it)</label>{/if}
      {#if err}<p class="err">{err}</p>{/if}
      <div class="actions">
        <button onclick={onclose}>Close</button>
        <button class="primary" disabled={busy || (!changed && !recursive)} onclick={apply}>{busy ? 'Applying…' : 'Apply'}</button>
      </div>
    {/if}
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.55); backdrop-filter: blur(2px); display: grid; place-items: center; z-index: 60; }
  .dialog { width: min(520px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 18px 20px; display: flex; flex-direction: column; gap: 10px; }
  .head { display: flex; gap: 12px; align-items: center; }
  .big { color: var(--accent); }
  h2 { margin: 0; font-size: 16px; word-break: break-all; }
  h3 { margin: 6px 0 0; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); }
  p { margin: 0; font-size: 13px; }
  .small { font-size: 11.5px; }
  dl { display: grid; grid-template-columns: 90px 1fr; gap: 4px 12px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; word-break: break-all; }
  .own { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
  .own label { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--muted); }
  .perm { width: auto; font-size: 12.5px; }
  .perm th, .perm td { padding: 3px 12px 3px 0; text-align: center; }
  .perm td:first-child { text-align: left; color: var(--muted); }
  .perm input, .check input { accent-color: var(--accent); }
  .check { display: flex; gap: 8px; align-items: center; font-size: 12.5px; }
  .err { color: var(--bad); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
