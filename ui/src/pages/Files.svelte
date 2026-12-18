<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Icon from '../lib/Icon.svelte';
  import FilePane from '../lib/FilePane.svelte';
  import FileTransfers from '../lib/FileTransfers.svelte';
  import FileConflict from '../lib/FileConflict.svelte';
  import FileInfo from '../lib/FileInfo.svelte';
  import QuickLook from '../lib/QuickLook.svelte';
  import { baseOf, dlUrl, freeName, isDir, joinPath, parentOf, zipUrl } from '../lib/fileUtil';
  import { answer as upAnswer, collect, fromInput, onUploadFinished, start as upStart, uploads } from '../lib/uploads.svelte';
  import type { FsEntry, FsJob, FsPlace, Me } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  const saved = JSON.parse(localStorage.getItem('sm-files') ?? '{}');
  let paths = $state<[string, string]>([saved.left ?? '/', saved.right ?? '/']);
  let sel = $state<[string[], string[]]>([[], []]);
  let active = $state<0 | 1>(saved.active ?? 0);
  let favorites = $state<string[]>(saved.favorites ?? []);
  let hidden = $state<boolean>(saved.hidden ?? false);
  $effect(() => {
    localStorage.setItem('sm-files', JSON.stringify({ left: paths[0], right: paths[1], active, favorites, hidden }));
  });

  let panes = $state<FilePane[]>([]);
  let places = $state<FsPlace[]>([]);
  let jobs = $state<FsJob[]>([]);
  let clip = $state<{ op: 'cut' | 'copy'; paths: string[] } | null>(null);
  let menu = $state<{ x: number; y: number; on: 'items' | 'bg' } | null>(null);
  let info = $state<string | null>(null);
  let ql = $state<{ path: string; entry: FsEntry } | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);
  let fileInput = $state<HTMLInputElement>();
  let folderInput = $state<HTMLInputElement>();

  const pane = () => panes[active];
  let selCount = $derived(sel[active].length);

  /** Only errors pop up; successful actions show their result in the panes. */
  function flash(cls: 'bad', text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), 8000);
  }
  const fail = (e: unknown) => flash('bad', e instanceof ApiError ? e.message : e instanceof Error ? e.message : String(e));
  const reloadAll = () => panes.forEach((p) => p?.reload());

  // ---------- jobs ----------

  let lastProgress = '';
  async function loadJobs() {
    try {
      jobs = await api<FsJob[]>('/files/jobs');
      const sig = jobs.map((j) => `${j.id}:${j.done_files}:${j.state}`).join(',');
      if (sig !== lastProgress) {
        lastProgress = sig;
        reloadAll();
      }
    } catch {
      /* keep the last list */
    }
  }
  onMount(() => {
    if (!admin) return;
    api<FsPlace[]>('/files/places').then((p) => (places = p)).catch(fail);
    loadJobs();
    let t: ReturnType<typeof setTimeout>;
    const poll = () => {
      const busy = jobs.some((j) => !['done', 'stopped', 'failed', 'interrupted'].includes(j.state));
      t = setTimeout(() => loadJobs().finally(poll), busy ? 1000 : 4000);
    };
    poll();
    onUploadFinished(reloadAll);
    return () => clearTimeout(t);
  });

  async function jobAction(id: number, action: 'pause' | 'resume' | 'cancel' | 'dismiss') {
    try {
      await post(`/files/jobs/${id}/${action}`);
    } catch (e) {
      if (action !== 'dismiss') fail(e);
    }
    loadJobs();
  }

  let conflictJob = $derived(jobs.find((j) => j.state === 'conflict' && j.conflict));
  let conflictUpload = $derived(uploads.list.find((u) => u.state === 'conflict' && u.conflict));
  async function resolve(id: number, choice: string, all: boolean) {
    try {
      await post(`/files/jobs/${id}/resolve`, { choice, apply_all: all });
    } catch (e) {
      fail(e);
    }
    loadJobs();
  }

  /** Progress shown on the destination row of each pane. */
  const incomingFor = (dir: string) => [
    ...jobs.filter((j) => ['running', 'paused', 'conflict'].includes(j.state) && j.current_top && parentOf(j.current_top) === dir).map((j) => ({ name: baseOf(j.current_top), done: j.top_done, total: j.top_total })),
    ...uploads.list.filter((u) => u.state === 'running' && u.currentName && u.currentDir === dir).map((u) => ({ name: u.currentName, done: u.current, total: u.currentSize })),
  ];

  /** Which pane shows a transfer's card: the one showing its destination, else the one not showing its source. */
  function cardSide(dest: string, source: string): 0 | 1 {
    if (paths[active] === dest) return active;
    if (paths[1 - active] === dest) return (1 - active) as 0 | 1;
    if (source && paths[active] === parentOf(source)) return (1 - active) as 0 | 1;
    return active;
  }

  // ---------- operations ----------

  async function transfer(op: 'copy' | 'move', sources: string[], dest: string) {
    if (op === 'move' && sources.every((s) => parentOf(s) === dest)) return;
    try {
      await post('/files/transfer', { op, sources, dest, skip_identical: true });
      loadJobs();
    } catch (e) {
      fail(e);
    }
  }

  const copy = (op: 'cut' | 'copy') => {
    const p = pane()?.selectedPaths() ?? [];
    if (p.length) clip = { op, paths: p };
  };
  async function paste(into = paths[active]) {
    if (!clip) return;
    const c = clip;
    if (c.op === 'cut') clip = null;
    await transfer(c.op === 'cut' ? 'move' : 'copy', c.paths, into);
  }

  async function remove() {
    const p = pane()?.selectedPaths() ?? [];
    if (!p.length) return;
    const what = p.length === 1 ? `“${baseOf(p[0])}”` : `${p.length} items`;
    if (!confirm(`Delete ${what} permanently?\n\nThere is no trash: this can't be undone.`)) return;
    try {
      await post('/files/delete', { paths: p });
    } catch (e) {
      fail(e);
    }
    reloadAll();
  }

  async function create(kind: 'folder' | 'file') {
    const p = pane();
    if (!p) return;
    const dir = paths[active];
    const name = freeName(new Set(p.entries().map((e) => e.name)), kind === 'folder' ? 'untitled folder' : 'untitled.txt', kind === 'folder');
    try {
      await post(kind === 'folder' ? '/files/mkdir' : '/files/new-file', { path: joinPath(dir, name) });
      await p.reload();
      p.selectNames([name]);
      await tick();
      p.startRename(name);
    } catch (e) {
      fail(e);
    }
  }

  /** One file downloads as itself; a folder or several items come as one zip. */
  async function download() {
    const p = pane();
    const ents = p?.selectedEntries() ?? [];
    if (!p || !ents.length) return;
    const one = ents.length === 1 && !isDir(ents[0]);
    try {
      // Secrets (e.g. /etc/shadow, ~/.ssh) need a fresh password; ask before the link opens.
      await post('/files/access', { read: p.selectedPaths(), recursive: !one });
    } catch (e) {
      fail(e);
      return;
    }
    const a = document.createElement('a');
    a.href = one ? dlUrl(p.selectedPaths()[0]) : zipUrl(p.selectedPaths());
    a.download = '';
    a.click();
  }

  function quickLook() {
    const e = pane()?.selectedEntries()[0];
    if (e && !isDir(e)) ql = { path: joinPath(paths[active], e.name), entry: e };
  }
  function qlStep(d: number) {
    const p = pane();
    if (!p) return;
    p.move(d, false);
    const e = p.selectedEntries()[0];
    if (e && !isDir(e)) ql = { path: joinPath(paths[active], e.name), entry: e };
  }

  function toggleFav(p: string) {
    favorites = favorites.includes(p) ? favorites.filter((f) => f !== p) : [...favorites, p];
  }

  function copyPath() {
    const p = pane()?.selectedPaths() ?? [];
    navigator.clipboard?.writeText((p.length ? p : [paths[active]]).join('\n'));
  }

  async function dropFiles(dt: DataTransfer, dest: string) {
    try {
      upStart(dest, await collect(dt));
    } catch (e) {
      fail(e);
    }
  }
  function pick(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    if (input.files?.length) upStart(paths[active], fromInput(input.files));
    input.value = '';
  }

  // ---------- keyboard ----------

  function key(e: KeyboardEvent) {
    if (!admin || menu || info || ql || conflictJob || conflictUpload) return;
    const t = e.target as HTMLElement;
    if (t.closest('input, textarea, select, [contenteditable]')) return;
    const p = pane();
    if (!p) return;
    const mod = e.metaKey || e.ctrlKey;
    const k = e.key;
    const handled = () => e.preventDefault();
    if (k === 'Tab') {
      handled();
      active = active ? 0 : 1;
    } else if (k === 'ArrowDown' && mod) {
      handled();
      p.openSelected();
    } else if (k === 'ArrowUp' && mod) {
      handled();
      p.up();
    } else if (k === 'ArrowDown' || k === 'ArrowUp') {
      handled();
      p.move(k === 'ArrowDown' ? 1 : -1, e.shiftKey);
    } else if (k === 'Enter') {
      handled();
      p.startRename();
    } else if (k === ' ') {
      handled();
      quickLook();
    } else if (mod && k === 'c') {
      handled();
      copy('copy');
    } else if (mod && k === 'x') {
      handled();
      copy('cut');
    } else if (mod && k === 'v') {
      handled();
      paste();
    } else if (mod && k === 'a') {
      handled();
      p.selectAll();
    } else if (mod && (k === 'Backspace' || k === 'Delete')) {
      handled();
      remove();
    } else if (mod && k === '[') {
      handled();
      p.goBack();
    } else if (mod && k === ']') {
      handled();
      p.goForward();
    } else if (mod && e.shiftKey && k.toLowerCase() === 'n') {
      handled();
      create('folder');
    } else if (mod && k === 'i') {
      handled();
      if (selCount <= 1) info = p.selectedPaths()[0] ?? paths[active];
    } else if (k === 'Escape') {
      p.selectNames([]);
      if (clip?.op === 'cut') clip = null;
    } else if (!mod && !e.altKey && k.length === 1) {
      p.typeSelect(k);
    }
  }

  // ---------- context menu ----------

  type Item = { label: string; icon?: string; keys?: string; act: () => void; danger?: boolean; off?: boolean } | 'sep';
  let menuItems = $derived.by((): Item[] => {
    if (!menu) return [];
    const p = panes[active];
    const ents = p?.selectedEntries() ?? [];
    const one = ents.length === 1 ? ents[0] : null;
    const dir = paths[active];
    const bg: Item[] = [
      { label: 'New Folder', icon: 'newfolder', keys: '⇧⌘N', act: () => create('folder') },
      { label: 'New Text File', icon: 'file', act: () => create('file') },
      'sep',
      { label: clip ? `Paste ${clip.paths.length === 1 ? baseOf(clip.paths[0]) : `${clip.paths.length} items`}` : 'Paste', icon: 'paste', keys: '⌘V', act: () => paste(), off: !clip },
      { label: 'Upload Files…', icon: 'upload', act: () => fileInput?.click() },
      { label: 'Upload Folder…', icon: 'upload', act: () => folderInput?.click() },
      'sep',
      { label: 'Get Info', icon: 'info', keys: '⌘I', act: () => (info = dir) },
      { label: favorites.includes(dir) ? 'Remove from Favorites' : 'Add to Favorites', icon: 'star', act: () => toggleFav(dir) },
      { label: 'Copy Path', icon: 'link', act: copyPath },
      { label: hidden ? 'Hide Hidden Files' : 'Show Hidden Files', icon: 'eye', act: () => (hidden = !hidden) },
      { label: 'Refresh', icon: 'refresh', act: reloadAll },
    ];
    if (menu.on === 'bg' || !ents.length) return bg;
    return [
      one && isDir(one)
        ? { label: 'Open', icon: 'folder', keys: '⌘↓', act: () => p.openSelected() }
        : { label: 'Quick Look', icon: 'eye', keys: 'Space', act: quickLook, off: !one },
      { label: ents.length > 1 ? `Download ${ents.length} Items as Zip` : one && isDir(one) ? 'Download as Zip' : 'Download', icon: 'download', act: download },
      'sep',
      { label: 'Cut', icon: 'cut', keys: '⌘X', act: () => copy('cut') },
      { label: 'Copy', icon: 'copy', keys: '⌘C', act: () => copy('copy') },
      ...(one && isDir(one) && clip ? [{ label: `Paste into “${one.name}”`, icon: 'paste', act: () => paste(joinPath(dir, one.name)) } as Item] : []),
      { label: 'Duplicate', icon: 'files', act: () => transfer('copy', p.selectedPaths(), dir) },
      'sep',
      { label: 'Rename', icon: 'text', keys: '↩', act: () => p.startRename(), off: !one },
      { label: 'Get Info', icon: 'info', keys: '⌘I', act: () => (info = p.selectedPaths()[0]), off: !one },
      ...(one && isDir(one) ? [{ label: favorites.includes(joinPath(dir, one.name)) ? 'Remove from Favorites' : 'Add to Favorites', icon: 'star', act: () => toggleFav(joinPath(dir, one.name)) } as Item] : []),
      { label: 'Copy Path', icon: 'link', act: copyPath },
      'sep',
      { label: ents.length > 1 ? `Delete ${ents.length} Items…` : 'Delete…', icon: 'delete', keys: '⌘⌫', act: remove, danger: true },
    ];
  });

  function openMenu(e: MouseEvent, on: 'items' | 'bg', side: 0 | 1) {
    active = side;
    const h = on === 'bg' ? 360 : 470;
    menu = { x: Math.min(e.clientX, innerWidth - 270), y: Math.min(e.clientY, innerHeight - h), on };
  }
