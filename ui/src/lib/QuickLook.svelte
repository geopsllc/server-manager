<script lang="ts">
  /** Space-bar preview of images, video, audio and text; ←/→ step through the folder. */
  import Icon from './Icon.svelte';
  import { bytes } from './format';
  import { dlUrl, previewKind, when } from './fileUtil';
  import { ApiError, post } from './api';
  import type { FsEntry } from './types';

  let { path, entry, onclose, onstep }: { path: string; entry: FsEntry; onclose: () => void; onstep: (d: number) => void } = $props();
  let kind = $derived(previewKind(entry.name));
  let text = $state<string | null>(null);
  /** The path the session may read now (secrets need a fresh password first). */
  let allowed = $state('');
  let denied = $state('');
  const MAX_TEXT = 512 * 1024;

  $effect(() => {
    const p = path;
    allowed = '';
    denied = '';
    post('/files/access', { read: [p] })
      .then(() => p === path && (allowed = p))
      .catch((e) => p === path && (denied = e instanceof ApiError ? e.message : String(e)));
  });

  $effect(() => {
    text = null;
    if (kind !== 'text' || entry.size > MAX_TEXT || allowed !== path) return;
    const p = path;
    fetch(dlUrl(p, true))
      .then((r) => (r.ok ? r.text() : Promise.reject()))
      .then((t) => p === path && (text = t))
      .catch(() => (text = ''));
  });

  function key(e: KeyboardEvent) {
    if (e.key === 'Escape' || e.key === ' ') {
      e.preventDefault();
      onclose();
    } else if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      e.preventDefault();
      onstep(1);
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      e.preventDefault();
      onstep(-1);
    }
  }
</script>

<svelte:window onkeydown={key} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="ql">
    <header>
      <span class="name">{entry.name}</span>
      <span class="faint">{bytes(entry.size)} · {when(entry.mtime)}</span>
      <a class="ib" href={dlUrl(path)} download title="Download"><Icon name="download" size={15} /></a>
      <button class="ib" onclick={onclose} title="Close (space)"><Icon name="x" size={15} /></button>
    </header>
    <div class="body">
      {#if denied}
        <div class="none"><Icon name="file" size={42} /><p>{denied}</p></div>
      {:else if allowed !== path}
        <p class="muted">Loading…</p>
      {:else if kind === 'image'}
        <img src={dlUrl(path, true)} alt={entry.name} />
      {:else if kind === 'video'}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={dlUrl(path, true)} controls autoplay></video>
      {:else if kind === 'audio'}
        <audio src={dlUrl(path, true)} controls autoplay></audio>
      {:else if kind === 'text' && entry.size <= MAX_TEXT}
        {#if text === null}<p class="muted">Loading…</p>{:else}<pre>{text || '(empty)'}</pre>{/if}
      {:else}
        <div class="none"><Icon name="file" size={42} /><p>No preview for this kind of file.</p><a class="btn" href={dlUrl(path)} download>Download</a></div>
      {/if}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.7); backdrop-filter: blur(4px); display: grid; place-items: center; z-index: 65; }
  .ql { width: min(1100px, 92vw); height: min(780px, 88vh); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; display: flex; flex-direction: column; overflow: hidden; box-shadow: 0 30px 80px rgba(0, 0, 0, 0.5); }
  header { flex: none; display: flex; align-items: center; gap: 12px; padding: 10px 14px; border-bottom: 1px solid var(--border); font-size: 13px; }
  .name { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  header .faint { flex: 1; font-size: 12px; white-space: nowrap; }
  .ib { all: unset; cursor: pointer; width: 26px; height: 26px; display: grid; place-items: center; border-radius: 6px; color: var(--muted); }
  .ib:hover { background: var(--surface-2); color: var(--text); }
  .body { flex: 1; min-height: 0; display: grid; place-items: center; background: var(--bg); overflow: auto; }
  img, video { max-width: 100%; max-height: 100%; object-fit: contain; }
  pre { align-self: start; justify-self: stretch; margin: 0; padding: 14px 18px; font-size: 12.5px; line-height: 1.5; white-space: pre-wrap; word-break: break-word; }
  .none { display: flex; flex-direction: column; align-items: center; gap: 10px; color: var(--muted); }
  .btn { color: var(--accent); }
</style>
