<script lang="ts">
  /** Side drawer for one container: live logs and its full configuration. */
  import { untrack } from 'svelte';
  import { api } from './api';
  import Icon from './Icon.svelte';
  import type { Container, ContainerDetail, LogLine } from './types';

  let {
    c,
    admin,
    busy,
    onclose,
    onact,
    engine = '',
  }: { c: Container; admin: boolean; busy: string | null; onclose: () => void; onact: (op: string) => void; engine?: string } = $props();
  /** `engine=…` for a Podman container; nothing for Docker. */
  let eq = $derived(engine ? `engine=${encodeURIComponent(engine)}` : '');

  let tab = $state<'logs' | 'details' | 'terminal'>('logs');
  $effect(() => {
    if (tab === 'terminal' && c.state !== 'running') tab = 'logs';
  });
  let lines = $state<LogLine[] | null>(null);
  let detail = $state<ContainerDetail | null>(null);
  let error = $state('');
  let follow = $state(true);
  let grep = $state('');
  let reveal = $state<Record<string, boolean>>({});
  let copied = $state(false);
  let box = $state<HTMLDivElement>();

  const loadLogs = async () => {
    try {
      lines = await api<LogLine[]>(`/docker/containers/${c.name}/logs?tail=500${eq ? `&${eq}` : ''}`);
      error = '';
      if (follow) requestAnimationFrame(() => box && (box.scrollTop = box.scrollHeight));
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  };

  // Only a different container reloads: the page polls every few seconds and
  // passes a fresh object each time, which must not blank the logs and details.
  let name = $derived(c.name);
  $effect(() => {
    const n = name;
    if (!admin) return;
    untrack(() => {
      lines = null;
      detail = null;
      error = '';
      loadLogs();
      api<ContainerDetail>(`/docker/containers/${n}${eq ? `?${eq}` : ''}`)
        .then((d) => (detail = d))
        .catch((e) => (error = e.message));
    });
  });

  $effect(() => {
    if (!admin || tab !== 'logs' || !follow) return;
    const t = setInterval(loadLogs, 3000);
    return () => clearInterval(t);
  });

  let shown = $derived((lines ?? []).filter((l) => !grep || l.text.toLowerCase().includes(grep.toLowerCase())));
  const secret = (k: string) => /pass|secret|token|key|pwd|auth|cred/i.test(k);
  // Shown with secrets masked; Copy gives the real command.
  const masked = (cmd: string) => cmd.replace(/(-e '?)([A-Za-z0-9_]+)=([^\s\\']*)/g, (m, pre, k) => (secret(k) ? `${pre}${k}=••••••` : m));
  const tsShort = (t: string) => (t ? t.slice(5, 10).replace('-', '/') + ' ' + t.slice(11, 19) : '');

  async function copy() {
    if (!detail) return;
    await navigator.clipboard.writeText(detail.run_command);
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="drawer">
  <header>
    <div class="title">
      <h2>{c.name}</h2>
      <p class="muted mono">{c.image}</p>
      <p class="faint">{c.status}{c.restart && c.restart !== 'no' ? ` · restart ${c.restart}` : ''}</p>
    </div>
    <button class="ghost sm" onclick={onclose} aria-label="Close"><Icon name="x" size={16} /></button>
  </header>

  {#if admin}
    <div class="toprow">
      <div class="seg">
        <button class:on={tab === 'logs'} onclick={() => (tab = 'logs')}>Logs</button>
        <button class:on={tab === 'details'} onclick={() => (tab = 'details')}>Details</button>
        {#if c.state === 'running'}<button class:on={tab === 'terminal'} onclick={() => (tab = 'terminal')}>Terminal</button>{/if}
      </div>
      <span class="acts">
        {#if c.state === 'running'}
          <button class="sm" disabled={!!busy} onclick={() => onact('restart')}>Restart</button>
          <button class="sm danger" disabled={!!busy} onclick={() => onact('stop')}>Stop</button>
        {:else}
          <button class="sm" disabled={!!busy} onclick={() => onact('start')}>Start</button>
        {/if}
        {#if !c.compose_project && !c.pinned}
          <button class="sm" class:primary={c.update_ready} disabled={!!busy} onclick={() => onact('update')} title="Pull the image and recreate the container with the same settings">
            {c.update_ready ? 'Update' : 'Pull & recreate'}
          </button>
        {/if}
      </span>
    </div>
  {/if}

  {#if !admin}
    <p class="pad muted">Logs and settings are visible to administrators only (they often contain passwords and API keys).</p>
  {:else if tab === 'terminal'}
    <!-- xterm.js is big: loaded only when a terminal is opened. -->
    {#await import('./ContainerTerminal.svelte')}
      <p class="pad muted">Loading terminal…</p>
    {:then { default: ContainerTerminal }}
      {#key c.name}<ContainerTerminal name={c.name} path={engine ? `/api/docker/containers/${encodeURIComponent(c.name)}/terminal?${eq}` : ''} />{/key}
    {:catch e}
      <p class="pad err">Couldn't load the terminal: {e.message}</p>
    {/await}
  {:else if error}
    <p class="pad err">{error}</p>
  {:else if tab === 'logs'}
    <div class="logbar">
      <input bind:value={grep} placeholder="Filter lines" spellcheck="false" />
      <label class="check"><input type="checkbox" bind:checked={follow} /> Follow</label>
    </div>
    <div class="log" bind:this={box}>
      {#if lines === null}
        <p class="muted">Loading logs…</p>
      {:else if !shown.length}
        <p class="muted">{lines.length ? 'No matching lines.' : 'No log output.'}</p>
      {:else}
        {#each shown as l}
          <div class="line" class:err={l.err}><span class="ts">{tsShort(l.ts)}</span><span>{l.text}</span></div>
        {/each}
      {/if}
    </div>
  {:else if !detail}
    <p class="pad muted">Loading…</p>
  {:else}
    <div class="details">
      <section>
        <h3>Networking</h3>
        <dl>
          {#each detail.ips as [net, ip]}<dt>{net}</dt><dd class="mono">{ip || '—'}</dd>{/each}
          {#if !detail.ips.length}<dt>network</dt><dd class="mono">{c.networks.join(', ')}</dd>{/if}
          {#if c.ports.length}
            <dt>ports</dt>
            <dd class="mono">{c.ports.map((p) => `${p.ip && p.ip !== '0.0.0.0' ? p.ip + ':' : ''}${p.host} → ${p.container}/${p.proto}`).join('\n')}</dd>
          {/if}
        </dl>
      </section>

      <section>
        <h3>Storage</h3>
        {#if detail.mounts.length}
          <ul class="mounts">
            {#each detail.mounts as m}
              <li>
                <span class="mono src" title={m.source}>{m.kind === 'volume' && m.source.length === 64 ? `anonymous volume ${m.source.slice(0, 12)}` : m.source}</span>
                <span class="faint">→</span>
                <span class="mono">{m.destination}</span>
                {#if !m.rw}<span class="pill">read-only</span>{/if}
                {#if m.kind !== 'bind'}<span class="faint small">{m.kind}</span>{/if}
              </li>
            {/each}
          </ul>
        {:else}
          <p class="muted small">No volumes or bind mounts.</p>
        {/if}
      </section>

      <section>
        <h3>Environment</h3>
        <dl>
          {#each detail.env as kv}
            {@const k = kv.split('=')[0]}
            {@const v = kv.slice(k.length + 1)}
            <dt class="mono">{k}</dt>
            <dd class="mono">
              {#if secret(k) && !reveal[k]}
                <button class="link" onclick={() => (reveal[k] = true)}>•••••• show</button>
              {:else}{v}{/if}
            </dd>
          {/each}
        </dl>
      </section>

      {#if detail.cmd.length || detail.entrypoint.length}
        <section>
          <h3>Command</h3>
          <p class="mono small">{[...detail.entrypoint, ...detail.cmd].join(' ')}</p>
        </section>
      {/if}

      <section>
        <h3>
          Equivalent docker run
          <button class="ghost sm" onclick={copy}>{copied ? 'Copied' : 'Copy'}</button>
        </h3>
        <pre>{masked(detail.run_command)}</pre>
      </section>

      <section>
        <h3>Labels</h3>
        <dl>
          {#each detail.labels as [k, v]}<dt class="mono">{k}</dt><dd class="mono">{v}</dd>{/each}
        </dl>
      </section>

      <p class="faint small">ID {c.id.slice(0, 12)} · image {c.image_id.replace('sha256:', '').slice(0, 12)} · started {detail.started_at.slice(0, 19).replace('T', ' ')} · {detail.restart_count} restarts</p>
    </div>
  {/if}
</div>

<style>
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(760px, 94vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.4); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  header, .toprow, .logbar { flex: none; }
  header { display: flex; justify-content: space-between; gap: 12px; padding: 16px 20px 12px; }
  h2 { margin: 0; font-size: 17px; }
  .title p { margin: 2px 0 0; font-size: 12.5px; word-break: break-all; }
  .toprow { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 0 20px 12px; border-bottom: 1px solid var(--border); }
  .acts { display: inline-flex; gap: 6px; }
  .seg { display: flex; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 4px 12px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .pad { padding: 16px 20px; margin: 0; }
  .err { color: var(--bad); }
  .logbar { display: flex; align-items: center; gap: 14px; padding: 10px 20px; border-bottom: 1px solid var(--border); }
  .logbar input:not([type]) { flex: 1; padding: 5px 9px; font-size: 13px; }
  .check { display: flex; align-items: center; gap: 6px; font-size: 13px; color: var(--muted); }
  .check input { accent-color: var(--accent); }
  .log { flex: 1; overflow: auto; padding: 10px 20px; font-family: var(--mono); font-size: 12px; line-height: 1.55; }
  .line { display: flex; gap: 12px; white-space: pre-wrap; word-break: break-word; }
  .line .ts { color: var(--faint); white-space: nowrap; flex: none; }
  .line.err { color: var(--warn); }
  .details { flex: 1; overflow: auto; padding: 6px 20px 20px; display: flex; flex-direction: column; gap: 4px; }
  section { padding: 10px 0; border-bottom: 1px solid var(--border); }
  h3 { margin: 0 0 8px; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; display: flex; align-items: center; justify-content: space-between; }
  dl { display: grid; grid-template-columns: minmax(120px, max-content) 1fr; gap: 4px 16px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; word-break: break-all; white-space: pre-line; }
  .mounts { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; }
  .mounts li { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .src { color: var(--text); }
  .small { font-size: 12px; }
  pre { margin: 0; font-size: 12px; background: var(--bg); border: 1px solid var(--border); border-radius: 8px; padding: 10px 12px; overflow-x: auto; white-space: pre; }
  .link { all: unset; cursor: pointer; color: var(--accent); }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
