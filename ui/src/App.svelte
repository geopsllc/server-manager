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
    { id: 'vms', label: 'VMs', icon: 'vm' },
  ];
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
  let order = $state<string[]>(load('sm.sidebar.order', []));
  let compact = $derived(sideW <= COMPACT_W);
  let ordered = $derived([...nav].sort((a, b) => rank(a.id) - rank(b.id)));
  const rank = (id: string) => {
    const i = order.indexOf(id);
    return i < 0 ? 1000 + nav.findIndex((n) => n.id === id) : i;
  };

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
      localStorage.setItem('sm.sidebar.order', JSON.stringify(ids));
    }
    dragId = null;
    dropAt = null;
  }

  function resetOrder() {
    order = [];
    localStorage.removeItem('sm.sidebar.order');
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
    info = await api<SystemInfo>('/system').catch(() => null);
    connectLive();
  }

  function loggedOut() {
    me = null;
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
  <div class="shell" class:compact style:--side-w="{sideW}px">
    <aside>
      <div class="brand">
        <img src="/favicon.svg" alt="" width="28" height="28" />
        <div>
          <strong>{info?.hostname ?? 'Server'}</strong>
          <span>Server Manager</span>
        </div>
      </div>
      <nav ondragover={(e) => dragId && e.preventDefault()} ondrop={drop}>
        {#each ordered as item (item.id)}
          <a
            href="#/{item.id}"
            class:active={route === item.id}
            class:dragging={dragId === item.id}
            class:drop-before={dropAt?.id === item.id && !dropAt.after && dragId !== item.id}
            class:drop-after={dropAt?.id === item.id && dropAt.after && dragId !== item.id}
            title={compact ? item.label : 'Drag to reorder'}
            draggable="true"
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
          </a>
        {/each}
      </nav>
      {#if order.length && !compact}<button class="reset-order" onclick={resetOrder}>Reset menu order</button>{/if}
      <div class="foot">
        <div class="top">
          <div class="conn" class:on={live.connected}>
            <span></span>{live.connected ? 'Live' : 'Reconnecting…'}
          </div>
          <span class="acts">
            {#if me.role === 'admin'}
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
        <Dashboard {info} />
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
      {:else if route === 'vms'}
        <Vms {me} />
      {:else if route === 'processes'}
        <Processes {me} />
      {:else if route === 'files'}
        <Files {me} />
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
  .reset-order { all: unset; cursor: pointer; font-size: 11.5px; color: var(--faint); padding: 6px 10px; }
  .reset-order:hover { color: var(--accent); }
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
    .brand div, nav a span, nav em, .who, .conn, .reset-order { display: none; }
    nav a { justify-content: center; }
    .top, .user { justify-content: center; }
    .acts { flex-direction: column; align-items: center; }
    .user { padding: 2px 0 0; }
    .resizer { display: none; }
  }
</style>
