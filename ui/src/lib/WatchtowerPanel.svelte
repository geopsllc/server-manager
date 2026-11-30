<script lang="ts">
  /** Watchtower: what it does, recent runs and updates, Run now, settings; or set it up. */
  import { ApiError, post } from './api';
  import type { Container, Watchtower, WatchtowerSettings } from './types';

  let {
    wt,
    admin,
    flash,
    reload,
    containers,
  }: { wt: Watchtower | null; admin: boolean; flash: (cls: string, text: string) => void; reload: () => void; containers: Container[] } = $props();

  let dlg = $state<{ setup: boolean; image: string; mode: 'daily' | 'cron' | 'interval'; time: string; cron: string; hours: number; s: WatchtowerSettings } | null>(null);
  let busy = $state(false);
  let err = $state('');
  let showAll = $state(false);

  const pad = (n: number) => String(n).padStart(2, '0');
  const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

  /** Watchtower's 6-field cron in words, when it's a simple one. */
  function describe(st: WatchtowerSettings): string {
    if (!st.schedule) {
      const h = st.interval_secs / 3600;
      return h >= 24 && h % 24 === 0 ? `every ${h / 24 === 1 ? 'day' : `${h / 24} days`} (from when it started)` : h >= 1 ? `every ${h} hour${h === 1 ? '' : 's'}` : `every ${st.interval_secs / 60} minutes`;
    }
    const [s, m, h, dom, mon, dow] = st.schedule.split(/\s+/);
    if ([s, m, h].every((x) => /^\d+$/.test(x)) && dom === '*' && mon === '*') {
      const at = `${pad(+h)}:${pad(+m)}`;
      if (dow === '*' || dow === '?') return `daily at ${at}`;
      if (/^\d$/.test(dow)) return `${DAYS[+dow % 7]}s at ${at}`;
    }
    return `cron ${st.schedule}`;
  }

  function lastRunText(): string {
    const r = wt?.runs[0];
    if (!r) return 'no runs logged yet';
    return `last run ${when(r.time)}: ${r.scanned} checked, ${r.updated} updated${r.failed ? `, ${r.failed} failed` : ''}`;
  }

  function when(t: string): string {
    const d = new Date(t);
    if (isNaN(+d)) return t;
    const days = Math.floor((Date.now() - +d) / 86400000);
    const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
    return days <= 0 ? `today ${hm}` : days === 1 ? `yesterday ${hm}` : `${d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })} ${hm}`;
  }

  let watched = $derived(containers.filter((c) => c.auto_update));
  let skipped = $derived(containers.filter((c) => c.auto_update === false && !c.compose_project && !c.pinned));

  function edit(setup: boolean) {
    const s: WatchtowerSettings = wt ? { ...wt.settings } : { schedule: '0 0 4 * * *', interval_secs: 86400, cleanup: true, monitor_only: false, label_enable: false, include_stopped: false };
    const f = s.schedule?.split(/\s+/) ?? [];
    const simple = f.length === 6 && f.slice(0, 3).every((x) => /^\d+$/.test(x)) && f[3] === '*' && f[4] === '*' && (f[5] === '*' || f[5] === '?');
    err = '';
    dlg = {
      setup,
      // The maintained fork: the original is unmaintained and too old for current Docker.
      image: 'nickfedor/watchtower:latest',
      mode: !s.schedule ? 'interval' : simple ? 'daily' : 'cron',
      time: simple ? `${pad(+f[2])}:${pad(+f[1])}` : '04:00',
      cron: s.schedule ?? '0 0 4 * * *',
      hours: Math.max(1, Math.round(s.interval_secs / 3600)),
      s,
    };
  }

  async function save(e: Event) {
    e.preventDefault();
    if (!dlg) return;
    const s = { ...dlg.s };
    if (dlg.mode === 'daily') {
      const [h, m] = dlg.time.split(':').map(Number);
      s.schedule = `0 ${m} ${h} * * *`;
    } else if (dlg.mode === 'cron') {
      s.schedule = dlg.cron.trim();
    } else {
      s.schedule = null;
      s.interval_secs = dlg.hours * 3600;
    }
    busy = true;
    err = '';
    try {
      const r = dlg.setup ? await post<{ message: string }>('/docker/watchtower/setup', { image: dlg.image.trim(), settings: s }) : await post<{ message: string }>('/docker/watchtower', s);
      flash('ok', r.message);
      dlg = null;
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
      reload();
    }
  }

  async function runNow() {
    try {
      const r = await post<{ message: string }>('/docker/watchtower/run');
      flash('ok', r.message);
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
    reload();
  }
</script>

<section class="wt" class:none={!wt}>
  {#if !wt}
    <div class="head">
      <div>
        <strong>Watchtower</strong>
        <span class="muted">isn't set up. It checks for newer images on a schedule and recreates containers on them, keeping their settings.</span>
      </div>
      {#if admin}<button class="sm primary" onclick={() => edit(true)}>Set up Watchtower…</button>{/if}
    </div>
  {:else}
    <div class="head">
      <div class="sum">
        <strong>Watchtower</strong>
        <span class="pill {wt.running ? 'ok' : 'bad'}">{wt.running ? (wt.run_now_active ? 'checking now…' : 'running') : 'stopped'}</span>
        <span class="muted">
          {wt.settings.monitor_only ? 'checks' : 'updates'}
          {wt.only.length ? wt.only.join(', ') : wt.settings.label_enable ? 'opted-in containers' : 'all containers'}
          {describe(wt.settings)}{wt.settings.cleanup ? ', removes old images' : ''}{wt.settings.monitor_only ? ' (notify only)' : ''}
        </span>
        <span class="faint">· {lastRunText()}</span>
      </div>
      {#if admin}
        <span class="acts">
          <button class="sm" disabled={!wt.running || wt.run_now_active} onclick={runNow} title="Run one check-and-update pass now, with the same settings">{wt.run_now_active ? 'Running…' : 'Run now'}</button>
          <button class="sm" onclick={() => edit(false)}>Settings…</button>
        </span>
      {/if}
    </div>
    <div class="cols">
      <div>
        <h4>Recent updates</h4>
        {#each wt.updates.slice(0, showAll ? 20 : 3) as u}
          <div class="row"><span class="faint t">{when(u.time)}</span><strong>{u.container}</strong><span class="faint mono img">{u.image}</span></div>
        {:else}
          <p class="faint">None in its log yet.</p>
        {/each}
      </div>
      <div>
        <h4>Runs</h4>
        {#each wt.runs.slice(0, showAll ? 12 : 3) as r}
          <div class="row"><span class="faint t">{when(r.time)}</span><span>{r.scanned} checked · {r.updated} updated{#if r.failed}{' · '}<span class="bad-text">{r.failed} failed</span>{/if}</span></div>
        {:else}
          <p class="faint">No completed runs in its log yet.</p>
        {/each}
      </div>
      <div>
        <h4>Coverage</h4>
        <p class="faint">{watched.length} watched{skipped.length ? `, ${skipped.length} excluded (${skipped.map((c) => c.name).join(', ')})` : ''}. Use the Auto-update column to change it.</p>
        {#if !wt.notifications}<p class="faint">No notifications configured.</p>{/if}
      </div>
    </div>
    {#if wt.updates.length > 3 || wt.runs.length > 3}
      <button class="link" onclick={() => (showAll = !showAll)}>{showAll ? 'Show less' : 'Show more history'}</button>
    {/if}
  {/if}
</section>

{#if dlg}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && (dlg = null)}>
    <form class="dialog" onsubmit={save}>
      <h2>{dlg.setup ? 'Set up Watchtower' : 'Watchtower settings'}</h2>
      {#if dlg.setup}
        <p class="muted">Creates a <span class="mono">watchtower</span> container with access to the Docker socket, restarting unless stopped. It uses this server's timezone for the schedule.</p>
        <label>Image <input class="mono" bind:value={dlg.image} spellcheck="false" required /></label>
      {:else}
        <p class="muted">Saved as WATCHTOWER_* variables; Watchtower is recreated with them (a few seconds). Its other settings, like notifications, stay as they are.</p>
      {/if}

      <div class="field">
        <span class="lbl">When</span>
        <div class="seg">
          <button type="button" class:on={dlg.mode === 'daily'} onclick={() => dlg && (dlg.mode = 'daily')}>Daily</button>
          <button type="button" class:on={dlg.mode === 'interval'} onclick={() => dlg && (dlg.mode = 'interval')}>Every N hours</button>
          <button type="button" class:on={dlg.mode === 'cron'} onclick={() => dlg && (dlg.mode = 'cron')}>Cron</button>
        </div>
        {#if dlg.mode === 'daily'}
          <label class="inline">at <input type="time" bind:value={dlg.time} required /></label>
        {:else if dlg.mode === 'interval'}
          <label class="inline">every <input type="number" min="1" max="720" bind:value={dlg.hours} required /> hours</label>
        {:else}
          <label class="inline"><input class="mono" bind:value={dlg.cron} placeholder="0 0 4 * * *" spellcheck="false" required /> <span class="faint">sec min hour day month weekday</span></label>
        {/if}
      </div>

      <label class="check"><input type="checkbox" bind:checked={dlg.s.cleanup} /> Remove the old image after updating</label>
      <label class="check"><input type="checkbox" bind:checked={dlg.s.monitor_only} /> Only check (don't update; for use with notifications)</label>
      <label class="check"><input type="checkbox" bind:checked={dlg.s.label_enable} /> Only containers opted in with a label (otherwise all, except opted-out ones)</label>
      <label class="check"><input type="checkbox" bind:checked={dlg.s.include_stopped} /> Also update stopped containers</label>

      {#if err}<p class="err">{err}</p>{/if}
      <div class="actions">
        <button type="button" onclick={() => (dlg = null)} disabled={busy}>Cancel</button>
        <button type="submit" class="primary" disabled={busy}>{busy ? 'Saving…' : dlg.setup ? 'Create Watchtower' : 'Save'}</button>
      </div>
    </form>
  </div>
{/if}

<style>
  .wt { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 12px 16px; display: flex; flex-direction: column; gap: 10px; }
  .wt.none { border-style: dashed; }
  .head { display: flex; justify-content: space-between; align-items: center; gap: 14px; }
  .head > div { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: 13px; }
  .head strong { font-size: 14px; }
  .acts { display: inline-flex; gap: 6px; flex: none; }
  .cols { display: grid; grid-template-columns: 1.3fr 1fr 1fr; gap: 20px; }
  h4 { margin: 0 0 5px; font-size: 11px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--faint); font-weight: 600; }
  .row { display: flex; align-items: baseline; gap: 9px; font-size: 12.5px; line-height: 1.7; min-width: 0; }
  .row .t { width: 102px; flex: none; }
  .img { font-size: 11.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cols p { margin: 0; font-size: 12.5px; }
  .bad-text { color: var(--bad); }
  .link { all: unset; cursor: pointer; color: var(--accent); font-size: 12.5px; align-self: flex-start; }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .dialog { width: min(520px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; font-size: 13px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  .field { display: flex; flex-direction: column; gap: 8px; }
  .lbl { font-size: 12.5px; color: var(--muted); }
  .inline { flex-direction: row; align-items: center; gap: 8px; font-size: 13px; color: var(--text); }
  .inline input[type='number'] { width: 80px; }
  .inline input.mono { width: 170px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 8px; overflow: hidden; align-self: flex-start; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 6px 14px; font-size: 13px; color: var(--muted); }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }
  .err { color: var(--bad); white-space: pre-wrap; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
