<script lang="ts" module>
  /** Paths being dragged from any pane (dataTransfer can't be read during dragover). */
  export const drag: { paths: string[] } = { paths: [] };
</script>

<script lang="ts">
  import { onMount, tick, type Snippet } from 'svelte';
  import { api, ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import { bytes } from './format';
  import { baseOf, iconOf, isDir, joinPath, parentOf, perms, when } from './fileUtil';
  import type { FsEntry, FsListing, FsPlace } from './types';

  type Incoming = { name: string; done: number; total: number };
  let {
    path = $bindable('/'),
    selected = $bindable<string[]>([]),
    active,
    places,
    favorites,
    hidden,
    cut,
    incoming,
    onactivate,
    onmenu,
    ondropitems,
    ondropfiles,
    onopen,
    ontogglefav,
    onerror,
    children,
  }: {
    path?: string;
    selected?: string[];
    active: boolean;
    places: FsPlace[];
    favorites: string[];
    hidden: boolean;
    /** Paths on the clipboard as "cut" (shown dimmed). */
    cut: string[];
    incoming: Incoming[];
    onactivate: () => void;
    onmenu: (e: MouseEvent, on: 'items' | 'bg') => void;
    ondropitems: (sources: string[], dest: string, copy: boolean) => void;
    ondropfiles: (dt: DataTransfer, dest: string) => void;
    onopen: (path: string, e: FsEntry) => void;
    ontogglefav: (path: string) => void;
    onerror: (msg: string) => void;
    /** Transfer cards for jobs into this pane, between the list and the status bar. */
    children?: Snippet;
  } = $props();

  let listing = $state<FsListing | null>(null);
  let err = $state('');
  let back = $state<string[]>([]);
  let fwd = $state<string[]>([]);
  let sortKey = $state<'name' | 'size' | 'mtime' | 'user' | 'mode'>('name');
  let desc = $state(false);
  let anchor = $state<string | null>(null);
  let renaming = $state<string | null>(null);
  let renameValue = $state('');
  let editingPath = $state(false);
  let pathText = $state('');
  let dropOn = $state<string | null>(null);
  let placesOpen = $state(false);
  let listEl = $state<HTMLDivElement>();

  // ---------- loading ----------

  let seq = 0;
  async function load(p: string): Promise<boolean> {
    const n = ++seq;
    try {
      const l = await api<FsListing>(`/files/list?path=${encodeURIComponent(p)}`);
      if (n !== seq) return false;
      listing = l;
      err = '';
      path = l.path;
      const names = new Set(l.entries.map((e) => e.name));
      selected = selected.filter((s) => names.has(s));
      return true;
    } catch (e) {
      if (n === seq) err = e instanceof ApiError ? e.message : String(e);
      return false;
    }
  }

  export async function go(p: string, push = true) {
    if (p === path && listing) return reload();
    const from = path;
    selected = [];
    anchor = null;
    renaming = null;
    if (await load(p)) {
      if (push && from !== p) {
        back = [...back, from].slice(-50);
        fwd = [];
      }
      listEl?.scrollTo(0, 0);
    }
  }
  export const reload = () => load(path);
  export const goBack = () => {
    const p = back.at(-1);
    if (p === undefined) return;
    back = back.slice(0, -1);
    fwd = [path, ...fwd];
    go(p, false);
  };
  export const goForward = () => {
    const p = fwd[0];
    if (p === undefined) return;
    fwd = fwd.slice(1);
    back = [...back, path];
    go(p, false);
  };
  export async function up() {
    if (path === '/') return;
    const child = baseOf(path);
    await go(parentOf(path));
    selected = [child];
    anchor = child;
    scrollTo(child);
  }

  onMount(() => {
    load(path).then((ok) => !ok && load('/'));
    const t = setInterval(() => !document.hidden && !renaming && load(path), 5000);
    return () => clearInterval(t);
  });

  // ---------- view ----------

  let rows = $derived.by(() => {
    const list = (listing?.entries ?? []).filter((e) => hidden || !e.name.startsWith('.'));
    const dir = desc ? -1 : 1;
    const by = (a: FsEntry, b: FsEntry) => {
      const d = Number(isDir(b)) - Number(isDir(a));
      if (d) return d;
      let r = 0;
      if (sortKey === 'size') r = a.size - b.size;
      else if (sortKey === 'mtime') r = a.mtime - b.mtime;
      else if (sortKey === 'user') r = `${a.user}:${a.group}`.localeCompare(`${b.user}:${b.group}`);
      else if (sortKey === 'mode') r = a.mode - b.mode;
      return dir * (r || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }));
    };
    return list.sort(by);
  });
  let ghosts = $derived(incoming.filter((i) => !(listing?.entries ?? []).some((e) => e.name === i.name)));
  const COLS = [['size', 'Size'], ['mtime', 'Modified'], ['user', 'Owner'], ['mode', 'Permissions']] as const;
  type Col = (typeof COLS)[number][0];
  let times = $derived(new Map(rows.map((e) => [e.name, when(e.mtime)])));
  const pen = document.createElement('canvas').getContext('2d')!;
  /** The widest of these strings; .sizer then renders it to get the column's exact width. */
  function widestOf(texts: Iterable<string>, mono = false) {
    pen.font = mono ? '12px monospace' : `12px ${getComputedStyle(document.body).fontFamily}`;
    let best = '';
    let max = 0;
    for (const t of new Set(texts)) {
      const w = pen.measureText(t).width;
      if (w > max) [best, max] = [t, w];
    }
    return best;
  }
  let wSize = $derived(widestOf([...rows.map((e) => (isDir(e) ? '—' : bytes(e.size))), ...ghosts.map((g) => bytes(g.done))]));
  let wTime = $derived(widestOf(times.values()));
  let wUser = $derived(widestOf(rows.map((e) => e.user)));
  let wMode = $derived(widestOf(rows.map((e) => perms(e.mode, e.type)), true));
  let widest = $derived<Record<Col, string>>({ size: wSize, mtime: wTime, user: wUser, mode: wMode });
  let colW = $state<Record<Col, number>>({ size: 60, mtime: 136, user: 60, mode: 86 });
  let sizer = $state<HTMLElement | null>(null);
  // bind:offsetWidth follows font changes but only reports a frame later: measure a new list
  // right away, so it's never drawn with the last one's widths.
  $effect(() => {
    void [widest, sortKey];
    if (sizer) COLS.forEach(([k], i) => (colW[k] = (sizer!.children[i] as HTMLElement).offsetWidth));
  });
  const progressOf = (name: string) => incoming.find((i) => i.name === name);
  let mount = $derived(places.find((p) => p.type === 'mount' && p.path === listing?.mount));
  let selBytes = $derived(rows.filter((r) => selected.includes(r.name)).reduce((s, r) => s + (isDir(r) ? 0 : r.size), 0));
  let crumbs = $derived(path === '/' ? [] : path.slice(1).split('/'));
  let fav = $derived(favorites.includes(path));

  export const entries = () => rows;
  export const selectedPaths = () => selected.map((n) => joinPath(path, n));
  export const selectedEntries = () => rows.filter((r) => selected.includes(r.name));
  export function selectNames(names: string[]) {
    selected = names;
    anchor = names[0] ?? null;
    if (names[0]) scrollTo(names[0]);
  }
  export const selectAll = () => (selected = rows.map((r) => r.name));

  function sortBy(k: typeof sortKey) {
    if (sortKey === k) desc = !desc;
    else {
      sortKey = k;
      desc = k === 'size' || k === 'mtime';
    }
  }

  async function scrollTo(name: string) {
    await tick();
    listEl?.querySelector(`[data-name="${CSS.escape(name)}"]`)?.scrollIntoView({ block: 'nearest' });
  }

  // ---------- selection ----------

  function click(e: MouseEvent, name: string) {
    onactivate();
    if (e.metaKey || e.ctrlKey) {
      selected = selected.includes(name) ? selected.filter((s) => s !== name) : [...selected, name];
      anchor = name;
    } else if (e.shiftKey && anchor) {
      const names = rows.map((r) => r.name);
      const [a, b] = [names.indexOf(anchor), names.indexOf(name)].sort((x, y) => x - y);
      selected = names.slice(a, b + 1);
    } else {
      selected = [name];
      anchor = name;
    }
  }

  /** Arrow keys: move the selection; with shift, extend it. */
  export function move(delta: number, extend: boolean) {
    if (!rows.length) return;
    const names = rows.map((r) => r.name);
    const cur = selected.length ? names.indexOf(delta > 0 ? selected.at(-1)! : selected[0]) : delta > 0 ? -1 : names.length;
    const next = names[Math.max(0, Math.min(names.length - 1, cur + delta))];
    if (extend && anchor) {
      const [a, b] = [names.indexOf(anchor), names.indexOf(next)].sort((x, y) => x - y);
      selected = names.slice(a, b + 1);
    } else {
      selected = [next];
      anchor = next;
    }
    scrollTo(next);
  }

  let typed = '';
  let typedAt = 0;
  /** Type the start of a name to jump to it. */
  export function typeSelect(ch: string) {
    typed = Date.now() - typedAt > 800 ? ch : typed + ch;
    typedAt = Date.now();
    const hit = rows.find((r) => r.name.toLowerCase().startsWith(typed.toLowerCase()));
    if (hit) selectNames([hit.name]);
  }

  export function openSelected() {
    const e = rows.find((r) => r.name === selected[0]);
    if (e) open(e);
  }
  function open(e: FsEntry) {
    const p = joinPath(path, e.name);
    if (isDir(e)) go(p);
    else onopen(p, e);
  }

  // ---------- rename ----------

  export async function startRename(name = selected[0]) {
    if (!name) return;
    renaming = name;
    renameValue = name;
    await tick();
    const input = listEl?.querySelector<HTMLInputElement>('input.rename');
    if (input) {
      input.focus();
      const e = rows.find((r) => r.name === name);
      const dot = e && !isDir(e) ? name.lastIndexOf('.') : -1;
      input.setSelectionRange(0, dot > 0 ? dot : name.length);
    }
  }
  async function commitRename() {
    const from = renaming;
    const to = renameValue.trim();
    renaming = null;
    if (!from || !to || to === from) return;
    try {
      await post('/files/rename', { path: joinPath(path, from), name: to });
      await load(path);
      selectNames([to]);
    } catch (e) {
      onerror(e instanceof ApiError ? e.message : String(e));
    }
  }

  // ---------- path bar ----------

  async function editPath() {
    pathText = path;
    editingPath = true;
    await tick();
    const i = document.querySelector<HTMLInputElement>(`.pathedit[data-side="${uid}"]`);
    i?.focus();
    i?.select();
  }
  const uid = Math.random().toString(36).slice(2);
  function submitPath() {
    editingPath = false;
    const p = pathText.trim();
    if (p && p !== path) go(p.startsWith('/') ? p : joinPath(path, p));
  }

  // ---------- drag and drop ----------

  const ours = (e: DragEvent) => e.dataTransfer?.types.includes('application/x-sm-files') ?? false;
  const files = (e: DragEvent) => e.dataTransfer?.types.includes('Files') ?? false;

  function dragStart(e: DragEvent, name: string) {
    if (!selected.includes(name)) {
      selected = [name];
      anchor = name;
    }
    drag.paths = selectedPaths();
    e.dataTransfer!.setData('application/x-sm-files', JSON.stringify(drag.paths));
    e.dataTransfer!.setData('text/plain', drag.paths.join('\n'));
    e.dataTransfer!.effectAllowed = 'copyMove';
  }

  /** Can the dragged items go into `dest`? */
  const fits = (dest: string) => !drag.paths.some((p) => dest === p || dest.startsWith(p + '/'));

  function over(e: DragEvent, dest: string, key: string) {
    if (ours(e)) {
      // Moving items into the folder they're already in does nothing: no highlight.
      if (!fits(dest) || (!e.altKey && drag.paths.every((p) => parentOf(p) === dest))) return;
      e.preventDefault();
      e.dataTransfer!.dropEffect = e.altKey ? 'copy' : 'move';
    } else if (files(e)) {
      e.preventDefault();
      e.dataTransfer!.dropEffect = 'copy';
    } else return;
    e.stopPropagation();
    dropOn = key;
  }

  /** Clear the highlight once the pointer leaves `el` (not just moves onto a child). */
  function leave(e: DragEvent, key: string) {
    const to = e.relatedTarget as Node | null;
    if (dropOn === key && !(to && (e.currentTarget as HTMLElement).contains(to))) dropOn = null;
  }

  function drop(e: DragEvent, dest: string) {
    e.preventDefault();
    e.stopPropagation();
    dropOn = null;
    onactivate();
    if (ours(e)) {
      const sources: string[] = JSON.parse(e.dataTransfer!.getData('application/x-sm-files') || '[]');
      if (sources.length && fits(dest)) ondropitems(sources, dest, e.altKey);
    } else if (files(e)) {
      ondropfiles(e.dataTransfer!, dest);
    }
  }
