<script lang="ts">
  import { openVmShell } from '../lib/terminals.svelte';
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import FolderPicker from '../lib/FolderPicker.svelte';
  import NewVm from '../lib/NewVm.svelte';
  import VmDrawer from '../lib/VmDrawer.svelte';
  import { bytes } from '../lib/format';
  import type { Me, Vm, VmOverview } from '../lib/types';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { JobView } from '../lib/jobview.svelte';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<VmOverview | null>(null);
  let busy = $state<string | null>(null);
  let open = $state<string | null>(null);
  let creating = $state(false);
  let toast = $state<{ cls: string; text: string } | null>(null);
  let storage = $state('');

  const load = () =>
    api<VmOverview>('/vms')
      .then((o) => (ov = o))
      .catch((e) => {
        if (!ov) flash('bad', e.message);
      });

  /** Poll again now, at the rate that fits (after starting a job, so its output follows at once). */
  let kick = () => {};
  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    let alive = true;
    const tick = () => {
      clearTimeout(t);
      const fast = ov?.job?.running || (ov?.creating ?? []).some((c) => !c.error);
      t = setTimeout(() => load().finally(() => alive && tick()), fast ? 1500 : 5000);
    };
    kick = tick;
    tick();
    return () => {
      alive = false;
      clearTimeout(t);
    };
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 8000 : 4000);
  }

  async function run(key: string, path: string, body?: unknown, sure?: string) {
    if (sure && !confirm(sure)) return;
    busy = key;
    try {
      const r = await post<{ message?: string }>(path, body);
      if (r?.message) flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  const act = (v: Vm, action: string) => {
    const sure: Record<string, string> = {
      stop: `Shut down ${v.name}?\n\nAsks the guest to shut down cleanly (up to a minute).`,
      restart: `Restart ${v.name}?`,
      force_stop: `Force stop ${v.name}?\n\nLike pulling the power cord: unsaved data in the VM is lost.`,
    };
    run(`${v.name}:${action}`, `/vms/${v.name}/action`, { action }, sure[action]);
  };

  let pool = $derived(ov?.pools[0]);
  let running = $derived((ov?.instances ?? []).filter((v) => v.status === 'Running').length);
  let openVm = $derived(ov?.instances.find((v) => v.name === open) ?? null);


  const jv = new JobView();
  /** Install or set up Incus: a job, shown in the pop-up. */
  async function setup() {
    const what = ov?.installed ? 'Set up Incus' : 'Install Incus from Zabbly’s repository';
    if (!confirm(`${what} on this server?`)) return;
    jv.starting();
    busy = 'setup';
    try {
      await post('/vms/setup', { storage: storage.trim() || null });
    } catch (e) {
      jv.refused();
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
    await load();
    jv.started();
    kick();
  }

  const memText = (v: Vm) => (v.memory_used ? `${bytes(v.memory_used)} / ${v.memory.replace('GiB', ' GiB')}` : v.memory.replace('GiB', ' GiB'));
  const stateCls = (s: string) => (s === 'Running' ? 'ok' : s === 'Error' ? 'bad' : s === 'Frozen' ? 'warn' : '');

  /** The IPv4 address and the public IPv6 one (not a private fc00::/7 address). */
  function mainAddrs(all: string[]) {
    const v4 = all.find((a) => !a.includes(':'));
    const v6 = all.find((a) => a.includes(':') && /^[23]/i.test(a)) ?? all.find((a) => a.includes(':') && !/^f[c-f]/i.test(a));
    return [v4, v6].filter((a): a is string => !!a);
  }

  let copied = $state('');
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // No clipboard API (not a secure page): the old way.
      const t = document.createElement('textarea');
      t.value = text;
      t.style.position = 'fixed';
      t.style.opacity = '0';
      document.body.appendChild(t);
      t.select();
      document.execCommand('copy');
      t.remove();
    }
    copied = text;
    clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => (copied = ''), 1500);
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Virtual machines</h1>
      <p>
        {#if ov?.initialized}
          Incus {ov.version} · {running} of {ov.instances.length} running{#if pool}{' · '}{pool.name} pool ({pool.driver}) in <span class="mono">{pool.source}</span>{#if pool.total}{' · '}{bytes(pool.total - pool.used)} free{/if}{/if}
        {:else}
          KVM virtual machines with Incus, from ready-made cloud images.
        {/if}
      </p>
    </div>
    <div class="head-right">
      {#if ov?.job && jv.chip(ov.job)}<JobChip job={ov.job} onclick={() => jv.show()} />{/if}
      {#if ov?.initialized && admin}
        <button class="primary" disabled={!!busy} onclick={() => (creating = true)}>New VM…</button>
      {/if}
    </div>
  </div>

  {#if ov === null}
    <p class="muted">Loading…</p>
  {:else}
    {#if !ov.kvm}
      <div class="banner bad"><Icon name="alert" size={16} /><span>/dev/kvm is missing: turn on virtualization (Intel VT-x / AMD-V) in the BIOS, or VMs won't start.</span></div>
    {/if}


    {#if !ov.initialized && ov.job?.running}
      <div class="setup">
        <Card title={ov.job.title} icon="vm" span={12}>
          <p class="muted">Working… installing takes a minute or two.</p>
          <button onclick={() => jv.show()}>Show progress</button>
        </Card>
      </div>
    {:else if !ov.initialized}
      <div class="setup">
        <Card title={ov.installed ? 'Incus is installed but not set up' : 'Incus is not installed'} icon="vm" span={12}>
          {#if ov.installed && ov.error}<p class="muted">{ov.error}</p>{/if}
          <p>
            {#if !ov.installed}
              Installs <strong>Incus</strong> from Zabbly's repository (the Incus maintainers' own packages, the current release, with QEMU included) and sets it up:
            {:else}
              Sets Incus up:
            {/if}
            a storage pool for VM disks and a default profile. No NAT network or bridge is created and this server's network setup isn't touched: VMs join your LAN through macvlan on {ov.networks[0]?.id.split(':')[1] ?? 'the main adapter'}, each with its own MAC address and an address from your DHCP server. This server itself can't reach them over the network; everything else on the LAN can.
          </p>
          <label class="field">
            <span>VM storage folder <em class="faint">(optional, must be empty; default /var/lib/incus)</em></span>
            <FolderPicker bind:value={storage} placeholder="/var/lib/incus (default)" />
          </label>
          {#if admin}<button class="primary" disabled={!!busy || !ov.kvm} onclick={setup}>{ov.installed ? 'Set up Incus' : 'Install Incus'}</button>{/if}
        </Card>
      </div>
    {:else if ov.initialized}
      {#if ov.error}<div class="banner bad"><Icon name="alert" size={16} /><span>{ov.error}</span></div>{/if}

      <div class="panel">
        <table>
          <thead>
            <tr><th>VM</th><th>State</th><th>Addresses</th><th class="num">CPUs</th><th class="num">Memory</th><th class="num">Disk</th><th>Network</th>{#if admin}<th></th>{/if}</tr>
          </thead>
          <tbody>
            {#each ov.creating as c (c.name)}
              <tr class="creating">
                <td><strong>{c.name}</strong><span class="faint mono img">{c.image}</span></td>
                <td colspan={admin ? 7 : 6}>
                  {#if c.error}
                    <span class="bad-text">Failed: {c.error}</span>
                    {#if admin}<button class="sm" onclick={() => run(`${c.name}:dismiss`, `/vms/${c.name}/dismiss`)}>Dismiss</button>{/if}
                  {:else}
                    <span class="pill accent">creating</span> <span class="muted small">{c.progress}</span>
                  {/if}
                </td>
              </tr>
            {/each}
            {#each ov.instances as v (v.name)}
              {@const on = v.status === 'Running'}
              <tr class:sel={open === v.name}>
                <td>
                  <button class="name" onclick={() => (open = v.name)}>
                    <strong>{v.name}</strong><span class="faint img">{v.image}</span>
                  </button>
                </td>
                <td class="nowrap">
                  <span class="pill {stateCls(v.status)}">{v.status.toLowerCase()}</span>
                  {#if on && !v.agent}<span class="faint small" title="The guest agent isn't answering yet (still booting?)">booting</span>{/if}
                </td>
                <td class="mono small addrs">
                  {#each mainAddrs(v.addresses) as a (a)}
                    <button class="addr" class:copied={copied === a} title="Click to copy{v.addresses.length > 2 ? `\n\nAll addresses:\n${v.addresses.join('\n')}` : ''}" onclick={() => copy(a)}>
                      <span class="fam">{a.includes(':') ? 'v6' : 'v4'}</span><span class="ip">{a}</span><span class="ok">{copied === a ? 'Copied' : ''}</span>
                    </button>
                  {:else}
                    <span class="faint">{on ? '…' : '—'}</span>
                  {/each}
                </td>
                <td class="num">{v.cpus || '—'}</td>
                <td class="num">{memText(v)}</td>
                <td class="num">{v.disk.replace('GiB', ' GiB') || '—'}</td>
                <td class="small muted nowrap">{v.network || '—'}</td>
                {#if admin}
                  <td class="r">
                    <span class="btns">
                      {#if on}
                        <button class="sm" disabled={!v.agent} title={v.agent ? 'Open a root shell in this VM as a new Terminal tab' : "The guest agent isn't answering yet"} onclick={() => openVmShell(v.name)}>Shell</button>
                        <button class="sm" disabled={!!busy} onclick={() => act(v, 'restart')}>{busy === `${v.name}:restart` ? '…' : 'Restart'}</button>
                        <button class="sm danger" disabled={!!busy} onclick={() => act(v, 'stop')}>{busy === `${v.name}:stop` ? '…' : 'Stop'}</button>
                      {:else}
                        <button class="sm" disabled={!!busy} onclick={() => act(v, 'start')}>{busy === `${v.name}:start` ? '…' : 'Start'}</button>
                      {/if}
                    </span>
                  </td>
                {/if}
              </tr>
            {:else}
              {#if !ov.creating.length}
                <tr><td colspan="8" class="muted">No VMs yet. {#if admin}<button class="link" onclick={() => (creating = true)}>Create one</button> from a cloud image (Ubuntu, Debian, Fedora, Alma, Rocky, Arch…).{/if}</td></tr>
              {/if}
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</div>

{#if openVm && ov}
  <VmDrawer v={openVm} {admin} {busy} hostCpus={ov.host_cpus} hostMemory={ov.host_memory} onclose={() => (open = null)} {run} onact={(a) => act(openVm!, a)} />
{/if}

{#if creating && ov}
  <NewVm
    {ov}
    user={me.username}
    onclose={() => (creating = false)}
    ondone={(m) => {
      creating = false;
      flash('ok', m);
      load();
    }}
  />
{/if}

{#if jv.open}
  <JobPopup job={jv.shown(ov?.job)} title="Incus" onclose={() => jv.close(ov?.job)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .addrs { line-height: 1.2; }
  .addr { all: unset; cursor: copy; display: flex; align-items: baseline; gap: 6px; padding: 1px 4px; margin: 0 -4px; border-radius: 5px; white-space: nowrap; }
  .addr:hover { background: var(--surface-2); }
  .addr:hover .ip { color: var(--accent); }
  .fam { font-family: var(--sans, inherit); font-size: 10px; color: var(--faint); width: 14px; flex: none; }
  .ok { font-family: var(--sans, inherit); font-size: 11px; color: var(--ok); }
  .addr.copied .ip { color: var(--ok); }
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; }
  .head-right { display: flex; align-items: center; gap: 10px; }
  .setup { display: grid; grid-template-columns: repeat(12, 1fr); }
  .setup p { margin: 0 0 12px; max-width: 760px; font-size: 13.5px; }
  .field { display: flex; flex-direction: column; gap: 6px; font-size: 13px; color: var(--muted); max-width: 520px; margin-bottom: 12px; }
  .ok-text { color: var(--ok); margin: 0; }
  .bad-text { color: var(--bad); margin: 0 8px 0 0; }
  .banner { display: flex; align-items: center; gap: 10px; padding: 10px 14px; margin: 12px 0; border-radius: var(--radius-sm); background: var(--accent-dim); color: var(--text); font-size: 13px; border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .banner :global(svg) { color: var(--accent); flex: none; }
  .banner span { flex: 1; }
  .banner.bad { background: var(--bad-dim); border-color: color-mix(in srgb, var(--bad) 35%, transparent); }
  .banner.bad :global(svg) { color: var(--bad); }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; margin-top: 16px; }
  .panel td { padding: 7px 10px; }
  .panel th { padding-left: 10px; padding-right: 10px; white-space: nowrap; }
  .name { all: unset; cursor: pointer; display: flex; align-items: baseline; gap: 10px; }
  .name:hover strong { color: var(--accent); }
  .img { font-size: 12px; margin-left: 10px; }
  .name .img { margin-left: 0; }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .r { text-align: right; white-space: nowrap; width: 1%; }
  .btns { display: inline-flex; gap: 5px; }
  .pill.accent { color: var(--accent); background: var(--accent-dim); }
  .link { all: unset; cursor: pointer; color: var(--accent); }
  tr.sel td { background: var(--accent-dim) !important; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
