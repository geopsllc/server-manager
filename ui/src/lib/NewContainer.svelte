<script lang="ts">
  /** Create a container from an image, optionally filled from a pasted `docker run`. */
  import { ApiError, post } from './api';
  import { defaultName, emptySpec, parseDockerRun, shellWords, type NewContainer } from './dockerRun';

  let {
    watchtower,
    onclose,
    ondone,
    engine = '',
    where = '',
    lowPort = 0,
  }: {
    watchtower: boolean;
    onclose: () => void;
    ondone: (message: string) => void;
    /** A Podman ("podman" / "podman:<user>"); empty for Docker. */
    engine?: string;
    /** Which Podman, for the title. */
    where?: string;
    /** Rootless: lowest port it can publish. */
    lowPort?: number;
  } = $props();

  let spec = $state<NewContainer>(emptySpec());
  let paste = $state('');
  let note = $state('');
  let err = $state('');
  let busy = $state(false);
  let more = $state(false);
  let nameTouched = $state(false);

  // Lists are edited one item per line.
  const lines = (s: string) => s.split('\n').map((l) => l.trim()).filter(Boolean);
  let ports = $state('');
  let volumes = $state('');
  let env = $state('');
  let labels = $state('');
  let devices = $state('');
  let caps = $state('');
  let cmd = $state('');

  function fill() {
    err = '';
    note = '';
    try {
      const { spec: s, ignored } = parseDockerRun(paste);
      s.auto_update = spec.auto_update;
      spec = s;
      ports = s.ports.join('\n');
      volumes = s.volumes.join('\n');
      env = s.env.join('\n');
      labels = s.labels.join('\n');
      devices = s.devices.join('\n');
      caps = s.cap_add.join('\n');
      cmd = s.cmd.map((a) => (/[\s"'\\]/.test(a) ? `'${a.replace(/'/g, `'\\''`)}'` : a)).join(' ');
      nameTouched = true;
      more = !!(s.hostname || s.user || s.labels.length || s.devices.length || s.cap_add.length || s.privileged || s.cmd.length);
      note = ignored.length ? `Not supported here, left out: ${ignored.join(', ')}` : 'Filled in from the command. Check it, then create.';
    } catch (e) {
      err = e instanceof Error ? e.message : String(e);
    }
  }

  function onImage() {
    if (!nameTouched) spec.name = defaultName(spec.image);
  }

  async function create(e: SubmitEvent) {
    e.preventDefault();
    err = '';
    busy = true;
    try {
      const body: NewContainer = {
        ...spec,
        ports: lines(ports),
        volumes: lines(volumes),
        env: lines(env),
        labels: lines(labels),
        devices: lines(devices),
        cap_add: lines(caps),
        cmd: shellWords(cmd),
      };
      const r = await post<{ message: string }>(engine ? `/docker/create?engine=${encodeURIComponent(engine)}` : '/docker/create', body);
      ondone(r.message);
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={create}>
    <h2>New {engine ? 'Podman ' : ''}container{#if where}<span class="where">{where}</span>{/if}</h2>
    {#if engine}
      <p class="muted small">Runs as a systemd service (a Quadlet file), so it starts at boot and systemd restarts it.{#if lowPort > 1} Rootless: it can only publish ports from {lowPort} up.{/if}</p>
    {/if}

    <details class="paste" open={!spec.image}>
      <summary>Paste a <span class="mono">{engine ? 'podman' : 'docker'} run</span> command</summary>
      <textarea class="mono" rows="4" bind:value={paste} spellcheck="false" placeholder={'docker run -d --name=sonarr \\\n  -p 8989:8989 -v /srv/sonarr:/config \\\n  lscr.io/linuxserver/sonarr:latest'}></textarea>
      <button type="button" class="sm" disabled={!paste.trim()} onclick={fill}>Fill in the form</button>
    </details>
    {#if note}<p class="muted small">{note}</p>{/if}

    <div class="row2">
      <label>Image <input class="mono" bind:value={spec.image} oninput={onImage} placeholder="lscr.io/linuxserver/sonarr:latest" spellcheck="false" required /></label>
      <label>Name <input class="mono" bind:value={spec.name} oninput={() => (nameTouched = true)} spellcheck="false" required /></label>
    </div>

    <div class="row2">
      <label>Ports <span class="hint">host:container, one per line</span><textarea class="mono" rows="2" bind:value={ports} placeholder="8989:8989" spellcheck="false"></textarea></label>
      <label>Volumes <span class="hint">/host/path:/container/path[:ro]</span><textarea class="mono" rows="2" bind:value={volumes} placeholder="/Alpha/sonarr:/config" spellcheck="false"></textarea></label>
    </div>
    <label>Environment <span class="hint">NAME=value, one per line</span><textarea class="mono" rows="3" bind:value={env} placeholder={'PUID=1000\nPGID=1000\nTZ=America/Chicago'} spellcheck="false"></textarea></label>

    <div class="row2">
      <label>Restart
        <select bind:value={spec.restart}>
          <option value="unless-stopped">Unless stopped</option>
          <option value="always">Always</option>
          <option value="on-failure">On failure</option>
          <option value="no">Never</option>
        </select>
      </label>
      <label>Network <input class="mono" bind:value={spec.network} placeholder="bridge (default), host or a network name" spellcheck="false" /></label>
    </div>

    {#if engine}
      <label class="check"><input type="checkbox" bind:checked={spec.auto_update} /> Let Podman keep it updated (when daily auto-update is on)</label>
    {:else if watchtower}
      <label class="check"><input type="checkbox" bind:checked={spec.auto_update} /> Let Watchtower keep it updated</label>
    {/if}

    <button type="button" class="link" onclick={() => (more = !more)}>{more ? 'Fewer options' : 'More options (devices, hostname, user, command…)'}</button>
    {#if more}
      <div class="row2">
        <label>Hostname <input class="mono" bind:value={spec.hostname} spellcheck="false" /></label>
        <label>User <input class="mono" bind:value={spec.user} placeholder="1000:1000" spellcheck="false" /></label>
      </div>
      <div class="row2">
        <label>Devices <span class="hint">/dev/dri, one per line</span><textarea class="mono" rows="2" bind:value={devices} spellcheck="false"></textarea></label>
        <label>Labels <span class="hint">key=value, one per line</span><textarea class="mono" rows="2" bind:value={labels} spellcheck="false"></textarea></label>
      </div>
      <div class="row2">
        <label>Capabilities <span class="hint">NET_ADMIN, one per line</span><textarea class="mono" rows="2" bind:value={caps} spellcheck="false"></textarea></label>
        <label>Command <span class="hint">arguments after the image</span><textarea class="mono" rows="2" bind:value={cmd} spellcheck="false"></textarea></label>
      </div>
      <label class="check"><input type="checkbox" bind:checked={spec.privileged} /> Privileged (full access to the host's devices)</label>
    {/if}

    {#if err}<p class="err">{err}</p>{/if}
    <div class="actions">
      {#if busy}<span class="muted small grow">Pulling the image and starting it… large images can take a few minutes.</span>{/if}
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
      <button type="submit" class="primary" disabled={busy}>{busy ? 'Creating…' : 'Create and start'}</button>
    </div>
  </form>
</div>

<style>
  .where { margin-left: 10px; font-size: 13px; font-weight: 500; color: var(--muted); }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; overflow: auto; padding: 20px 0; }
  .dialog { width: min(680px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; font-size: 13px; }
  .small { font-size: 12.5px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; margin-top: -3px; }
  textarea { resize: vertical; font-size: 12.5px; }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  .paste { border: 1px dashed var(--border-strong); border-radius: 10px; padding: 8px 12px; display: flex; flex-direction: column; gap: 8px; }
  .paste summary { cursor: pointer; font-size: 13px; color: var(--muted); }
  .paste[open] { padding-bottom: 12px; }
  .paste[open] summary { margin-bottom: 8px; }
  .paste textarea { width: 100%; box-sizing: border-box; margin-bottom: 8px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .link { all: unset; cursor: pointer; color: var(--accent); font-size: 12.5px; align-self: flex-start; }
  .err { color: var(--bad); white-space: pre-wrap; }
  .actions { display: flex; justify-content: flex-end; align-items: center; gap: 8px; }
  .grow { flex: 1; }
</style>
