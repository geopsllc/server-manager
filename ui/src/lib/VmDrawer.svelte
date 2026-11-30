<script lang="ts">
  /** Side drawer for one VM: details, settings, snapshots, shell and serial console. */
  import { untrack } from 'svelte';
  import { bytes } from './format';
  import type { Vm } from './types';

  let {
    v,
    admin,
    busy,
    hostCpus,
    hostMemory,
    onclose,
    run,
    onact,
  }: {
    v: Vm;
    admin: boolean;
    busy: string | null;
    hostCpus: number;
    hostMemory: number;
    onclose: () => void;
    run: (key: string, path: string, body?: unknown, sure?: string) => Promise<void>;
    onact: (action: string) => void;
  } = $props();

  let tab = $state<'overview' | 'shell' | 'console'>('overview');
  let on = $derived(v.status === 'Running');
  $effect(() => {
    if (tab !== 'overview' && !on) tab = 'overview';
  });

  const gib = (s: string) => parseInt(s) || 0;
  let cpus = $state(0);
  let memory = $state(0);
  let disk = $state(0);
  let autostart = $state(false);
  let snap = $state('');

  // Reset the form only for a different VM (the page polls and passes a fresh object).
  let name = $derived(v.name);
  $effect(() => {
    name;
    untrack(() => {
      cpus = parseInt(v.cpus) || 1;
      memory = gib(v.memory) || 1;
      disk = gib(v.disk);
      autostart = v.autostart;
      tab = 'overview';
    });
  });
  const stamp = () => {
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, '0');
    return `snap-${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
  };

  let changed = $derived(cpus !== (parseInt(v.cpus) || 1) || memory !== (gib(v.memory) || 1) || disk !== gib(v.disk) || autostart !== v.autostart);
  let needsStop = $derived(on && (cpus !== (parseInt(v.cpus) || 1) || memory !== (gib(v.memory) || 1)));
  const save = () => run(`${v.name}:limits`, `/vms/${v.name}/limits`, { cpus, memory_gib: memory, disk_gib: disk, autostart });
  const when = (t: string) => (t ? new Date(t).toLocaleString() : '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && tab === 'overview' && onclose()} />

<div class="drawer">
  <header>
    <div class="title">
      <h2>{v.name}</h2>
      <p class="muted">{v.image}{#if v.created}{' · '}created {when(v.created)}{/if}</p>
    </div>
    <button class="ghost sm" onclick={onclose} title="Close">✕</button>
  </header>
  <div class="toprow">
    <div class="seg">
      <button class:on={tab === 'overview'} onclick={() => (tab = 'overview')}>Overview</button>
      {#if admin}
        <button class:on={tab === 'shell'} disabled={!on} onclick={() => (tab = 'shell')} title={on ? (v.agent ? 'A root shell through the Incus guest agent' : "The guest agent isn't answering yet") : 'Start the VM first'}>Shell</button>
        <button class:on={tab === 'console'} disabled={!on} onclick={() => (tab = 'console')} title="The VM's serial console: boot messages and a login prompt, no guest agent needed">Console</button>
      {/if}
    </div>
    {#if admin}
      <span class="acts">
        {#if on}
          <button class="sm" disabled={!!busy} onclick={() => onact('restart')}>Restart</button>
          <button class="sm" disabled={!!busy} onclick={() => onact('stop')}>Stop</button>
          <button class="sm danger" disabled={!!busy} onclick={() => onact('force_stop')}>Force stop</button>
        {:else}
          <button class="sm primary" disabled={!!busy} onclick={() => onact('start')}>Start</button>
        {/if}
      </span>
    {/if}
  </div>

  {#if tab === 'overview'}
    <div class="details">
      <section>
        <h3>Status</h3>
        <dl>
          <dt>State</dt><dd>{v.status}{#if on && !v.agent}{' · '}guest agent not answering yet{/if}</dd>
          <dt>Addresses</dt><dd class="mono">{v.addresses.join('\n') || (on ? 'waiting for DHCP…' : '—')}</dd>
          <dt>Network</dt><dd>{v.network || '—'}</dd>
          {#if on && v.memory_used}<dt>Memory in use</dt><dd>{bytes(v.memory_used)} of {v.memory.replace('GiB', ' GiB')}</dd>{/if}
          {#if v.disk_used}<dt>Disk in use</dt><dd>{bytes(v.disk_used)}{#if v.disk}{' of '}{v.disk.replace('GiB', ' GiB')}{/if}</dd>{/if}
          <dt>Storage pool</dt><dd>{v.pool || '—'}</dd>
        </dl>
      </section>

      {#if admin}
        <section>
          <h3>Resources</h3>
          <div class="form">
            <label>CPUs <input type="number" min="1" max={hostCpus} bind:value={cpus} /></label>
            <label>Memory (GiB) <input type="number" min="1" max={Math.floor(hostMemory / 2 ** 30)} bind:value={memory} /></label>
            <label>Disk (GiB) <input type="number" min={gib(v.disk) || 4} bind:value={disk} /></label>
          </div>
          <label class="check"><input type="checkbox" bind:checked={autostart} /> Start with the server</label>
          {#if needsStop}<p class="note warn">Stop {v.name} first to change its CPUs or memory.</p>{/if}
          <p class="note faint">Disks can only grow; the guest's filesystem usually grows to fit on the next boot (cloud-init).</p>
          <button class="sm primary" disabled={!changed || needsStop || !!busy} onclick={save}>{busy === `${v.name}:limits` ? 'Saving…' : 'Save'}</button>
        </section>

        <section>
          <h3>Snapshots</h3>
          {#if v.snapshots.length}
            <ul class="snaps">
              {#each v.snapshots as s (s.name)}
                <li>
                  <span class="mono">{s.name}</span><span class="faint small">{when(s.created)}</span>
                  <span class="grow"></span>
                  <button class="sm" disabled={!!busy} onclick={() => run(`${v.name}:restore`, `/vms/${v.name}/snapshot`, { op: 'restore', snapshot: s.name }, `Restore ${v.name} to ${s.name}?\n\nEverything changed in the VM since then is lost.${on ? ' The VM restarts.' : ''}`)}>Restore</button>
                  <button class="sm danger" disabled={!!busy} onclick={() => run(`${v.name}:snapdel`, `/vms/${v.name}/snapshot`, { op: 'delete', snapshot: s.name }, `Delete the snapshot ${s.name}?`)}>Delete</button>
                </li>
              {/each}
            </ul>
          {:else}
            <p class="note faint">No snapshots yet.</p>
          {/if}
          <div class="snaprow">
            <input bind:value={snap} placeholder={stamp()} spellcheck="false" maxlength="63" />
            <button class="sm" disabled={!!busy} onclick={() => run(`${v.name}:snap`, `/vms/${v.name}/snapshot`, { op: 'create', snapshot: snap.trim() || stamp() }).then(() => (snap = ''))}>{busy === `${v.name}:snap` ? 'Taking…' : 'Take snapshot'}</button>
          </div>
        </section>

        <section>
          <h3>Delete</h3>
          <p class="note faint">Removes the VM, its disk and its snapshots.</p>
          <button
            class="sm danger"
            disabled={!!busy}
            onclick={() => {
              const typed = prompt(`Delete ${v.name}, its disk and all ${v.snapshots.length} snapshot(s)? This can't be undone.\n\nType the VM's name to confirm:`);
              if (typed === v.name) run(`${v.name}:delete`, `/vms/${v.name}/delete`).then(onclose);
            }}>Delete VM…</button
          >
        </section>
      {/if}
    </div>
  {:else}
    {#key tab}
      {#await import('./ContainerTerminal.svelte') then T}
        {#if tab === 'console'}<p class="hint">Serial console: press Enter for a login prompt. Boot messages show here too.</p>{/if}
        <T.default name={v.name} what={tab} path={`/api/vms/${encodeURIComponent(v.name)}/terminal?kind=${tab}`} />
      {/await}
    {/key}
  {/if}
</div>

<style>
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(760px, 94vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.4); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  header { flex: none; display: flex; justify-content: space-between; gap: 12px; padding: 16px 20px 12px; }
  h2 { margin: 0; font-size: 17px; }
  .title p { margin: 2px 0 0; font-size: 12.5px; }
  .toprow { flex: none; display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 0 20px 12px; border-bottom: 1px solid var(--border); }
  .acts { display: inline-flex; gap: 6px; }
  .seg { display: flex; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 4px 12px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .seg button:disabled { opacity: 0.45; }
  .details { flex: 1; overflow: auto; padding: 6px 20px 20px; display: flex; flex-direction: column; }
  section { padding: 12px 0; border-bottom: 1px solid var(--border); }
  section:last-child { border-bottom: none; }
  h3 { margin: 0 0 10px; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
  dl { display: grid; grid-template-columns: minmax(120px, max-content) 1fr; gap: 4px 16px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; word-break: break-all; white-space: pre-line; }
  .form { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin-bottom: 10px; }
  .form label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  .check { display: flex; align-items: center; gap: 8px; font-size: 13px; margin-bottom: 8px; }
  .check input { accent-color: var(--accent); }
  .note { margin: 0 0 10px; font-size: 12.5px; }
  .note.warn { color: var(--warn); }
  .snaps { list-style: none; margin: 0 0 10px; padding: 0; display: flex; flex-direction: column; gap: 6px; font-size: 12.5px; }
  .snaps li { display: flex; align-items: center; gap: 10px; }
  .grow { flex: 1; }
  .small { font-size: 12px; }
  .snaprow { display: flex; gap: 8px; }
  .snaprow input { flex: 1; max-width: 280px; padding: 5px 9px; font-size: 13px; }
  .hint { flex: none; margin: 0; padding: 8px 20px; font-size: 12.5px; color: var(--muted); border-bottom: 1px solid var(--border); }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
