<script lang="ts">
  import { onMount } from 'svelte';
  import { api, onReauth, onUnauthenticated, post } from './lib/api';
  import { connectLive, disconnectLive, live, onLiveExpired } from './lib/live.svelte';
  import Icon from './lib/Icon.svelte';
  import ReauthDialog from './lib/ReauthDialog.svelte';
  import RestartDialog from './lib/RestartDialog.svelte';
  import type { Me, SystemInfo } from './lib/types';
  import Login from './pages/Login.svelte';
  import Dashboard from './pages/Dashboard.svelte';
  import Storage from './pages/Storage.svelte';
  import Shares from './pages/Shares.svelte';
  import Disks from './pages/Disks.svelte';
  import Services from './pages/Services.svelte';
  import Network from './pages/Network.svelte';
  import Containers from './pages/Containers.svelte';
  import Podman from './pages/Podman.svelte';
  import Software from './pages/Software.svelte';
  import Users from './pages/Users.svelte';
  import Security from './pages/Security.svelte';
  import WireGuard from './pages/WireGuard.svelte';
  import Vms from './pages/Vms.svelte';
  import Processes from './pages/Processes.svelte';
  import Files from './pages/Files.svelte';
  import Placeholder from './pages/Placeholder.svelte';

  let me = $state<Me | null>(null);
  let info = $state<SystemInfo | null>(null);
  let checking = $state(true);
  // #/route or #/route/param (e.g. #/disks/sda).
  let path = $state(location.hash.slice(2));
  let route = $derived(path.split('/')[0] || 'dashboard');
  let param = $derived(decodeURIComponent(path.split('/')[1] ?? ''));
  let reauth = $state<{ resolve: (ok: boolean) => void } | null>(null);
  let restarting = $state(false);
  // The Terminal page mounts on its first visit and then stays (hidden) until sign-out.
  let termOpened = $state(false);
  $effect(() => {
    if (route === 'terminal') termOpened = true;
  });

  const nav: { id: string; label: string; icon: string; soon?: string }[] = [
    { id: 'dashboard', label: 'Overview', icon: 'dashboard' },
    { id: 'storage', label: 'Storage', icon: 'storage' },
    { id: 'disks', label: 'Disks', icon: 'disk' },
    { id: 'shares', label: 'Shares', icon: 'shares' },
    { id: 'files', label: 'Files', icon: 'files' },
    { id: 'services', label: 'Services', icon: 'services' },
    { id: 'processes', label: 'Processes', icon: 'activity' },
    { id: 'terminal', label: 'Terminal', icon: 'terminal' },
    { id: 'containers', label: 'Docker', icon: 'containers' },
    { id: 'podman', label: 'Podman', icon: 'containers' },
    { id: 'updates', label: 'Software', icon: 'updates' },
    { id: 'users', label: 'Users', icon: 'users' },
    { id: 'security', label: 'Security', icon: 'shield' },
    { id: 'network', label: 'Network', icon: 'network' },
    { id: 'wireguard', label: 'WireGuard', icon: 'vpn' },
    { id: 'vms', label: 'VMs', icon: 'vm' },
    { id: 'iceroot', label: 'IceRoot', icon: 'snow' },
    { id: 'mainsail', label: 'Mainsail', icon: 'sail' },
    { id: 'ark', label: 'ARK', icon: 'ark' },
  ];
  /** Pages that start out of the menu until an admin shows them (Edit menu). */
  const DEFAULT_HIDDEN = ['iceroot', 'mainsail', 'ark'];
  let current = $derived(nav.find((n) => n.id === route) ?? nav[0]);

  // Sidebar layout, remembered in this browser.
  const DEFAULT_W = 232;
  const COMPACT_W = 64;
  const load = <T,>(k: string, fb: T): T => {
    try {
      return JSON.parse(localStorage.getItem(k) ?? 'null') ?? fb;
    } catch {
      return fb;
    }
  };
  let sideW = $state<number>(load('sm.sidebar.width', DEFAULT_W));
  // Which pages the sidebar shows, and in what order: chosen per server by an admin and
  // kept on the server. (An order saved in this browser by older versions is the fallback.)
  let order = $state<string[]>(load('sm.sidebar.order', []));
  let hidden = $state<string[]>([]);
  // Default-hidden pages that were shown.
  let shownIds = $state<string[]>([]);
  let off = $derived([...hidden, ...DEFAULT_HIDDEN.filter((id) => !shownIds.includes(id))]);
  let editing = $state(false);
  let admin = $derived(me?.role === 'admin');
  let compact = $derived(sideW <= COMPACT_W && !editing);
  let ordered = $derived([...nav].sort((a, b) => rank(a.id) - rank(b.id)));
  const rank = (id: string) => {
    const i = order.indexOf(id);
    return i < 0 ? 1000 + nav.findIndex((n) => n.id === id) : i;
  };
  /** Overview is where every sign-in lands, so it always stays. */
  const PINNED = 'dashboard';
  // While editing, everything shows (hidden ones dimmed); otherwise hidden pages drop out,
  // except the one open right now (reached by its address).
  let shown = $derived(editing ? ordered : ordered.filter((n) => !off.includes(n.id) || n.id === route));

  async function loadLayout() {
    const l = await api<{ order: string[]; hidden: string[]; shown?: string[] }>('/ui/layout').catch(() => null);
    if (!l) return;
    if (l.order.length) order = l.order;
    hidden = l.hidden;
    shownIds = l.shown ?? [];
  }

  let saveError = $state('');
  async function saveLayout() {
    try {
      await post('/ui/layout', { order, hidden, shown: shownIds });
      localStorage.removeItem('sm.sidebar.order');
      saveError = '';
    } catch (e) {
      saveError = e instanceof Error ? e.message : String(e);
    }
  }

  function toggleHidden(e: Event, id: string) {
    e.preventDefault();
    e.stopPropagation();
    if (DEFAULT_HIDDEN.includes(id)) shownIds = shownIds.includes(id) ? shownIds.filter((h) => h !== id) : [...shownIds, id];
    else hidden = hidden.includes(id) ? hidden.filter((h) => h !== id) : [...hidden, id];
    saveLayout();
  }

  function startResize(e: PointerEvent) {
    e.preventDefault();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      // Narrower than ~150px snaps to icons only.
      sideW = ev.clientX < 150 ? COMPACT_W : Math.min(380, Math.max(180, ev.clientX));
    };
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      localStorage.setItem('sm.sidebar.width', JSON.stringify(sideW));
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
  }

  function resetWidth() {
    sideW = DEFAULT_W;
    localStorage.removeItem('sm.sidebar.width');
  }

  let dragId = $state<string | null>(null);
  let dropAt = $state<{ id: string; after: boolean } | null>(null);

  function dragOver(e: DragEvent, id: string) {
    if (!dragId) return;
    e.preventDefault();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    dropAt = { id, after: e.clientY > r.top + r.height / 2 };
  }

  function drop(e: DragEvent) {
    e.preventDefault();
    if (dragId && dropAt && dragId !== dropAt.id) {
      const ids = ordered.map((n) => n.id).filter((i) => i !== dragId);
      ids.splice(ids.indexOf(dropAt.id) + (dropAt.after ? 1 : 0), 0, dragId);
      order = ids;
      saveLayout();
    }
    dragId = null;
    dropAt = null;
  }

  function resetLayout() {
    if (!confirm('Show every page again, in the default order?')) return;
    order = [];
    hidden = [];
    shownIds = [];
    saveLayout();
  }

  onMount(() => {
    const onHash = () => (path = location.hash.slice(2));
    window.addEventListener('hashchange', onHash);
    onReauth(() => new Promise((resolve) => (reauth = { resolve })));
    onUnauthenticated(() => loggedOut());
    onLiveExpired(() => loggedOut());
    api<Me>('/me')
      .then(loggedIn)
      .catch(() => {})
      .finally(() => (checking = false));
    return () => window.removeEventListener('hashchange', onHash);
  });

  async function loggedIn(m: Me) {
    me = m;
    loadLayout();
    info = await api<SystemInfo>('/system').catch(() => null);
    connectLive();
  }

  function loggedOut() {
    me = null;
    editing = false;
    termOpened = false;
    disconnectLive();
  }

  async function logout() {
    await post('/logout').catch(() => {});
    loggedOut();
  }

  function finishReauth(ok: boolean) {
    reauth?.resolve(ok);
    reauth = null;
  }
