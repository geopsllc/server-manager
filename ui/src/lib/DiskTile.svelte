<script lang="ts">
  import { age, capacity, diskKind, healthCls, healthLabel, shortModel } from './format';
  import type { Disk } from './types';

  let { disk, onclick, compact = false }: { disk: Disk; onclick?: () => void; compact?: boolean } = $props();

  let s = $derived(disk.smart);
  let nvme = $derived(disk.transport === 'nvme');
  let temp = $derived(s?.temperature_c ?? null);
  let tempCls = $derived(
    temp == null ? '' : disk.rotational ? (temp >= 55 ? 'bad' : temp >= 48 ? 'warn' : '') : temp >= 75 ? 'bad' : temp >= 65 ? 'warn' : '',
  );
</script>

<button class="tile {healthCls(disk.health)}" class:compact {onclick} type="button">
  <div class="top">
    <span class="name mono">{disk.name}{#if compact}<span class="cap">{capacity(disk.size_bytes)}</span>{/if}</span>
    {#if disk.standby}
      <span class="pill plain sleep" title="Asleep; SMART is read when it wakes">asleep</span>
    {:else if compact}
      <span class="dot {healthCls(disk.health)}" title={healthLabel(disk.health)}></span>
    {:else}
      <span class="pill {healthCls(disk.health)}">{healthLabel(disk.health)}</span>
    {/if}
  </div>
  <div class="model" title={disk.model}>
    {disk.model ? shortModel(disk.model) : 'Unknown model'}
  </div>
  <div class="meta muted">
    {capacity(disk.size_bytes)} · {diskKind(disk)}
    {#each disk.arrays as a}<span class="chip mono">{a}</span>{/each}
  </div>

  {#if !compact}
    <div class="stats">
      <div><span>Temp</span><strong class="num {tempCls}">{temp != null ? `${temp}°C` : '—'}</strong></div>
      <div><span>Age</span><strong class="num">{age(s?.power_on_hours)}</strong></div>
      {#if nvme}
        <div><span>Wear</span><strong class="num" class:warn={(s?.nvme_percentage_used ?? 0) >= 80 && !s?.nvme_wear_suspect}>{s?.nvme_percentage_used != null ? `${s.nvme_percentage_used}%` : '—'}</strong></div>
      {:else}
        <div><span>Realloc / pend</span><strong class="num" class:warn={(s?.reallocated ?? 0) > 0} class:bad={(s?.pending ?? 0) > 0}>{s ? `${s.reallocated ?? '—'} / ${s.pending ?? '—'}` : '—'}</strong></div>
      {/if}
    </div>
    {#if s?.test_running}
      <div class="testing">
        <span>Self-test running{s.test_running.remaining_percent != null ? ` · ${s.test_running.remaining_percent}% left` : ''}</span>
        <div class="bar"><span style:width="{100 - (s.test_running.remaining_percent ?? 50)}%"></span></div>
      </div>
    {:else if disk.issues[0] && disk.health !== 'ok'}
      <div class="issue {healthCls(disk.issues[0].level)}">{disk.issues[0].text}{#if disk.issues.length > 1}<span class="faint"> · +{disk.issues.length - 1} more</span>{/if}</div>
    {/if}
  {:else}
    <div class="cfoot">
      <span class="ctemp num {tempCls}">{temp != null ? `${temp}°C` : '—'}</span>
      <span class="chealth {healthCls(disk.health)}">{disk.standby ? '' : healthLabel(disk.health)}</span>
    </div>
  {/if}
</button>

<style>
  .tile {
    all: unset; box-sizing: border-box; cursor: pointer;
    display: flex; flex-direction: column; gap: 6px; min-width: 0;
    background: var(--bg-2); border: 1px solid var(--border); border-left: 3px solid var(--border-strong);
    border-radius: 10px; padding: 12px 14px;
    transition: border-color 0.15s, background 0.15s, transform 0.15s;
  }
  .tile:hover { background: #1c1e22; border-color: var(--border-strong); }
  .tile:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .tile.ok { border-left-color: var(--ok); }
  .tile.warn { border-left-color: var(--warn); }
  .tile.bad { border-left-color: var(--bad); background: linear-gradient(90deg, rgba(255, 107, 107, 0.06), transparent 40%), var(--bg-2); }
  .top { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .top { min-width: 0; }
  .name { font-size: 14px; font-weight: 600; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name .cap { font-family: Inter, ui-sans-serif, system-ui, sans-serif; font-size: 12px; font-weight: 400; color: var(--muted); margin-left: 8px; }
  .dot { flex: none; width: 8px; height: 8px; border-radius: 50%; background: var(--faint); }
  .dot.ok { background: var(--ok); box-shadow: 0 0 0 3px rgba(80, 200, 120, 0.15); }
  .dot.warn { background: var(--warn); box-shadow: 0 0 0 3px rgba(255, 190, 80, 0.18); }
  .dot.bad { background: var(--bad); box-shadow: 0 0 0 3px rgba(255, 107, 107, 0.2); }
  .model { font-size: 12.5px; color: var(--text); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .meta { font-size: 12px; display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .chip { font-size: 11px; padding: 0 6px; border-radius: 4px; background: var(--accent-dim); color: var(--accent); }
  .sleep { color: var(--faint); }
  .stats { display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; margin-top: 4px; }
  .stats div { display: flex; flex-direction: column; min-width: 0; }
  .stats span { font-size: 11px; color: var(--faint); white-space: nowrap; }
  .stats strong { font-size: 14px; font-weight: 600; }
  .stats strong.warn, .ctemp.warn, .issue.warn { color: var(--warn); }
  .stats strong.bad, .ctemp.bad, .issue.bad { color: var(--bad); }
  .issue { font-size: 12.5px; margin-top: 2px; line-height: 1.35; }
  .issue:not(.warn):not(.bad) { color: var(--muted); }
  .testing { font-size: 12px; color: var(--accent); display: flex; flex-direction: column; gap: 5px; margin-top: 2px; }
  .compact { padding: 10px 12px; gap: 3px; }
  .compact .model { font-size: 12px; color: var(--muted); }
  .cfoot { display: flex; justify-content: space-between; align-items: baseline; gap: 6px; margin-top: 2px; min-width: 0; }
  .ctemp { font-size: 13px; font-weight: 600; }
  .chealth { font-size: 11.5px; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .chealth.warn { color: var(--warn); }
  .chealth.bad { color: var(--bad); }
  .tile.compact .meta { display: none; }
</style>