</script>

<!-- A drag that ends anywhere (another pane, outside the window, Esc) leaves no highlight behind. -->
<svelte:window ondragend={() => (dropOn = null)} ondrop={() => (dropOn = null)} />

<!-- svelte-ignore a11y_no_static_element_interactions -->
<section class="pane" class:active onmousedown={onactivate}>
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div class="grip" title={active ? 'Active pane' : 'Click to make this the active pane'} onclick={onactivate}>{path === '/' ? '/' : baseOf(path)}</div>
  <div class="nav">
    <button class="ib" title="Back (⌘[)" disabled={!back.length} onclick={goBack}><Icon name="back" size={16} /></button>
    <button class="ib" title="Forward (⌘])" disabled={!fwd.length} onclick={goForward}><Icon name="forward" size={16} /></button>
    <button class="ib" title="Enclosing folder (⌘↑)" disabled={path === '/'} onclick={up}><Icon name="up" size={15} /></button>
    <div class="placewrap">
      <button class="ib" title="Places" class:on={placesOpen} onclick={() => (placesOpen = !placesOpen)}><Icon name="storage" size={15} /></button>
      {#if placesOpen}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div class="shield" onclick={() => (placesOpen = false)}></div>
        <div class="places">
          {#if favorites.length}
            <h4>Favorites</h4>
            {#each favorites as f}
              <button class="place" onclick={() => { placesOpen = false; go(f); }}><Icon name="star" size={14} /><span class="pn">{baseOf(f)}</span><span class="pd mono">{f}</span></button>
            {/each}
          {/if}
          {#each [['home', 'Home'], ['mount', 'Drives'], ['share', 'Shares']] as [kind, title]}
            {@const list = places.filter((p) => p.type === kind)}
            {#if list.length}
              <h4>{title}</h4>
              {#each list as p}
                <button class="place" onclick={() => { placesOpen = false; go(p.path); }}>
                  <Icon name={kind === 'home' ? 'home' : kind === 'mount' ? 'disk' : 'shares'} size={14} />
                  <span class="pn">{p.name}</span>
                  <span class="pd">{#if p.total}{bytes(p.free)} free of {bytes(p.total)}{:else}<span class="mono">{p.path}</span>{/if}</span>
                </button>
              {/each}
            {/if}
          {/each}
        </div>
      {/if}
    </div>
    {#if editingPath}
      <input class="pathedit mono" data-side={uid} bind:value={pathText} spellcheck="false" onkeydown={(e) => { if (e.key === 'Enter') submitPath(); if (e.key === 'Escape') editingPath = false; e.stopPropagation(); }} onblur={() => (editingPath = false)} />
    {:else}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <div class="crumbs" onclick={(e) => e.target === e.currentTarget && editPath()} title="Click to type a path">
        <button class="crumb" class:drop={dropOn === 'crumb:/'} onclick={() => go('/')} ondragover={(e) => over(e, '/', 'crumb:/')} ondragleave={() => (dropOn = null)} ondrop={(e) => drop(e, '/')}>/</button>
        {#each crumbs as c, i}
          {@const to = '/' + crumbs.slice(0, i + 1).join('/')}
          {#if i}<span class="sep">›</span>{/if}
          <button class="crumb" class:last={i === crumbs.length - 1} class:drop={dropOn === 'crumb:' + to} onclick={() => go(to)} ondragover={(e) => over(e, to, 'crumb:' + to)} ondragleave={() => (dropOn = null)} ondrop={(e) => drop(e, to)}>{c}</button>
        {/each}
      </div>
    {/if}
    <button class="ib" class:fav title={fav ? 'Remove from favorites' : 'Add to favorites'} onclick={() => ontogglefav(path)}><Icon name="star" size={15} /></button>
  </div>

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="list"
    class:drop={dropOn === ''}
    style:--w-size="{colW.size}px"
    style:--w-mtime="{colW.mtime}px"
    style:--w-user="{colW.user}px"
    style:--w-mode="{colW.mode}px"
    bind:this={listEl}
    onmousedown={(e) => {
      if (e.target === e.currentTarget || (e.target as HTMLElement).classList.contains('filler')) {
        selected = [];
        anchor = null;
      }
    }}
    oncontextmenu={(e) => {
      e.preventDefault();
      onactivate();
      if (e.target === e.currentTarget || (e.target as HTMLElement).classList.contains('filler')) selected = [];
      onmenu(e, 'bg');
    }}
    ondragover={(e) => over(e, path, '')}
    ondragleave={(e) => leave(e, '')}
    ondrop={(e) => drop(e, path)}
  >
    <div class="sizer" aria-hidden="true" bind:this={sizer}>
      {#each COLS as [k, l] (k)}
        <div bind:offsetWidth={colW[k]}>
          <span class="h">{l}{#if sortKey === k}<span class="arrow">▲</span>{/if}</span>
          <span class={[k, k === 'mode' && 'mono']}>{widest[k]}</span>
        </div>
      {/each}
    </div>
    <div class="head">
      {#each [['name', 'Name'], ...COLS] as [k, l]}
        <button class="h {k}" class:sorted={sortKey === k} onclick={() => sortBy(k as typeof sortKey)}>{l}{#if sortKey === k}<span class="arrow">{desc ? '▼' : '▲'}</span>{/if}</button>
      {/each}
    </div>
    {#if err}
      <p class="msg bad">{err}</p>
    {:else if !listing}
      <p class="msg muted">Loading…</p>
    {:else}
      {#each ghosts as g (g.name)}
        <div class="row ghost">
          <span class="name"><Icon name="file" size={15} /><span class="nm">{g.name}</span></span>
          <span class="size">{bytes(g.done)}</span>
          <span class="prog"><i style:width="{g.total ? (g.done / g.total) * 100 : 0}%"></i></span>
        </div>
      {/each}
      {#each rows as e (e.name)}
        {@const p = joinPath(path, e.name)}
        {@const inc = progressOf(e.name)}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div
          class="row"
          data-name={e.name}
          class:sel={selected.includes(e.name)}
          class:cut={cut.includes(p)}
          class:hid={e.name.startsWith('.')}
          class:drop={dropOn === 'row:' + e.name}
          draggable={renaming !== e.name}
          onmousedown={(ev) => ev.button === 0 && !ev.shiftKey && !ev.metaKey && !ev.ctrlKey && !selected.includes(e.name) && click(ev, e.name)}
          onclick={(ev) => (ev.shiftKey || ev.metaKey || ev.ctrlKey || selected.includes(e.name)) && click(ev, e.name)}
          ondblclick={() => renaming !== e.name && open(e)}
          oncontextmenu={(ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            onactivate();
            if (!selected.includes(e.name)) {
              selected = [e.name];
              anchor = e.name;
            }
            onmenu(ev, 'items');
          }}
          ondragstart={(ev) => dragStart(ev, e.name)}
          ondragend={() => (drag.paths = [])}
          ondragover={(ev) => isDir(e) && !selected.includes(e.name) && over(ev, p, 'row:' + e.name)}
          ondragleave={() => dropOn === 'row:' + e.name && (dropOn = null)}
          ondrop={(ev) => isDir(e) && drop(ev, p)}
          role="row"
          tabindex="-1"
        >
          <span class="name">
            <span class="ic {iconOf(e)}"><Icon name={iconOf(e)} size={15} /></span>
            {#if renaming === e.name}
              <input
                class="rename"
                bind:value={renameValue}
                spellcheck="false"
                onkeydown={(ev) => {
                  ev.stopPropagation();
                  if (ev.key === 'Enter') commitRename();
                  if (ev.key === 'Escape') renaming = null;
                }}
                onblur={commitRename}
                onmousedown={(ev) => ev.stopPropagation()}
              />
            {:else}
              <span class="nm" title={e.type === 'link' ? `${e.name} → ${e.target}` : e.name}>{e.name}</span>
              {#if e.type === 'link'}<span class="lnk" title={`Link to ${e.target}`}>→</span>{/if}
            {/if}
            {#if inc}<span class="prog row-prog"><i style:width="{inc.total ? (inc.done / inc.total) * 100 : 0}%"></i></span>{/if}
          </span>
          <span class="size">{isDir(e) ? '—' : bytes(e.size)}</span>
          <span class="mtime">{times.get(e.name)}</span>
          <span class="user" title={`${e.user}:${e.group}`}>{e.user}</span>
          <span class="mode mono">{perms(e.mode, e.type)}</span>
        </div>
      {/each}
      {#if !rows.length && !ghosts.length}<p class="msg faint filler">This folder is empty.</p>{/if}
      {#if listing.truncated}<p class="msg warn">{listing.truncated.toLocaleString()} more items aren't shown (folder too large).</p>{/if}
      <div class="filler"></div>
    {/if}
  </div>
  {@render children?.()}
  <div class="status">
    <span>{rows.length.toLocaleString()} item{rows.length === 1 ? '' : 's'}{#if selected.length}{' · '}{selected.length} selected{#if selBytes}{' '}({bytes(selBytes)}){/if}{/if}</span>
    {#if mount}<span class="faint">{mount.name} · {bytes(mount.free)} free</span>{/if}
  </div>
</section>

<style>
  .pane { container-type: inline-size; display: flex; flex-direction: column; min-width: 0; min-height: 0; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; transition: border-color 0.15s, box-shadow 0.15s; }
  .pane.active { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .grip { flex: none; height: 18px; line-height: 18px; text-align: center; font-size: 11px; color: var(--faint); background: var(--bg-2); border-bottom: 1px solid var(--border); cursor: pointer; user-select: none; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; padding: 0 10px; transition: background 0.15s, color 0.15s; }
  .grip:hover { color: var(--muted); }
  .pane.active .grip { background: var(--accent-dim); color: var(--accent); }
  .nav { flex: none; display: flex; align-items: center; gap: 4px; padding: 6px 8px; border-bottom: 1px solid var(--border); background: var(--bg-2); }
  .ib { all: unset; cursor: pointer; display: grid; place-items: center; width: 26px; height: 26px; border-radius: 6px; color: var(--muted); flex: none; }
  .ib:hover:not(:disabled) { background: var(--surface-2); color: var(--text); }
  .ib:disabled { opacity: 0.35; cursor: default; }
  .ib.on { background: var(--surface-2); color: var(--accent); }
  .ib.fav { color: var(--accent); }
  .ib.fav :global(svg) { fill: currentColor; }
  .crumbs { flex: 1; min-width: 0; display: flex; align-items: center; gap: 2px; overflow: hidden; padding: 3px 6px; border-radius: 6px; background: var(--bg); border: 1px solid var(--border); cursor: text; height: 26px; box-sizing: border-box; }
  .crumb { all: unset; cursor: pointer; font-size: 12.5px; color: var(--muted); padding: 1px 4px; border-radius: 4px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 180px; flex-shrink: 1; }
  .crumb:hover { color: var(--text); background: var(--surface-2); }
  .crumb.last { color: var(--text); flex-shrink: 0; }
  .crumb.drop { background: var(--accent-dim); color: var(--accent); }
  .sep { color: var(--faint); font-size: 12px; flex: none; }
  .pathedit { flex: 1; min-width: 0; height: 26px; box-sizing: border-box; padding: 2px 8px; font-size: 12.5px; }
  .placewrap { position: relative; }
  .shield { position: fixed; inset: 0; z-index: 30; }
  .places { position: absolute; top: 30px; left: 0; z-index: 31; width: 340px; max-height: 60vh; overflow: auto; background: var(--surface-2); border: 1px solid var(--border-strong); border-radius: 10px; padding: 6px; box-shadow: 0 12px 40px rgba(0, 0, 0, 0.45); }
  .places h4 { margin: 6px 8px 4px; font-size: 10.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--faint); font-weight: 600; }
  .place { all: unset; cursor: pointer; display: grid; grid-template-columns: 18px auto 1fr; align-items: center; gap: 8px; width: 100%; box-sizing: border-box; padding: 6px 8px; border-radius: 6px; font-size: 13px; color: var(--muted); }
  .place:hover { background: var(--accent-dim); color: var(--text); }
  .pn { color: var(--text); white-space: nowrap; }
  .pd { color: var(--faint); font-size: 11.5px; text-align: right; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .list { flex: 1; overflow: auto; position: relative; display: flex; flex-direction: column; outline: none; }
  /* Scroll when it's full, rather than squeeze the rows. */
  .list > :global(*) { flex-shrink: 0; }
  .list.drop { background: color-mix(in srgb, var(--accent) 7%, transparent); box-shadow: inset 0 0 0 2px color-mix(in srgb, var(--accent) 60%, transparent); }
  /* Every column but the name is as wide as its widest entry (measured in .sizer); the name gets the rest. */
  .head, .row { display: grid; grid-template-columns: minmax(140px, 1fr) var(--w-size) var(--w-mtime) var(--w-user) var(--w-mode); align-items: center; column-gap: 14px; padding: 0 10px; }
  .sizer { position: absolute; top: 0; left: 0; height: 0; overflow: hidden; visibility: hidden; pointer-events: none; }
  .sizer > div { display: grid; width: max-content; padding-right: 1px; }
  .sizer .user { overflow: visible; }
  .head { position: sticky; top: 0; z-index: 2; background: var(--surface); border-bottom: 1px solid var(--border); height: 28px; }
  .h { all: unset; cursor: pointer; font-size: 11.5px; color: var(--muted); display: flex; gap: 4px; align-items: center; white-space: nowrap; }
  .h.size { justify-content: flex-end; }
  .h.sorted { color: var(--text); }
  .arrow { font-size: 8px; color: var(--accent); }
  .row { height: 26px; font-size: 13px; cursor: default; user-select: none; border-radius: 5px; margin: 0 4px; padding: 0 6px; }
  .row:nth-child(even of .row) { background: color-mix(in srgb, var(--surface-2) 35%, transparent); }
  .row.sel { background: color-mix(in srgb, var(--accent) 26%, transparent) !important; }
  .pane:not(.active) .row.sel { background: color-mix(in srgb, var(--accent) 12%, transparent) !important; }
  .row.cut, .row.hid { opacity: 0.5; }
  .row.drop { background: var(--accent-dim) !important; box-shadow: inset 0 0 0 1.5px var(--accent); }
  .row.ghost { opacity: 0.75; font-style: italic; }
  .name { display: flex; align-items: center; gap: 7px; min-width: 0; position: relative; }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .lnk { color: var(--faint); font-size: 11px; }
  .ic { display: grid; place-items: center; color: var(--muted); flex: none; }
  .ic.folder { color: var(--accent); }
  .ic.folder :global(svg) { fill: color-mix(in srgb, var(--accent) 25%, transparent); }
  .ic.image { color: #e7a5ff; }
  .ic.film { color: #ff9f7a; }
  .ic.music { color: #7ce0b8; }
  .ic.archive { color: var(--warn); }
  .size { text-align: right; color: var(--muted); font-variant-numeric: tabular-nums; font-size: 12px; white-space: nowrap; }
  .mtime, .user { color: var(--muted); font-size: 12px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .mode { color: var(--faint); font-size: 11.5px; }
  .rename { flex: 1; min-width: 0; height: 22px; padding: 0 6px; font-size: 13px; }
  .prog { display: block; height: 3px; background: var(--surface-2); border-radius: 2px; overflow: hidden; }
  .prog i { display: block; height: 100%; background: var(--accent); transition: width 0.4s ease; }
  .row-prog { position: absolute; left: 22px; right: 0; bottom: -2px; }
  .ghost .prog { grid-column: 3 / -1; }
  @container (max-width: 680px) {
    .head, .row { grid-template-columns: minmax(140px, 1fr) var(--w-size) var(--w-mtime) var(--w-user); }
    .row .mode, .h.mode { display: none; }
  }
  @container (max-width: 520px) {
    .head, .row { grid-template-columns: minmax(140px, 1fr) var(--w-size) var(--w-mtime); }
    .row .user, .h.user { display: none; }
  }
  .msg { margin: 14px; font-size: 13px; }
  .msg.bad { color: var(--bad); }
  .msg.warn { color: var(--warn); }
  .filler { flex: 1; min-height: 40px; }
  .status { flex: none; display: flex; justify-content: space-between; gap: 10px; padding: 5px 12px; font-size: 11.5px; color: var(--muted); border-top: 1px solid var(--border); background: var(--bg-2); }
</style>