</script>

{#if checking}
  <div class="splash"></div>
{:else if !me}
  <Login onLogin={loggedIn} />
{:else}
  <div class="shell" class:compact style:--side-w="{editing ? Math.max(sideW, DEFAULT_W) : sideW}px">
    <aside>
      <div class="brand">
        <img src="/favicon.svg" alt="" width="28" height="28" />
        <div>
          <strong>{info?.hostname ?? 'Server'}</strong>
          <span>Server Manager</span>
        </div>
      </div>
      {#if editing}
        <div class="edit-head">
          <span>Drag to reorder; <Icon name="eye" size={12} /> hides a page. Saved for this server.</span>
        </div>
      {/if}
      <nav class:editing ondragover={(e) => dragId && e.preventDefault()} ondrop={drop}>
        {#each shown as item (item.id)}
          {@const isOff = off.includes(item.id)}
          <a
            href="#/{item.id}"
            class:active={route === item.id}
            class:off={isOff}
            class:dragging={dragId === item.id}
            class:drop-before={dropAt?.id === item.id && !dropAt.after && dragId !== item.id}
            class:drop-after={dropAt?.id === item.id && dropAt.after && dragId !== item.id}
            title={compact ? item.label : isOff && !editing ? 'Hidden from the menu: open now by its address' : admin ? 'Drag to reorder' : item.label}
            draggable={admin}
            ondragstart={(e) => {
              dragId = item.id;
              e.dataTransfer?.setData('text/plain', item.id);
              if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
            }}
            ondragover={(e) => dragOver(e, item.id)}
            ondragend={() => ((dragId = null), (dropAt = null))}
          >
            <Icon name={item.icon} size={17} />
            <span>{item.label}</span>
            {#if item.soon}<em>soon</em>{/if}
            {#if editing && item.id !== PINNED}
              <button class="eye" class:off={isOff} title={isOff ? `Show ${item.label} in the menu` : `Hide ${item.label} from the menu`} onclick={(e) => toggleHidden(e, item.id)}>
                <Icon name={isOff ? 'eyeoff' : 'eye'} size={15} />
              </button>
            {/if}
          </a>
        {/each}
      </nav>
      {#if editing}
        <div class="edit-bar">
          {#if saveError}<span class="save-err" title={saveError}>Not saved</span>{/if}
          {#if order.length || hidden.length || shownIds.length}<button class="ghost sm" onclick={resetLayout}>Reset</button>{/if}
          <button class="primary sm" onclick={() => (editing = false)}>Done</button>
        </div>
      {/if}
      <div class="foot">
        <div class="top">
          <div class="conn" class:on={live.connected}>
            <span></span>{live.connected ? 'Live' : 'Reconnecting…'}
          </div>
          <span class="acts">
            {#if me.role === 'admin'}
              <button class="ghost sm" class:on={editing} title={editing ? 'Done editing the menu' : 'Edit the menu: hide pages you don\'t use here, reorder'} onclick={() => (editing = !editing)}><Icon name="edit" size={15} /></button>
              <button class="ghost sm restart" title="Restart the server…" onclick={() => (restarting = true)}><Icon name="power" size={15} /></button>
            {/if}
            <button class="ghost sm" title="Sign out" onclick={logout}><Icon name="logout" size={15} /></button>
          </span>
        </div>
        <div class="user" title="{me.username} · {me.role === 'admin' ? 'Administrator' : 'Read-only'}">
          <div class="avatar">{me.username.slice(0, 1).toUpperCase()}</div>
          <div class="who">
            <strong>{me.username}</strong>
            <span>{me.role === 'admin' ? 'Administrator' : 'Read-only'}</span>
          </div>
        </div>
      </div>
      <div class="resizer" role="separator" aria-orientation="vertical" title="Drag to resize · double-click to reset" onpointerdown={startResize} ondblclick={resetWidth}></div>
    </aside>
    <main>
      {#if route === 'dashboard'}
        <Dashboard {info} admin={me.role === 'admin'} />
      {:else if route === 'storage'}
        <Storage {me} />
      {:else if route === 'disks'}
        <Disks {me} selected={param} />
      {:else if route === 'shares'}
        <Shares {me} />
      {:else if route === 'services'}
        <Services {me} />
      {:else if route === 'network'}
        <Network />
      {:else if route === 'containers'}
        <Containers {me} />
      {:else if route === 'podman'}
        <Podman {me} />
      {:else if route === 'updates'}
        <Software {me} />
      {:else if route === 'users'}
        <Users {me} />
      {:else if route === 'security'}
        <Security {me} />
      {:else if route === 'wireguard'}
        <WireGuard {me} />
      {:else if route === 'vms'}
        <Vms {me} />
      {:else if route === 'processes'}
        <Processes {me} />
      {:else if route === 'files'}
        <Files {me} />
      {:else if route === 'iceroot'}
        {#await import('./pages/IceRoot.svelte') then m}<m.default {me} />{/await}
      {:else if route === 'mainsail'}
        {#await import('./pages/Mainsail.svelte') then m}<m.default {me} />{/await}
      {:else if route === 'ark'}
        {#await import('./pages/Ark.svelte') then m}<m.default {me} />{/await}
      {:else if route === 'terminal'}
        <!-- kept mounted below, so shells survive switching pages -->
      {:else}
        <Placeholder title={current.label} icon={current.icon} what={current.soon ?? ''} />
      {/if}
      {#if termOpened}
        <!-- xterm.js is big: loaded on the first visit. -->
        <div class="keep" hidden={route !== 'terminal'}>
          {#await import('./pages/Terminal.svelte') then m}<m.default {me} visible={route === 'terminal'} />{/await}
        </div>
      {/if}
    </main>
  </div>
  {#if restarting}
    <RestartDialog username={me.username} hostname={info?.hostname ?? 'the server'} onclose={() => (restarting = false)} />
  {/if}
  {#if reauth}
    <ReauthDialog username={me.username} onDone={finishReauth} />
  {/if}
{/if}

<style>
  .splash { height: 100%; background: var(--bg); }
  .shell { display: grid; grid-template-columns: var(--side-w, 232px) 1fr; height: 100%; }
  aside {
    position: relative;
    background: var(--bg-2);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 18px 12px 14px;
    min-height: 0;
  }
  .brand { display: flex; align-items: center; gap: 11px; padding: 2px 8px 20px; }
  .brand div { display: flex; flex-direction: column; min-width: 0; }
  .brand strong { font-size: 14.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .brand span { font-size: 11.5px; color: var(--faint); }
  nav { display: flex; flex-direction: column; gap: 2px; flex: 1; overflow-y: auto; }
  nav a {
    display: flex; align-items: center; gap: 11px;
    padding: 8px 10px; border-radius: var(--radius-sm);
    color: var(--muted); font-weight: 500;
    transition: background 0.12s, color 0.12s;
  }
  nav a:hover { background: var(--surface); color: var(--text); }
  nav a.active { background: var(--accent-dim); color: var(--accent); }
  nav a span { flex: 1; }
  nav a.dragging { opacity: 0.4; }
  nav a.drop-before { box-shadow: inset 0 2px 0 var(--accent); }
  nav a.drop-after { box-shadow: inset 0 -2px 0 var(--accent); }
  nav a.off { opacity: 0.45; }
  nav a.off.active { opacity: 0.7; }
  nav.editing a { cursor: grab; }
  .eye { all: unset; flex: none; display: grid; place-items: center; width: 24px; height: 22px; margin: -4px -4px -4px 0; border-radius: 5px; color: var(--muted); cursor: pointer; }
  .eye:hover { background: var(--surface-2); color: var(--text); }
  .eye.off { color: var(--faint); }
  .edit-head { font-size: 11.5px; line-height: 1.45; color: var(--faint); padding: 0 10px 10px; }
  .edit-head :global(svg) { display: inline-block; vertical-align: -2px; }
  .edit-bar { display: flex; align-items: center; justify-content: flex-end; gap: 6px; padding: 8px 4px; }
  .save-err { margin-right: auto; font-size: 11.5px; color: var(--bad); }
  .acts button.on { color: var(--accent); background: var(--accent-dim); }
  .resizer { position: absolute; top: 0; right: -4px; width: 8px; height: 100%; cursor: col-resize; z-index: 5; touch-action: none; }
  .resizer:hover, .resizer:active { background: linear-gradient(to right, transparent 3px, var(--accent) 3px, var(--accent) 5px, transparent 5px); opacity: 0.6; }
  .brand, nav a span, .who strong, .who span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  nav em { font-style: normal; font-size: 10px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--faint); border: 1px solid var(--border); border-radius: 4px; padding: 0 5px; }
  .foot { border-top: 1px solid var(--border); padding-top: 8px; display: flex; flex-direction: column; gap: 6px; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 4px; min-width: 0; }
  .acts { display: inline-flex; flex: none; }
  .acts button { padding: 5px 6px; }
  .conn { display: flex; align-items: center; gap: 8px; font-size: 12px; color: var(--warn); padding: 0 10px; min-width: 0; white-space: nowrap; overflow: hidden; }
  .conn span { width: 7px; height: 7px; border-radius: 50%; background: currentColor; }
  .conn.on { color: var(--ok); }
  .conn.on span { box-shadow: 0 0 0 3px var(--ok-dim); animation: pulse 2.4s infinite; }
  @keyframes pulse { 50% { box-shadow: 0 0 0 5px transparent; } }
  .user { display: flex; align-items: center; gap: 10px; padding: 2px 4px 0 8px; min-width: 0; }
  .restart:hover { color: var(--bad); }
  .avatar { width: 30px; height: 30px; border-radius: 50%; background: var(--accent-dim); color: var(--accent); display: grid; place-items: center; font-weight: 600; }
  .who { flex: 1; display: flex; flex-direction: column; min-width: 0; }
  .who strong { font-size: 13px; }
  .who span { font-size: 11.5px; color: var(--faint); }
  main { overflow-y: auto; min-width: 0; }
  .shell.compact aside { padding-left: 8px; padding-right: 8px; }
  .shell.compact :is(.brand div, nav a span, nav em, .who, .conn) { display: none; }
  .shell.compact nav a { justify-content: center; }
  .shell.compact .top { justify-content: center; }
  .shell.compact .acts { flex-direction: column; align-items: center; }
  .shell.compact .user { justify-content: center; padding: 2px 0 0; }
  @media (max-width: 820px) {
    .shell { grid-template-columns: 64px 1fr; }
    .brand div, nav a span, nav em, .who, .conn, .eye, .edit-head { display: none; }
    nav a { justify-content: center; }
    .top, .user { justify-content: center; }
    .acts { flex-direction: column; align-items: center; }
    .user { padding: 2px 0 0; }
    .resizer { display: none; }
  }
</style>
