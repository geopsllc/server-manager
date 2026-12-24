<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import ContainerDrawer from '../lib/ContainerDrawer.svelte';
  import WatchtowerPanel from '../lib/WatchtowerPanel.svelte';
  import DockerImages from '../lib/DockerImages.svelte';
  import DockerVolumes from '../lib/DockerVolumes.svelte';
  import NewContainer from '../lib/NewContainer.svelte';
  import { bytes } from '../lib/format';
  import type { Container, DockerOverview, Me } from '../lib/types';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { JobView } from '../lib/jobview.svelte';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<DockerOverview | null>(null);
  let tab = $state<'containers' | 'images' | 'volumes'>('containers');
  let busy = $state<string | null>(null);
  let open = $state<string | null>(null);
  let filter = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let creating = $state(false);

  const load = () =>
    api<DockerOverview>('/docker')
      .then((o) => (ov = o))
      .catch((e) => (ov = { engine: null, error: e.message, installed: true, install: null, containers: [], watchtower: null }));

  /** Poll again now, at the rate that fits (after starting a job, so its output follows at once). */
  let kick = () => {};
  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    let alive = true;
    const tick = () => {
      clearTimeout(t);
      // Faster while an install or a Watchtower run is in progress.
      t = setTimeout(() => load().finally(() => alive && tick()), ov?.install?.running || ov?.watchtower?.run_now_active ? 1500 : 5000);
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
    setTimeout(() => (toast = null), cls === 'bad' ? 7000 : 4000);
  }

  async function run(key: string, path: string, body?: unknown, sure?: string) {
    if (sure && !confirm(sure)) return;
    busy = key;
    try {
      const r = await post<{ message: string }>(path, body);
      flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  /** Installing or starting Docker: its output is in the pop-up. */
  const jv = new JobView();
  async function setup(sure?: string) {
    if (sure && !confirm(sure)) return;
    // Only an install has output to show; starting it is over at once.
    const install = !ov?.installed;
    if (install) jv.starting();
    busy = 'setup';
    try {
      const r = await post<{ message: string }>('/docker/setup');
      if (!install) flash('ok', r.message);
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

  const act = (c: Container, op: string) => {
    const sure: Record<string, string> = {
      stop: `Stop ${c.name}?`,
      remove: `Remove the container ${c.name}?\n\nIts volumes and bind-mounted folders are kept, but its settings are gone: copy its docker run command from Details first if you may want it back.`,
      update: `Update ${c.name}?\n\nPulls ${c.image} and recreates the container with exactly the same settings (a few seconds of downtime). If the new one fails to start, the old one is put back.`,
    };
    run(`${c.id}:${op}`, `/docker/containers/${c.name}/${op}`, undefined, sure[op]);
  };

  const autoUpdate = (c: Container) => {
    const on = !c.auto_update;
    run(
      `${c.id}:auto`,
      `/docker/containers/${c.name}/auto-update`,
      { on },
      `${on ? 'Let Watchtower update' : 'Stop Watchtower from updating'} ${c.name}?\n\nWatchtower reads this from a container label, which can only be changed by recreating the container with the same settings (a few seconds of downtime).` +
        (c.update_ready ? `\n\nA newer ${c.image} is already downloaded, so ${c.name} also moves to it.` : '') +
        (c.compose_project
          ? `\n\n${c.name} comes from the Compose project "${c.compose_project}" and stays part of it. If you ever recreate it from its compose file (docker compose up after changing it), this setting goes back to what the file says; to make it stick, add the label com.centurylinklabs.watchtower.enable: "${on}" there too.`
          : ''),
    );
  };

  let shown = $derived((ov?.containers ?? []).filter((c) => !filter || (c.name + ' ' + c.image).toLowerCase().includes(filter.toLowerCase())));
  let running = $derived((ov?.containers ?? []).filter((c) => c.state === 'running').length);
  let ready = $derived((ov?.containers ?? []).filter((c) => c.update_ready).length);
  let openC = $derived(ov?.containers.find((c) => c.name === open) ?? null);

  const stateCls = (c: Container) => (c.state === 'running' ? (c.health === 'unhealthy' ? 'warn' : c.health === 'starting' ? '' : 'ok') : c.state === 'restarting' || c.state === 'dead' ? 'bad' : '');
  // "running" for every running container; a health check only shows when it's not fine.
  const stateText = (c: Container) => (c.state === 'running' && (c.health === 'unhealthy' || c.health === 'starting') ? c.health : c.state);
  const stateTitle = (c: Container) => c.status + (c.health === 'healthy' ? ' · its health check passes' : c.health ? ` · health check: ${c.health}` : '');
  const shortImage = (i: string) => i.replace(/^(lscr\.io|ghcr\.io|docker\.io|registry\.hub\.docker\.com)\//, '').replace(/@sha256:.*/, '@…');
  const portText = (c: Container) => c.ports.map((p) => (p.host === p.container ? `${p.host}` : `${p.host}→${p.container}`) + (p.proto === 'udp' ? '/udp' : '')).join(', ');
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Docker</h1>
      <p>
        {#if ov?.engine}
          Docker {ov.engine.version} · {running} of {ov.containers.length} running · {ov.engine.storage_driver} in {ov.engine.root_dir}
        {:else}
          Docker containers, images and volumes.
        {/if}
      </p>
    </div>
    <div class="head-right">
    {#if ov?.install && jv.chip(ov.install)}<JobChip job={ov.install} title="Docker install" onclick={() => jv.show()} />{/if}
    {#if ov?.engine}
      <div class="seg">
        <button class:on={tab === 'containers'} onclick={() => (tab = 'containers')}>Containers</button>
        <button class:on={tab === 'images'} onclick={() => (tab = 'images')}>Images</button>
        <button class:on={tab === 'volumes'} onclick={() => (tab = 'volumes')}>Volumes</button>
      </div>
    {/if}
    </div>
  </div>

  {#if ov === null}
    <p class="muted">Loading…</p>
  {:else if !ov.engine}
    <div class="setup">
      <Card title={ov.installed && !ov.install?.running ? 'Docker is not running' : 'Docker is not installed'} icon="containers" span={12}>
        {#if ov.install?.running}
          <p class="muted">Installing… this usually takes a minute or two.</p>
          <button onclick={() => jv.show()}>Show progress</button>
        {/if}
        {#if !ov.install?.running}
          {#if ov.installed}
            <p class="muted">{ov.error}</p>
            {#if admin}<button class="primary" disabled={!!busy} onclick={() => setup()}>Start Docker</button>{/if}
          {:else}
            <p>
              Installs Docker from Ubuntu's own packages (<span class="mono">docker.io</span> and the <span class="mono">docker compose</span> plugin), then enables and
              starts it. Updates arrive with your normal system updates.
            </p>
            {#if admin}<button class="primary" disabled={!!busy} onclick={() => setup('Install Docker on this server?')}>Install Docker</button>{/if}
          {/if}
        {/if}
      </Card>
    </div>
  {:else if tab === 'containers'}
    <WatchtowerPanel wt={ov.watchtower} {admin} {flash} reload={load} containers={ov.containers} />

    <div class="toolbar">
      <div class="search"><Icon name="search" size={15} /><input bind:value={filter} placeholder="Filter containers" spellcheck="false" /></div>
      {#if ready}<span class="accent-text">{ready} update{ready === 1 ? '' : 's'} ready</span>{/if}
      {#if admin}
        <button class="sm primary" disabled={!!busy} onclick={() => (creating = true)}>New container…</button>
        <button class="sm" disabled={!!busy} onclick={() => run('check', '/docker/check-updates')} title="Pull the image of every container to see whether a newer one exists">
          {busy === 'check' ? 'Checking…' : 'Check for updates'}
        </button>
      {/if}
    </div>

    <div class="panel">
      <table>
        <thead>
          <tr><th>Container</th><th>State</th><th>Ports</th><th class="num">CPU</th><th class="num">Memory</th><th>Auto-update</th>{#if admin}<th></th>{/if}</tr>
        </thead>
        <tbody>
          {#each shown as c (c.id)}
            {@const on = c.state === 'running'}
            <tr class:sel={open === c.name}>
              <td>
                <button class="name" onclick={() => (open = c.name)}>
                  <strong>{c.name}</strong><span class="faint mono img" title={c.image}>{shortImage(c.image)}</span>
                </button>
              </td>
              <td class="nowrap">
                <span class="pill {stateCls(c)}" title={stateTitle(c)}>{stateText(c)}</span>
                {#if c.update_ready}<span class="pill accent" title="A newer image for {c.image} is already pulled">update ready</span>{/if}
              </td>
              <td class="mono small nowrap">{c.networks.includes('host') ? 'host network' : portText(c) || '—'}</td>
              <td class="num">{c.cpu_pct != null ? `${c.cpu_pct.toFixed(1)}%` : ''}</td>
              <td class="num">{c.mem_bytes != null ? bytes(c.mem_bytes) : ''}</td>
              <td>
                {#if c.auto_update === null}
                  <span class="faint small">—</span>
                {:else if c.pinned}
                  <span class="faint small" title="The image is pinned by digest, so Watchtower can't update it">pinned</span>
                {:else if c.compose_project}
                  <button class="chip" class:on={c.auto_update} disabled={!admin || !!busy} onclick={() => autoUpdate(c)} title="Part of Compose project {c.compose_project}. {c.auto_update ? 'Watchtower updates it. Click to exclude it.' : 'Watchtower skips it. Click to include it.'}">
                    {busy === `${c.id}:auto` ? '…' : c.auto_update ? 'Watchtower' : 'off'}<span class="tag">compose</span>
                  </button>
                {:else}
                  <button class="chip" class:on={c.auto_update} disabled={!admin || !!busy} onclick={() => autoUpdate(c)} title={c.auto_update ? 'Watchtower updates this container. Click to exclude it.' : 'Watchtower skips this container. Click to include it.'}>
                    {busy === `${c.id}:auto` ? '…' : c.auto_update ? 'Watchtower' : 'off'}
                  </button>
                {/if}
              </td>
              {#if admin}
                <td class="r">
                  <span class="btns">
                    {#if c.update_ready && !c.compose_project}
                      <button class="sm primary" disabled={!!busy} onclick={() => act(c, 'update')}>{busy === `${c.id}:update` ? 'Updating…' : 'Update'}</button>
                    {/if}
                    {#if on}
                      <button class="sm" disabled={!!busy} onclick={() => act(c, 'restart')}>{busy === `${c.id}:restart` ? '…' : 'Restart'}</button>
                      <button class="sm danger" disabled={!!busy} onclick={() => act(c, 'stop')}>{busy === `${c.id}:stop` ? '…' : 'Stop'}</button>
                    {:else}
                      <button class="sm" disabled={!!busy} onclick={() => act(c, 'start')}>{busy === `${c.id}:start` ? '…' : 'Start'}</button>
                      <button class="sm danger" disabled={!!busy} onclick={() => act(c, 'remove')}>Remove…</button>
                    {/if}
                  </span>
                </td>
              {/if}
            </tr>
          {:else}
            <tr><td colspan="7" class="muted">{ov.containers.length ? 'No matching containers.' : 'No containers yet.'}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else if tab === 'images'}
    <DockerImages {admin} {flash} />
  {:else}
    <DockerVolumes {admin} {flash} />
  {/if}
</div>

{#if openC}
  <ContainerDrawer c={openC} {admin} {busy} onclose={() => (open = null)} onact={(op) => act(openC!, op)} />
{/if}

{#if creating}
  <NewContainer
    watchtower={!!ov?.watchtower}
    onclose={() => (creating = false)}
    ondone={(m) => {
      creating = false;
      flash('ok', m);
      load();
    }}
  />
{/if}

{#if jv.open}
  <JobPopup job={jv.shown(ov?.install)} title="Docker install" onclose={() => jv.close(ov?.install)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; }
  .head-right { display: flex; align-items: center; gap: 10px; }
  .seg { display: flex; background: var(--bg-2); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 5px 12px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .setup { display: grid; grid-template-columns: repeat(12, 1fr); }
  .setup p { margin: 0 0 12px; max-width: 720px; font-size: 13.5px; }
  .toolbar { display: flex; align-items: center; gap: 12px; margin: 16px 0 12px; }
  .search { display: flex; align-items: center; gap: 8px; background: var(--bg-2); border: 1px solid var(--border-strong); border-radius: var(--radius-sm); padding: 0 10px; color: var(--faint); flex: 1; max-width: 340px; }
  .search input { border: none; background: transparent; padding: 7px 0; flex: 1; box-shadow: none; }
  .toolbar .primary { margin-left: auto; }
  .accent-text { color: var(--accent); font-size: 13px; margin-left: auto; }
  .toolbar .accent-text + button { margin-left: 0; }
  .chip .tag { margin-left: 6px; padding-left: 6px; border-left: 1px solid currentColor; opacity: 0.7; }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .panel td { padding: 7px 10px; }
  .panel th { padding-left: 10px; padding-right: 10px; }
  .name { all: unset; cursor: pointer; display: flex; align-items: baseline; gap: 10px; }
  .name:hover strong { color: var(--accent); }
  .img { font-size: 12px; max-width: 230px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .panel th { white-space: nowrap; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .r { text-align: right; white-space: nowrap; width: 1%; }
  .btns { display: inline-flex; gap: 5px; }
  .pill.accent { color: var(--accent); background: var(--accent-dim); margin-left: 4px; }
  .chip { font-size: 12px; padding: 2px 9px; border-radius: 99px; background: transparent; border: 1px solid var(--border-strong); color: var(--faint); }
  .chip.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, transparent); background: var(--accent-dim); }
  .chip:disabled { opacity: 1; cursor: default; }
  tr.sel td { background: var(--accent-dim) !important; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
