<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import { ago } from '../lib/format';
  import type { AptUpgrade, Me, SoftwareOverview } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<SoftwareOverview | null>(null);
  let error = $state('');
  let busy = $state<string | null>(null);
  let picked = $state<Record<string, boolean>>({});
  let toast = $state<{ cls: string; text: string } | null>(null);
  let hideJob = $state<number | null>(null);
  let logBox = $state<HTMLDivElement>();

  const load = () =>
    api<SoftwareOverview>('/software')
      .then((o) => {
        ov = o;
        error = '';
        // Drop selections for packages that are no longer pending.
        for (const k of Object.keys(picked)) if (!o.apt.upgrades.some((u) => u.name === k)) delete picked[k];
        requestAnimationFrame(() => logBox && (logBox.scrollTop = logBox.scrollHeight));
      })
      .catch((e) => (error = e.message));

  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    const tick = () => (t = setTimeout(() => load().finally(tick), ov?.job?.running ? 1200 : 15000));
    tick();
    return () => clearTimeout(t);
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
      hideJob = null;
      if (key === 'reboot') flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  let apt = $derived(ov?.apt);
  let job = $derived(ov?.job && hideJob !== ov.job.started ? ov.job : null);
  let jobRunning = $derived(!!ov?.job?.running);
  let normal = $derived((apt?.upgrades ?? []).filter((u) => !u.held && !u.deferred));
  let security = $derived((apt?.upgrades ?? []).filter((u) => u.security && !u.held).length);
  let selected = $derived((apt?.upgrades ?? []).filter((u) => picked[u.name]));
  let allPicked = $derived(normal.length > 0 && normal.every((u) => picked[u.name]));

  function toggleAll() {
    const on = !allPicked;
    for (const u of normal) picked[u.name] = on;
  }

  /** What happens to running services when these packages update. */
  function effects(list: AptUpgrade[]): string {
    const n = list.map((u) => u.name);
    const notes = [];
    if (n.some((p) => /^(samba|smbd|samba-common-bin|libsmbclient|samba-libs|libwbclient)/.test(p))) notes.push('• Samba restarts: open Mac connections drop for a moment and Time Machine retries.');
    if (n.some((p) => /^(docker\.io|containerd|runc)$/.test(p))) notes.push('• Docker restarts, and with it your containers.');
    if (n.some((p) => /^(nfs-kernel-server|nfs-common)$/.test(p))) notes.push('• The NFS server restarts.');
    if (n.some((p) => /^(mdadm)$/.test(p))) notes.push('• mdadm is updated (arrays keep running).');
    if (n.some((p) => /^linux-(image|generic|modules)/.test(p))) notes.push('• A new kernel is installed: it takes effect after a reboot.');
    return notes.length ? '\n\n' + notes.join('\n') : '';
  }

  function installAll() {
    run('upgrade', '/software/apt/upgrade', { packages: [] }, `Install ${normal.length} update${normal.length === 1 ? '' : 's'}?${effects(normal)}\n\nConfig files you've changed (smb.conf and others) are kept as they are.`);
  }

  function installSelected() {
    const names = selected.map((u) => u.name);
    run('upgrade', '/software/apt/upgrade', { packages: names }, `Install ${names.length} update${names.length === 1 ? '' : 's'} (${names.join(', ')})?${effects(selected)}\n\nConfig files you've changed (smb.conf and others) are kept as they are.`);
  }

  const verShort = (v: string) => v.replace(/^\d+:/, '');
  const list = (l: string[], n = 6) => (l.length > n ? `${l.slice(0, n).join(', ')} +${l.length - n} more` : l.join(', '));
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Software</h1>
      <p>
        {#if ov}
          {ov.os} · kernel {ov.kernel} · package lists {apt?.last_refresh ? `checked ${ago(apt.last_refresh * 1000)}` : 'never checked'}
        {:else}
          System packages (apt).
        {/if}
      </p>
    </div>
    {#if admin && ov}
      <button disabled={!!busy || jobRunning} onclick={() => run('refresh', '/software/apt/refresh')}>
        {jobRunning && ov.job?.title === 'Checking for updates' ? 'Checking…' : 'Check for updates'}
      </button>
    {/if}
  </div>

  {#if error && !ov}
    <p class="err">{error}</p>
  {:else if !ov || !apt}
    <p class="muted">Loading…</p>
  {:else}
    {#if ov.reboot}
      <div class="banner">
        <div>
          <strong>Restart required</strong>
          <span class="muted">
            {ov.reboot.packages.length ? `${list(ov.reboot.packages, 4)} ${ov.reboot.packages.length === 1 ? 'needs' : 'need'} a reboot to take effect` : 'An update needs a reboot to take effect'}{ov.reboot.since ? ` (since ${ago(ov.reboot.since * 1000)})` : ''}.
          </span>
        </div>
        {#if admin}
          <button class="sm danger" disabled={!!busy || jobRunning} onclick={() => run('reboot', '/system/reboot', undefined, `Reboot the server now?\n\nShares, containers and VMs are unavailable for a minute or two, and you'll be signed out of this page.`)}>Reboot…</button>
        {/if}
      </div>
    {/if}

    {#if job}
      <section class="panel job">
        <header>
          <strong>{job.title}</strong>
          {#if job.running}<span class="pill accent">running</span>{:else if job.ok}<span class="pill ok">done</span>{:else}<span class="pill bad">failed</span>{/if}
          <span class="faint small">started {ago(job.started * 1000)}</span>
          {#if !job.running}<button class="ghost sm close" onclick={() => (hideJob = job.started)}>Dismiss</button>{/if}
        </header>
        <div class="log" bind:this={logBox}>
          {#each job.log.slice(-200) as l}<div class:cmd={l.startsWith('$ ')} class:bad={/^(E:|W:|error|Failed|The job stopped)/i.test(l)}>{l || ' '}</div>{:else}<div class="faint">Starting…</div>{/each}
        </div>
        {#if job.running}<p class="faint small note">This keeps running on the server if you leave the page, and even if Server Manager itself restarts.</p>{/if}
      </section>
    {/if}

    <section class="block">
      <div class="block-head">
        <div>
          <h2>System packages</h2>
          <p class="muted small">
            {#if apt.upgrades.length}
              {apt.upgrades.length} update{apt.upgrades.length === 1 ? '' : 's'}{security ? ` · ${security} security` : ''}
            {:else}
              Up to date
            {/if}
            ·
            {#if !apt.unattended.installed}
              automatic security updates are not installed
            {:else if apt.unattended.enabled}
              automatic security updates on{apt.unattended.last_run ? `, last ran ${ago(apt.unattended.last_run * 1000)}` : ''}
            {:else}
              <span class="warn-text">automatic security updates off</span>
            {/if}
          </p>
        </div>
        {#if admin && apt.upgrades.length}
          <span class="btns">
            {#if selected.length}
              <button class="sm" disabled={!!busy || jobRunning} onclick={() => (picked = {})}>Clear</button>
              <button class="sm primary" disabled={!!busy || jobRunning} onclick={installSelected}>Install {selected.length} selected</button>
            {:else if normal.length}
              <button class="sm primary" disabled={!!busy || jobRunning} onclick={installAll}>Install all updates</button>
            {/if}
          </span>
        {/if}
      </div>
      {#if apt.error}<p class="err small">{apt.error}</p>{/if}

      {#if apt.upgrades.length}
        <div class="panel">
          <table>
            <thead>
              <tr>
                {#if admin}<th class="cb"><input type="checkbox" checked={allPicked} disabled={!normal.length || jobRunning} onchange={toggleAll} title="Select all" /></th>{/if}
                <th>Package</th><th>Installed</th><th>New</th><th>From</th><th></th>
              </tr>
            </thead>
            <tbody>
              {#each apt.upgrades as u (u.name)}
                <tr class:dim={u.held || !!u.deferred}>
                  {#if admin}<td class="cb"><input type="checkbox" bind:checked={picked[u.name]} disabled={u.held || jobRunning} /></td>{/if}
                  <td class="mono">{u.name}</td>
                  <td class="mono faint small ver" title={u.from}>{verShort(u.from)}</td>
                  <td class="mono small ver" title={u.to}>{verShort(u.to)}</td>
                  <td class="small nowrap">{#if u.security}<span class="pill bad">security</span>{:else}<span class="faint">{u.origin.split(', ')[0]}</span>{/if}</td>
                  <td class="small faint nowrap r">
                    {#if u.held}<span title="Held with apt-mark hold: never upgraded until you unhold it">held</span>
                    {:else if u.deferred === 'phased rollout'}<span title="Ubuntu is rolling this update out gradually and this server isn't in the group yet. Select it to install it anyway.">phased rollout</span>
                    {:else if u.deferred}<span title="Needs packages added or removed, so a plain upgrade leaves it. Select it to install it anyway.">{u.deferred}</span>{/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}

      {#if apt.autoremove.length}
        <div class="line">
          <span class="muted small">{apt.autoremove.length} package{apt.autoremove.length === 1 ? ' is' : 's are'} no longer needed: <span class="mono">{list(apt.autoremove, 4)}</span></span>
          {#if admin}
            <button class="sm" disabled={!!busy || jobRunning} onclick={() => run('autoremove', '/software/apt/autoremove', undefined, `Remove ${apt!.autoremove.length} package(s) nothing depends on anymore?\n\n${apt!.autoremove.join('\n')}`)}>Remove</button>
          {/if}
        </div>
      {/if}
    </section>

    {#if apt.history.length}
      <section class="block">
        <div class="block-head"><h2>Recent package activity</h2></div>
        <div class="panel">
          <table>
            <tbody>
              {#each apt.history as h}
                <tr>
                  <td class="faint small nowrap">{h.date.replace(/\s+/, ' ').slice(0, 16)}</td>
                  <td class="mono small">{h.command}{#if h.user}<span class="faint"> · {h.user}</span>{/if}</td>
                  <td class="small changes">
                    {#if h.error}<span class="err">{h.error}</span>{/if}
                    {#if h.upgraded.length}<span title={h.upgraded.join(', ')}><span class="muted">upgraded</span> {list(h.upgraded, 4)}</span>{/if}
                    {#if h.installed.length}<span title={h.installed.join(', ')}><span class="muted">installed</span> {list(h.installed, 4)}</span>{/if}
                    {#if h.removed.length}<span title={h.removed.join(', ')}><span class="muted">removed</span> {list(h.removed, 4)}</span>{/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </section>
    {/if}
  {/if}
</div>

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; margin-bottom: 22px; }
  .err { color: var(--bad); }
  .warn-text { color: var(--warn); }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .banner { display: flex; align-items: center; justify-content: space-between; gap: 16px; padding: 12px 16px; margin-bottom: 16px; border-radius: var(--radius); border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent); background: var(--warn-dim); font-size: 13.5px; }
  .banner strong { color: var(--warn); margin-right: 8px; }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .panel td { padding: 6px 10px; font-size: 13px; }
  .panel th { padding-left: 10px; padding-right: 10px; white-space: nowrap; }
  .job { margin-bottom: 20px; }
  .job header { display: flex; align-items: center; gap: 10px; padding: 10px 14px; border-bottom: 1px solid var(--border); }
  .job .close { margin-left: auto; }
  .log { font-family: var(--mono); font-size: 12px; line-height: 1.5; padding: 10px 14px; max-height: 300px; overflow: auto; color: var(--muted); white-space: pre-wrap; word-break: break-word; background: var(--bg-2); }
  .log .cmd { color: var(--accent); }
  .log .bad { color: var(--bad); }
  .note { margin: 0; padding: 8px 14px; border-top: 1px solid var(--border); }
  .pill.accent { color: var(--accent); background: var(--accent-dim); }
  .block { margin-bottom: 26px; }
  .block-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; margin-bottom: 10px; }
  h2 { margin: 0 0 2px; font-size: 15px; }
  .block-head p { margin: 0; }
  .btns { display: inline-flex; gap: 6px; }
  .cb { width: 1%; }
  .cb input { accent-color: var(--accent); }
  .ver { max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  tr.dim td { color: var(--muted); }
  .r { text-align: right; width: 1%; white-space: nowrap; }
  .line { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-top: 10px; padding: 8px 12px; border: 1px dashed var(--border-strong); border-radius: var(--radius-sm); }
  .changes { display: flex; flex-wrap: wrap; gap: 4px 14px; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
