<script lang="ts">
  /**
   * Podman: the system one (root) and every user's rootless one, each in its
   * own section. Same list, details, logs, shell and images as the Docker page,
   * through Podman's Docker-compatible API.
   */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import ContainerDrawer from '../lib/ContainerDrawer.svelte';
  import DockerImages from '../lib/DockerImages.svelte';
  import NewContainer from '../lib/NewContainer.svelte';
  import { bytes } from '../lib/format';
  import type { Container, Me, PodmanEngine, PodmanOverview } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<PodmanOverview | null>(null);
  let loadErr = $state('');
  let tab = $state<'containers' | 'images'>('containers');
  let busy = $state<string | null>(null);
  /** Open container: engine id + name. */
  let open = $state<{ engine: string; name: string } | null>(null);
  let filter = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  /** The Podman a new container is being made for. */
  let creating = $state<PodmanEngine | null>(null);

  const load = () =>
    api<PodmanOverview>('/podman')
      .then((o) => {
        ov = o;
        loadErr = '';
      })
      .catch((e) => (loadErr = e.message));

  onMount(() => {
    load();
    const t = setInterval(() => !document.hidden && load(), 5000);
    return () => clearInterval(t);
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 7000 : 4000);
  }

  async function act(e: PodmanEngine, c: Container, op: string) {
    const sure: Record<string, string> = {
      stop: `Stop ${c.name}?`,
      remove: `Remove the container ${c.name}?\n\nIts volumes and bind-mounted folders are kept, but its settings are gone.`,
      update: c.unit
        ? `Update ${c.name}?\n\nPulls ${c.image} and restarts its service ${c.unit}, which recreates the container on the newest image (a few seconds of downtime).`
        : `Update ${c.name}?\n\nPulls ${c.image} and recreates the container with the same settings (a few seconds of downtime). If the new one fails to start, the old one is put back.` +
          (e.user ? `\n\nIt isn't one of ${e.user}'s Quadlet services: if an app manages this container itself (UniFi OS does), let it do its own updates instead.` : ''),
    };
    if (e.user && (op === 'stop' || op === 'remove')) sure[op] += `\n\nIt belongs to ${e.user}; whatever started it (often a systemd service) may start it again.`;
    if (sure[op] && !confirm(sure[op])) return;
    busy = `${e.id}:${c.id}:${op}`;
    try {
      const r = await post<{ message: string }>(`/docker/containers/${c.name}/${op}?engine=${encodeURIComponent(e.id)}`);
      flash('ok', r.message);
    } catch (err) {
      flash('bad', err instanceof ApiError ? err.message : String(err));
    } finally {
      busy = null;
      load();
    }
  }

  /** Run something that answers with a message, then reload. */
  async function run(key: string, path: string, body?: unknown, sure?: string) {
    if (sure && !confirm(sure)) return;
    busy = key;
    try {
      flash('ok', (await post<{ message: string }>(path, body)).message);
    } catch (err) {
      flash('bad', err instanceof ApiError ? err.message : String(err));
    } finally {
      busy = null;
      load();
    }
  }

  const autoUpdate = (e: PodmanEngine, c: Container) => {
    const on = !c.auto_update;
    run(
      `${e.id}:${c.id}:auto`,
      `/docker/containers/${c.name}/auto-update?engine=${encodeURIComponent(e.id)}`,
      { on },
      `${on ? 'Let Podman auto-update' : 'Stop Podman auto-updating'} ${c.name}?\n\nChanges AutoUpdate= in its Quadlet file and restarts ${c.unit} (a few seconds of downtime).` +
        (on && !e.auto_update_timer ? `\n\nDaily auto-update is off for this Podman; turn it on too, or nothing checks for new images.` : ''),
    );
  };

  const timer = (e: PodmanEngine, action: 'on' | 'off' | 'run') =>
    run(
      `${e.id}:timer:${action}`,
      '/podman/auto-update',
      { engine: e.id, action },
      action === 'on'
        ? `Turn on daily auto-update for ${label(e)}?\n\nOnce a day, Podman pulls newer images for containers marked for auto-update and restarts their services on them; one that fails to start goes back to the old image.`
        : action === 'off'
          ? `Turn off daily auto-update for ${label(e)}?`
          : undefined,
    );

  const label = (e: PodmanEngine) => (e.user ? `${e.user}` : 'System');
  const sub = (e: PodmanEngine) => (e.user ? `rootless, runs as ${e.user}` : 'rootful, runs as root');
  let all = $derived((ov?.engines ?? []).flatMap((e) => e.overview.containers));
  let running = $derived(all.filter((c) => c.state === 'running').length);
  let version = $derived(ov?.engines.find((e) => e.overview.engine)?.overview.engine?.version);
  const shown = (e: PodmanEngine) => e.overview.containers.filter((c) => !filter || (c.name + ' ' + c.image).toLowerCase().includes(filter.toLowerCase()));
  let openEngine = $derived(ov?.engines.find((e) => e.id === open?.engine) ?? null);
  let openC = $derived(openEngine?.overview.containers.find((c) => c.name === open?.name) ?? null);

  const stateCls = (c: Container) => (c.state === 'running' ? (c.health === 'unhealthy' ? 'warn' : 'ok') : c.state === 'restarting' || c.state === 'dead' ? 'bad' : '');
  const stateText = (c: Container) => (c.state === 'running' && (c.health === 'unhealthy' || c.health === 'starting') ? c.health : c.state);
  const shortImage = (i: string) => i.replace(/^(docker\.io|ghcr\.io|lscr\.io|quay\.io|localhost)\//, '').replace(/@sha256:.*/, '@…');
  const portText = (c: Container) => c.ports.map((p) => (p.host === p.container ? `${p.host}` : `${p.host}→${p.container}`) + (p.proto === 'udp' ? '/udp' : '')).join(', ');
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Podman</h1>
      <p>
        {#if ov?.engines.length}
          Podman {version ?? ''} · {running} of {all.length} running · {ov.engines.length === 1 ? 'system only' : `system and ${ov.engines.length - 1} user${ov.engines.length === 2 ? '' : 's'}`}
        {:else}
          Podman containers: the system's and each user's rootless ones.
        {/if}
      </p>
    </div>
    {#if ov?.engines.length}
      <div class="seg">
        <button class:on={tab === 'containers'} onclick={() => (tab = 'containers')}>Containers</button>
        <button class:on={tab === 'images'} onclick={() => (tab = 'images')}>Images</button>
      </div>
    {/if}
  </div>

  {#if ov === null}
    <p class={loadErr ? 'bad-text' : 'muted'}>{loadErr || 'Loading…'}</p>
  {:else if !ov.installed}
    <div class="setup">
      <Card title="Podman is not installed" icon="containers" span={12}>
        <p>Podman runs the same container images as Docker, without a background service, and can run them under a normal user account ("rootless"). Install it with <span class="mono">apt install podman</span> and its containers show up here.</p>
      </Card>
    </div>
  {:else if tab === 'containers'}
    <div class="toolbar">
      <div class="search"><Icon name="search" size={15} /><input bind:value={filter} placeholder="Filter containers" spellcheck="false" /></div>
    </div>
    {#each ov.engines as e (e.id)}
      <section>
        <h3>
          <span class="who" class:user={!!e.user}><Icon name={e.user ? 'users' : 'server'} size={13} /> {label(e)}</span><span class="faint">{sub(e)}</span>
          {#if !e.overview.error}
            <span class="grow"></span>
            {#if e.auto_update_timer !== null}
              <button class="chip" class:on={e.auto_update_timer} disabled={!admin || !!busy} onclick={() => timer(e, e.auto_update_timer ? 'off' : 'on')}
                title={e.auto_update_timer ? 'podman-auto-update.timer runs daily. Click to turn it off.' : 'podman-auto-update.timer is off: nothing checks for new images. Click to turn it on.'}>
                {busy === `${e.id}:timer:on` || busy === `${e.id}:timer:off` ? '…' : `Daily auto-update ${e.auto_update_timer ? 'on' : 'off'}`}
              </button>
            {/if}
            {#if admin}
              <button class="sm" disabled={!!busy} onclick={() => timer(e, 'run')} title="Run podman auto-update now for the containers marked for it">{busy === `${e.id}:timer:run` ? '…' : 'Check now'}</button>
              <button class="sm primary" disabled={!!busy} onclick={() => (creating = e)}>New container…</button>
            {/if}
          {/if}
        </h3>
        {#if e.user && !e.linger}
          <p class="note">{e.user}'s services only run while {e.user} is logged in, so its containers don't start at boot. <span class="mono">loginctl enable-linger {e.user}</span> changes that.</p>
        {/if}
        {#if e.overview.error}
          <p class="bad-text small">{e.overview.error}</p>
        {:else}
          <div class="panel">
            <table>
              <colgroup><col /><col style="width: 120px" /><col style="width: 170px" /><col style="width: 72px" /><col style="width: 92px" /><col style="width: 120px" />{#if admin}<col style="width: 230px" />{/if}</colgroup>
              <thead><tr><th>Container</th><th>State</th><th>Ports</th><th class="num">CPU</th><th class="num">Memory</th><th>Auto-update</th>{#if admin}<th></th>{/if}</tr></thead>
              <tbody>
                {#each shown(e) as c (c.id)}
                  {@const on = c.state === 'running'}
                  {@const k = `${e.id}:${c.id}`}
                  <tr class:sel={open?.engine === e.id && open?.name === c.name}>
                    <td>
                      <button class="name" onclick={() => (open = { engine: e.id, name: c.name })}>
                        <strong>{c.name}</strong><span class="faint mono img" title={c.image}>{shortImage(c.image)}</span>
                      </button>
                    </td>
                    <td class="nowrap">
                      <span class="pill {stateCls(c)}" title={c.status}>{stateText(c)}</span>
                      {#if c.update_ready}<span class="pill accent" title="A newer image for {c.image} is already pulled">update</span>{/if}
                    </td>
                    <td class="mono small nowrap">{c.networks.includes('host') ? 'host network' : portText(c) || '—'}</td>
                    <td class="num">{c.cpu_pct != null ? `${c.cpu_pct.toFixed(1)}%` : ''}</td>
                    <td class="num">{c.mem_bytes != null ? bytes(c.mem_bytes) : ''}</td>
                    <td>
                      {#if c.auto_update == null}
                        <span class="faint small" title="Not run by a systemd service (Quadlet), so Podman's auto-update doesn't cover it">—</span>
                      {:else}
                        <button class="chip" class:on={c.auto_update} disabled={!admin || !!busy} onclick={() => autoUpdate(e, c)}
                          title={`Service ${c.unit}. ${c.auto_update ? 'Podman updates it when daily auto-update runs. Click to exclude it.' : 'Podman skips it. Click to include it.'}`}>
                          {busy === `${k}:auto` ? '…' : c.auto_update ? 'Podman' : 'off'}
                        </button>
                      {/if}
                    </td>
                    {#if admin}
                      <td class="r">
                        <span class="btns">
                          {#if c.update_ready}
                            <button class="sm primary" disabled={!!busy} onclick={() => act(e, c, 'update')}>{busy === `${k}:update` ? 'Updating…' : 'Update'}</button>
                          {/if}
                          {#if on}
                            <button class="sm" disabled={!!busy} onclick={() => act(e, c, 'restart')}>{busy === `${k}:restart` ? '…' : 'Restart'}</button>
                            <button class="sm danger" disabled={!!busy} onclick={() => act(e, c, 'stop')}>{busy === `${k}:stop` ? '…' : 'Stop'}</button>
                          {:else}
                            <button class="sm" disabled={!!busy} onclick={() => act(e, c, 'start')}>{busy === `${k}:start` ? '…' : 'Start'}</button>
                            <button class="sm danger" disabled={!!busy} onclick={() => act(e, c, 'remove')}>Remove…</button>
                          {/if}
                        </span>
                      </td>
                    {/if}
                  </tr>
                {:else}
                  <tr><td colspan="7" class="muted">{e.overview.containers.length ? 'No matching containers.' : 'No containers.'}</td></tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
      </section>
    {/each}
    <p class="foot faint">Each user's rootless Podman is listed when that user has containers. Containers made with New container run as systemd services (Quadlet files in /etc/containers/systemd, or ~/.config/containers/systemd for a user), so they start at boot and can use Podman's own auto-update. Update pulls the image: a Quadlet service is restarted on it, any other container is recreated with the same settings.</p>
  {:else}
    {#each ov.engines as e (e.id)}
      <section>
        <h3><span class="who" class:user={!!e.user}><Icon name={e.user ? 'users' : 'server'} size={13} /> {label(e)}</span><span class="faint">{sub(e)}</span></h3>
        <DockerImages {admin} {flash} engine={e.id} />
      </section>
    {/each}
  {/if}
</div>

{#if openC && openEngine}
  <ContainerDrawer c={openC} {admin} {busy} engine={openEngine.id} onclose={() => (open = null)} onact={(op) => act(openEngine!, openC!, op)} />
{/if}

{#if creating}
  <NewContainer
    watchtower={false}
    engine={creating.id}
    where={creating.user ? `rootless, as ${creating.user}` : 'system, as root'}
    lowPort={creating.low_port}
    onclose={() => (creating = null)}
    ondone={(m) => {
      creating = null;
      flash('ok', m);
      load();
    }}
  />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; }
  .seg { display: flex; background: var(--bg-2); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 5px 12px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .setup { display: grid; grid-template-columns: repeat(12, 1fr); }
  .setup p { margin: 0; max-width: 720px; font-size: 13.5px; }
  .toolbar { display: flex; align-items: center; gap: 12px; margin: 16px 0 4px; }
  .search { display: flex; align-items: center; gap: 8px; background: var(--bg-2); border: 1px solid var(--border-strong); border-radius: var(--radius-sm); padding: 0 10px; color: var(--faint); flex: 1; max-width: 340px; }
  .search input { border: none; background: transparent; padding: 7px 0; flex: 1; box-shadow: none; }
  section { margin-top: 16px; }
  h3 { display: flex; align-items: center; gap: 10px; margin: 0 0 8px; font-size: 13px; font-weight: 500; text-transform: none; letter-spacing: 0; }
  .grow { flex: 1; }
  h3 .sm { font-weight: 500; }
  .chip { font-size: 12px; padding: 2px 9px; border-radius: 99px; background: transparent; border: 1px solid var(--border-strong); color: var(--faint); font-weight: 500; }
  .chip.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, transparent); background: var(--accent-dim); }
  .chip:disabled { opacity: 1; cursor: default; }
  .pill.accent { color: var(--accent); background: var(--accent-dim); margin-left: 4px; }
  .note { margin: 0 0 8px; font-size: 12.5px; color: var(--warn); }
  .who { display: inline-flex; align-items: center; gap: 6px; padding: 2px 9px; border-radius: 99px; color: var(--accent); background: var(--accent-dim); font-weight: 600; }
  .who.user { color: var(--orange); background: color-mix(in srgb, var(--orange) 13%, transparent); }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow-x: auto; }
  table { table-layout: fixed; min-width: 1000px; }
  .panel td { padding: 7px 10px; }
  .panel th { padding-left: 10px; padding-right: 10px; white-space: nowrap; }
  .name { all: unset; cursor: pointer; display: flex; align-items: baseline; gap: 10px; min-width: 0; max-width: 100%; }
  .name:hover strong { color: var(--accent); }
  .img { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .r { text-align: right; white-space: nowrap; }
  .btns { display: inline-flex; gap: 5px; }
  tr.sel td { background: var(--accent-dim) !important; }
  .foot { font-size: 12px; margin: 12px 2px 0; }
  .bad-text { color: var(--bad); }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