</script>

<svelte:window onkeydown={key} />

<div class="page files">
  <div class="page-head">
    <h1>Files</h1>
    <div class="tools">
      <button class="tb" title="Cut (⌘X)" disabled={!selCount} onclick={() => copy('cut')}><Icon name="cut" size={16} /></button>
      <button class="tb" title="Copy (⌘C)" disabled={!selCount} onclick={() => copy('copy')}><Icon name="copy" size={16} /></button>
      <button class="tb" title="Paste (⌘V)" disabled={!clip} onclick={() => paste()}><Icon name="paste" size={16} /></button>
      <span class="div"></span>
      <button class="tb" title="New folder (⇧⌘N)" onclick={() => create('folder')}><Icon name="newfolder" size={16} /></button>
      <button class="tb" title="Upload files" onclick={() => fileInput?.click()}><Icon name="upload" size={16} /></button>
      <button class="tb" title="Download" disabled={!selCount} onclick={download}><Icon name="download" size={16} /></button>
      <span class="div"></span>
      <button class="tb" title="Quick Look (space)" disabled={selCount !== 1} onclick={quickLook}><Icon name="eye" size={16} /></button>
      <button class="tb" title="Get Info (⌘I)" disabled={selCount > 1} onclick={() => (info = pane()?.selectedPaths()[0] ?? paths[active])}><Icon name="info" size={16} /></button>
      <button class="tb danger" title="Delete (⌘⌫)" disabled={!selCount} onclick={remove}><Icon name="delete" size={16} /></button>
      <span class="div"></span>
      <button class="tb" class:on={hidden} title={hidden ? 'Hide hidden files' : 'Show hidden files'} onclick={() => (hidden = !hidden)}><Icon name="eye" size={16} /><span class="dot">.</span></button>
    </div>
    <span class="hint faint">Drag to move · ⌥-drag to copy · drop files from your computer to upload</span>
  </div>

  {#if !admin}
    <p class="muted">Only administrators can browse files.</p>
  {:else}
    <div class="panes">
      {#each [0, 1] as const as side}
        <FilePane
          bind:this={panes[side]}
          bind:path={paths[side]}
          bind:selected={sel[side]}
          active={active === side}
          {places}
          {favorites}
          {hidden}
          cut={clip?.op === 'cut' ? clip.paths : []}
          incoming={incomingFor(paths[side])}
          onactivate={() => (active = side)}
          onmenu={(e, on) => openMenu(e, on, side)}
          ondropitems={(sources, dest, isCopy) => transfer(isCopy ? 'copy' : 'move', sources, dest)}
          ondropfiles={dropFiles}
          onopen={(path, entry) => (ql = { path, entry })}
          ontogglefav={toggleFav}
          onerror={(m) => flash('bad', m)}
        >
          <FileTransfers {jobs} onaction={jobAction} mine={(d, s) => cardSide(d, s) === side} />
        </FilePane>
      {/each}
    </div>
  {/if}
</div>

<input bind:this={fileInput} type="file" multiple hidden onchange={pick} />
<input bind:this={folderInput} type="file" webkitdirectory hidden onchange={pick} />

{#if menu}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="shield" onclick={() => (menu = null)} oncontextmenu={(e) => { e.preventDefault(); menu = null; }}></div>
  <div class="menu" style:left="{menu.x}px" style:top="{menu.y}px">
    {#each menuItems as it}
      {#if it === 'sep'}
        <div class="msep"></div>
      {:else}
        <button class="mi" class:danger={it.danger} disabled={it.off} onclick={() => { menu = null; it.act(); }}>
          <span class="mic">{#if it.icon}<Icon name={it.icon} size={14} />{/if}</span>
          <span class="ml">{it.label}</span>
          {#if it.keys}<span class="mk">{it.keys}</span>{/if}
        </button>
      {/if}
    {/each}
  </div>
{/if}

{#if info}
  <FileInfo path={info} onclose={() => (info = null)} ondone={() => { info = null; reloadAll(); }} />
{/if}
{#if ql}
  <QuickLook path={ql.path} entry={ql.entry} onclose={() => (ql = null)} onstep={qlStep} />
{/if}
{#if conflictJob?.conflict}
  {@const j = conflictJob}
  <FileConflict c={j.conflict!} verb={j.op === 'move' ? 'moving' : 'copying'} onanswer={(c, all) => resolve(j.id, c, all)} />
{:else if conflictUpload?.conflict}
  {@const u = conflictUpload}
  <FileConflict c={u.conflict!} verb="uploading" onanswer={(c, all) => upAnswer(u.id, c, all)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .files { display: flex; flex-direction: column; height: 100vh; box-sizing: border-box; padding: 14px 10px 10px; max-width: none; min-height: 420px; }
  .page-head { flex: none; display: flex; align-items: center; gap: 18px; margin-bottom: 12px; }
  h1 { margin: 0; }
  .tools { display: flex; align-items: center; gap: 2px; background: var(--surface); border: 1px solid var(--border); border-radius: 9px; padding: 3px; }
  .tb { all: unset; cursor: pointer; width: 30px; height: 28px; display: grid; place-items: center; border-radius: 6px; color: var(--muted); position: relative; }
  .tb:hover:not(:disabled) { background: var(--surface-2); color: var(--text); }
  .tb:disabled { opacity: 0.3; cursor: default; }
  .tb.danger:hover:not(:disabled) { color: var(--bad); }
  .tb.on { color: var(--accent); background: var(--accent-dim); }
  .dot { position: absolute; right: 4px; bottom: 1px; font-weight: 700; font-size: 13px; }
  .div { width: 1px; height: 18px; background: var(--border); margin: 0 4px; }
  .hint { margin-left: auto; font-size: 12px; }
  .panes { flex: 1; min-height: 0; display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .shield { position: fixed; inset: 0; z-index: 54; }
  .menu { position: fixed; z-index: 55; min-width: 240px; background: var(--surface-2); border: 1px solid var(--border-strong); border-radius: 10px; padding: 5px; box-shadow: 0 14px 44px rgba(0, 0, 0, 0.5); animation: fade 0.08s ease; }
  .mi { all: unset; cursor: pointer; display: flex; align-items: center; gap: 9px; width: 100%; box-sizing: border-box; padding: 5px 9px; border-radius: 6px; font-size: 13px; }
  .mi:hover:not(:disabled) { background: var(--accent); color: #0b1620; }
  .mi:hover:not(:disabled) .mk, .mi:hover:not(:disabled) .mic { color: #0b1620; }
  .mi:disabled { opacity: 0.4; cursor: default; }
  .mi.danger { color: var(--bad); }
  .mi.danger:hover { background: var(--bad); color: #fff; }
  .mic { width: 16px; display: grid; place-items: center; color: var(--muted); }
  .ml { flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 300px; }
  .mk { color: var(--faint); font-size: 11.5px; }
  .msep { height: 1px; background: var(--border); margin: 4px 6px; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 80; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); width: max-content; max-width: min(720px, calc(100vw - 40px)); box-sizing: border-box; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 40vh; overflow: auto; }
    .toast.bad { color: var(--bad); }
  @keyframes fade { from { opacity: 0; transform: scale(0.98); } }
</style>
