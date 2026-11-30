<script lang="ts">
  import { ApiError, api, post } from './api';
  import Chart from './Chart.svelte';
  import Icon from './Icon.svelte';
  import { age, ago, capacity, diskKind, healthCls, healthLabel, shortModel } from './format';
  import type { Disk, SmartSample } from './types';

  let {
    disk,
    admin,
    onClose,
    onChanged,
  }: { disk: Disk; admin: boolean; onClose: () => void; onChanged: () => void } = $props();

  let history = $state<SmartSample[] | null>(null);
  let busy = $state(false);
  let error = $state('');
  let showAttrs = $state(false);

  let s = $derived(disk.smart);
  let nvme = $derived(disk.transport === 'nvme');

  $effect(() => {
    const name = disk.name;
    history = null;
    api<SmartSample[]>(`/disks/${encodeURIComponent(name)}/history`)
      .then((h) => (history = h))
      .catch(() => (history = []));
  });

  // Charts: last 30 days.
  let recent = $derived((history ?? []).filter((h) => h.t_ms > Date.now() - 30 * 86400_000));
  let recentT = $derived(recent.map((h) => h.t_ms));
  let span = $derived(recent.length > 1 ? Math.round((recent[recent.length - 1].t_ms - recent[0].t_ms) / 86400_000) : 0);

  async function test(kind: 'short' | 'long' | 'abort') {
    busy = true;
    error = '';
    try {
      await post(`/disks/${encodeURIComponent(disk.name)}/test/${kind}`);
      onChanged();
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  const tbw = (b: number | null | undefined) => (b == null ? '—' : b >= 1e13 ? `${Math.round(b / 1e12)} TB` : `${(b / 1e12).toFixed(1)} TB`);
  const dw = (b: number | null | undefined, size: number) => (b == null || !size ? '—' : (b / size).toFixed(1));
  const fmt = (v: number | null | undefined, suffix = '') => (v == null ? '—' : `${v.toLocaleString()}${suffix}`);
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onClose()} />

<div class="drawer" role="dialog" aria-label="Disk {disk.name}">
  <header>
    <div class="title">
      <div class="row">
        <h2 class="mono">/dev/{disk.name}</h2>
        {#if disk.standby}<span class="pill plain">asleep</span>{/if}
        <span class="pill {healthCls(disk.health)}">{healthLabel(disk.health)}</span>
      </div>
      <p class="muted">{shortModel(disk.model)} · {capacity(disk.size_bytes)} · {diskKind(disk)}</p>
      <p class="faint mono small">{disk.model} · S/N {disk.serial || '—'}{#if s} · SMART read {ago(s.updated_ms)}{/if}</p>
    </div>
    <button class="ghost sm" onclick={onClose} aria-label="Close"><Icon name="x" size={16} /></button>
  </header>

  <div class="body">
    {#if disk.issues.length}
      <section class="issues">
        {#each disk.issues as i}
          <div class="issue {healthCls(i.level)}"><Icon name="alert" size={15} /><span>{i.text}</span></div>
        {/each}
      </section>
    {/if}

    {#if s}
      <section class="grid">
        <div><span>Overall</span><strong class:bad={s.passed === false}>{s.passed == null ? '—' : s.passed ? 'Passed' : 'FAILED'}</strong></div>
        <div><span>Temperature</span><strong class="num">{fmt(s.temperature_c, '°C')}</strong></div>
        <div><span>Powered on</span><strong class="num">{age(s.power_on_hours)}</strong></div>
        <div><span>Power cycles</span><strong class="num">{fmt(s.power_cycles)}</strong></div>
        {#if nvme}
          <div title={s.nvme_wear_suspect ? `The drive reports ${s.nvme_percentage_used}% of its rated endurance used, but only ${tbw(s.nvme_data_written)} has been written to it (${dw(s.nvme_data_written, disk.size_bytes)} full drive writes, where even budget SSDs are rated for ~200). The counter is wrong (a known firmware bug), so it isn't counted as wear.` : 'Share of the write rating (TBW) used up. Drives usually keep working well past 100%.'}>
            <span>Endurance used</span>
            <strong class="num" class:warn={(s.nvme_percentage_used ?? 0) >= 80 && !s.nvme_wear_suspect}>{fmt(s.nvme_percentage_used, '%')}</strong>
            {#if s.nvme_data_written != null}<small class="suspect">{tbw(s.nvme_data_written)} written</small>{/if}
          </div>
          <div><span>Spare</span><strong class="num">{fmt(s.nvme_available_spare, '%')} <small class="faint">min {fmt(s.nvme_spare_threshold, '%')}</small></strong></div>
          <div><span>Media errors</span><strong class="num" class:warn={(s.nvme_media_errors ?? 0) > 0}>{fmt(s.nvme_media_errors)}</strong></div>
          <div><span>Unsafe shutdowns</span><strong class="num">{fmt(s.nvme_unsafe_shutdowns)}</strong></div>
        {:else}
          <div><span>Reallocated</span><strong class="num" class:warn={(s.reallocated ?? 0) > 0}>{fmt(s.reallocated)}</strong></div>
          <div><span>Pending</span><strong class="num" class:bad={(s.pending ?? 0) > 0}>{fmt(s.pending)}</strong></div>
          <div><span>Uncorrectable</span><strong class="num" class:bad={(s.offline_uncorrectable ?? 0) > 0}>{fmt(s.offline_uncorrectable)}</strong></div>
          <div><span>CRC errors</span><strong class="num">{fmt(s.crc_errors)}</strong></div>
        {/if}
      </section>

      <section>
        <h3>Trends <span class="faint">{span ? `last ${span} days` : ''}</span></h3>
        {#if history === null}
          <p class="muted">Loading…</p>
        {:else if recent.length < 2}
          <p class="muted">History builds up hourly; check back later.</p>
        {:else}
          <div class="charts">
            <div>
              <div class="clabel"><span class="dot t"></span>Temperature</div>
              <Chart series={[{ values: recent.map((h) => h.temperature_c ?? 0), color: 'var(--accent)' }]} t={recentT} height={70} zero={false} yTicks={3} xTicks={4} format={(v) => `${v}°C`} />
            </div>
            {#if nvme}
              <div>
                <div class="clabel"><span class="dot w"></span>Endurance used</div>
                <Chart series={[{ values: recent.map((h) => h.nvme_percentage_used ?? 0), color: 'var(--accent-2)' }]} t={recentT} height={70} max={100} yTicks={2} xTicks={4} format={(v) => `${v}%`} />
              </div>
            {:else}
              <div>
                <div class="clabel"><span class="dot r"></span>Reallocated <span class="dot p"></span>Pending</div>
                <Chart
                  series={[
                    { values: recent.map((h) => h.reallocated ?? 0), color: 'var(--warn)' },
                    { values: recent.map((h) => h.pending ?? 0), color: 'var(--bad)' },
                  ]}
                  t={recentT}
                  height={70}
                  minTop={4}
                  yTicks={2}
                  xTicks={4}
                  format={(v) => String(v)}
                />
              </div>
            {/if}
          </div>
        {/if}
      </section>

      <section>
        <h3>Self-tests</h3>
        {#if s.test_running}
          <div class="running">
            <span>{s.test_running.kind} test running{s.test_running.remaining_percent != null ? `, ${s.test_running.remaining_percent}% left` : ''}</span>
            <div class="bar"><span style:width="{100 - (s.test_running.remaining_percent ?? 50)}%"></span></div>
          </div>
        {/if}
        {#if admin}
          <div class="actions">
            {#if s.test_running}
              <button class="sm danger" disabled={busy} onclick={() => test('abort')}>Abort test</button>
            {:else}
              <button class="sm" disabled={busy || disk.standby} onclick={() => test('short')}>Run short test</button>
              <button class="sm" disabled={busy || disk.standby} onclick={() => test('long')}>Run long test</button>
              <span class="faint small">Short: ~2 min. Long: hours; reads the whole disk.</span>
            {/if}
          </div>
          {#if error}<p class="err">{error}</p>{/if}
        {/if}
        {#if s.tests.length}
          <table>
            <thead><tr><th>Test</th><th>Result</th><th class="right">At age</th></tr></thead>
            <tbody>
              {#each s.tests as t}
                <tr>
                  <td>{t.kind}</td>
                  <td class:bad={!t.passed}>{t.status}</td>
                  <td class="right num muted">{age(t.lifetime_hours)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        {:else}
          <p class="muted">No self-tests logged.</p>
        {/if}
      </section>

      {#if s.attributes.length}
        <section>
          <button class="ghost sm toggle" onclick={() => (showAttrs = !showAttrs)}>
            {showAttrs ? 'Hide' : 'Show'} all SMART attributes ({s.attributes.length})
          </button>
          {#if showAttrs}
            <table class="attrs">
              <thead><tr><th>ID</th><th>Attribute</th><th class="right">Value</th><th class="right">Worst</th><th class="right">Thresh</th><th class="right">Raw</th></tr></thead>
              <tbody>
                {#each s.attributes as a}
                  <tr class:failed={a.failed}>
                    <td class="num faint">{a.id}</td>
                    <td>{a.name}</td>
                    <td class="right num">{a.value}</td>
                    <td class="right num muted">{a.worst}</td>
                    <td class="right num muted">{a.thresh}</td>
                    <td class="right num mono">{a.raw}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/if}
        </section>
      {/if}
    {:else}
      <p class="muted">
        {disk.standby
          ? 'This disk has been asleep since the server manager started, so SMART has not been read yet (reading it would spin the disk up). It will be read the next time the disk is awake.'
          : 'No SMART data available for this disk.'}
      </p>
    {/if}
  </div>
</div>

<style>
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(620px, 94vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.45); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  header { display: flex; justify-content: space-between; gap: 12px; padding: 18px 20px 14px; border-bottom: 1px solid var(--border); }
  .row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  header p { margin: 4px 0 0; font-size: 13px; }
  .small { font-size: 11.5px; }
  .body { flex: 1; overflow-y: auto; padding: 16px 20px 32px; display: flex; flex-direction: column; gap: 22px; }
  h3 { font-size: 13px; font-weight: 600; margin: 0 0 10px; }
  .issues { display: flex; flex-direction: column; gap: 6px; }
  .issue { display: flex; gap: 9px; align-items: flex-start; padding: 9px 11px; border-radius: 8px; background: var(--surface); color: var(--muted); font-size: 13px; }
  .issue :global(svg) { margin-top: 1px; }
  .issue.warn { background: var(--warn-dim); color: var(--warn); }
  .issue.bad { background: var(--bad-dim); color: var(--bad); }
  .grid { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; }
  .grid div { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; display: flex; flex-direction: column; min-width: 0; }
  .grid span { font-size: 11px; color: var(--faint); }
  .grid strong { font-size: 15px; font-weight: 600; white-space: nowrap; }
  .grid small { font-size: 11px; font-weight: 400; }
  .grid .suspect { color: var(--muted); margin-top: 2px; }
  .warn { color: var(--warn); }
  .bad { color: var(--bad); }
  .charts { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
  .clabel { font-size: 12px; color: var(--muted); margin-bottom: 6px; display: flex; align-items: center; gap: 6px; }
  .dot { width: 8px; height: 8px; border-radius: 2px; display: inline-block; }
  .dot.t { background: var(--accent); }
  .dot.w { background: var(--accent-2); }
  .dot.r { background: var(--warn); }
  .dot.p { background: var(--bad); margin-left: 6px; }
  .running { display: flex; flex-direction: column; gap: 6px; font-size: 13px; color: var(--accent); margin-bottom: 10px; text-transform: capitalize; }
  .actions { display: flex; gap: 8px; align-items: center; margin-bottom: 10px; flex-wrap: wrap; }
  .err { color: var(--bad); font-size: 13px; margin: 0 0 8px; }
  table { font-size: 13px; }
  .right { text-align: right; }
  td.bad { color: var(--bad); }
  .toggle { padding-left: 0; }
  .attrs { margin-top: 8px; }
  .attrs td, .attrs th { padding: 6px 8px; }
  tr.failed td { color: var(--bad); }
  p { margin: 0; }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
  @media (max-width: 640px) { .grid { grid-template-columns: repeat(2, 1fr); } .charts { grid-template-columns: 1fr; } }
</style>
