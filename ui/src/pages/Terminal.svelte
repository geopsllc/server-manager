<script lang="ts">
  /**
   * Shells on the server, logged in as you (like SSH). Tabs stay alive while you
   * use other pages; closing a tab, reloading or signing out ends its session.
   */
  import HostTerminal from '../lib/HostTerminal.svelte';
  import Icon from '../lib/Icon.svelte';
  import { termRequests } from '../lib/terminals.svelte';
  import type { Me } from '../lib/types';

  let { me, visible }: { me: Me; visible: boolean } = $props();

  /** `vm`: a root shell in that VM instead of a login on the host. */
  type Tab = { id: number; title: string; vm?: string };
  let next = 1;
  let tabs = $state<Tab[]>([]);
  let active = $state(0);

  function add(vm?: string) {
    const t: Tab = { id: next++, title: '', vm };
    tabs.push(t);
    active = t.id;
  }

  function close(id: number) {
    const i = tabs.findIndex((t) => t.id === id);
    if (i < 0) return;
    tabs.splice(i, 1);
    if (active === id) active = tabs[Math.min(i, tabs.length - 1)]?.id ?? 0;
  }

  // Tabs asked for elsewhere (a VM's Shell button); otherwise the first visit
  // opens a shell on the host.
  $effect(() => {
    if (!visible || me.role !== 'admin') return;
    if (termRequests.length) {
      for (const r of termRequests.splice(0)) add(r.vm);
    } else if (!tabs.length && next === 1) add();
  });

  const label = (t: Tab, i: number) => t.title || (t.vm ? `root@${t.vm}` : `${me.username} ${i + 1}`);
  let activeTab = $derived(tabs.find((t) => t.id === active));
  const vmPath = (vm: string) => `/api/vms/${encodeURIComponent(vm)}/terminal?kind=shell`;
</script>

<div class="page term-page">
  <div class="page-head">
    <h1>Terminal</h1>
    {#if me.role === 'admin'}
      <div class="tabs" role="tablist">
        {#each tabs as t, i (t.id)}
          <div class="tab" class:on={t.id === active} role="tab" tabindex="0" aria-selected={t.id === active} title={label(t, i)}
            onclick={() => (active = t.id)}
            onkeydown={(e) => e.key === 'Enter' && (active = t.id)}
            onauxclick={(e) => e.button === 1 && close(t.id)}>
            {#if t.vm}<span class="vm" title="Virtual machine">VM</span>{/if}<span class="name">{label(t, i)}</span>
            <button class="x" title="Close (ends the session)" onclick={(e) => { e.stopPropagation(); close(t.id); }}><Icon name="x" size={12} /></button>
          </div>
        {/each}
        <button class="add" title="New tab" onclick={() => add()}><Icon name="plus" size={14} /></button>
      </div>
    {/if}
  </div>
  {#if me.role !== 'admin'}
    <p class="muted">The terminal is for administrators.</p>
  {:else}
    <div class="body">
      {#each tabs as t (t.id)}
        <HostTerminal active={visible && t.id === active} path={t.vm ? vmPath(t.vm) : undefined} ontitle={(s) => (t.title = s)} onclose={() => close(t.id)} />
      {/each}
      {#if !tabs.length}
        <div class="empty">
          <p>No open sessions.</p>
          <button onclick={() => add()}><Icon name="plus" size={14} /> New session</button>
        </div>
      {/if}
    </div>
    <p class="hint">{#if activeTab?.vm}Root shell in the VM <b>{activeTab.vm}</b>, through its guest agent{:else}Logged in as <b>{me.username}</b>, as over SSH{/if} · {navigator.platform.includes('Mac') ? '⌘C / ⌘V' : 'Ctrl+Shift+C / Ctrl+Shift+V'} to copy and paste · sessions end when you close the tab or reload the page</p>
  {/if}
</div>

<style>
  .term-page { display: flex; flex-direction: column; height: 100vh; box-sizing: border-box; padding-bottom: 16px; max-width: none; min-height: 360px; }
  .page-head { flex: none; display: flex; align-items: center; gap: 18px; margin-bottom: 12px; min-width: 0; }
  h1 { margin: 0; flex: none; }
  .tabs { display: flex; align-items: center; gap: 4px; min-width: 0; overflow-x: auto; scrollbar-width: none; }
  .tab { display: flex; align-items: center; gap: 4px; height: 30px; padding: 0 4px 0 12px; border-radius: 8px; border: 1px solid var(--border); background: var(--surface); color: var(--muted); cursor: pointer; font-size: 12.5px; max-width: 240px; flex: none; }
  .tab:hover { color: var(--text); }
  .tab.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 55%, transparent); background: var(--accent-dim); }
  .vm { flex: none; font-size: 9.5px; font-weight: 600; letter-spacing: 0.04em; padding: 0 4px; border-radius: 4px; color: var(--ok); background: color-mix(in srgb, var(--ok) 15%, transparent); margin-right: 2px; }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--mono); }
  .x { all: unset; cursor: pointer; width: 20px; height: 20px; display: grid; place-items: center; border-radius: 5px; color: var(--faint); }
  .x:hover { background: var(--bg); color: var(--text); }
  .add { all: unset; cursor: pointer; width: 30px; height: 30px; display: grid; place-items: center; border-radius: 8px; color: var(--muted); flex: none; }
  .add:hover { background: var(--surface); color: var(--accent); }
  .body { position: relative; flex: 1; min-height: 0; border: 1px solid var(--border); border-radius: 12px; overflow: hidden; background: var(--bg); }
  .empty { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: 10px; color: var(--muted); }
  .empty button { display: inline-flex; align-items: center; gap: 6px; }
  .hint { flex: none; margin: 8px 2px 0; font-size: 11.5px; color: var(--faint); }
  .hint b { color: var(--muted); font-weight: 500; }
</style>
