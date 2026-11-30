<script lang="ts" module>
  export type ScrubAction = 'check' | 'repair' | 'stop';
</script>

<script lang="ts">
  import { capacity, duration } from './format';
  import type { MdArray } from './types';

  let {
    array,
    compact = false,
    onaction,
    onmember,
    onadd,
    ongrow,
    onstop,
    busy = false,
  }: {
    array: MdArray;
    compact?: boolean;
    onaction?: (a: ScrubAction) => void;
    /** Admin actions on one member device. */
    onmember?: (device: string, op: 'fail' | 'remove' | 'replace') => void;
    /** Open the add / re-add dialog. */
    onadd?: () => void;
    /** Reshape onto spares, or use the members' full size. */
    ongrow?: (kind: 'spares' | 'size') => void;
    /** Stop an inactive (or unused) array. */
    onstop?: () => void;
    busy?: boolean;
  } = $props();

  let menu = $state<string | null>(null);
  /** What can be done with a member in this state. */
  function memberOps(state: string): { op: 'fail' | 'remove' | 'replace'; label: string; danger?: boolean }[] {
    if (state.includes('faulty')) return [{ op: 'remove', label: 'Remove from array' }];
    if (state === 'spare') return [{ op: 'remove', label: 'Remove spare' }, { op: 'fail', label: 'Mark faulty', danger: true }];
    if (state.includes('in_sync')) {
      return [
        { op: 'replace', label: 'Replace with another disk…' },
        { op: 'fail', label: 'Mark faulty', danger: true },
      ];
    }
    return [];
  }

  let spares = $derived(array.members.filter((m) => m.state === 'spare').length);
  let idle = $derived(!array.sync && array.degraded === 0 && array.state !== 'inactive');
  let canReshape = $derived(idle && spares > 0 && ['raid1', 'raid4', 'raid5', 'raid6'].includes(array.level));
  let scrubbing = $derived(array.sync?.action === 'check' || array.sync?.action === 'repair');
  // The kernel keeps the count from the last check/repair until the next one runs.
  let lastRun = $derived(
    !array.sync && array.state !== 'inactive' && (array.last_sync_action === 'check' || array.last_sync_action === 'repair') && array.mismatch_cnt != null
      ? { action: array.last_sync_action, mismatches: array.mismatch_cnt }
      : null,
  );

  let health = $derived.by(() => {
    const a = array;
    if (a.state === 'inactive') return { cls: 'bad', label: 'Inactive' };
    if (a.degraded > 0 && a.sync && ['recovery', 'resync'].includes(a.sync.action)) return { cls: 'warn', label: 'Rebuilding' };
    if (a.degraded > 0) return { cls: 'bad', label: 'Degraded' };
    if (a.sync?.action === 'reshape') return { cls: 'warn', label: 'Reshaping' };
    if (a.sync && a.members.some((m) => m.state.includes('replacement'))) return { cls: 'accent', label: 'Replacing' };
    if (a.sync) return { cls: 'accent', label: a.sync.action === 'check' ? 'Scrubbing' : a.sync.action === 'repair' ? 'Repairing' : 'Syncing' };
    return { cls: 'ok', label: 'Healthy' };
  });

  // Members in device order, then a dashed placeholder for each missing disk.
  let slots = $derived.by(() => {
    const out = [...array.members].sort((a, b) => a.slot - b.slot) as { device: string; state: string }[];
    if (array.state !== 'inactive') {
      // A faulty member still listed stands in its own slot until it's removed.
      const used = array.members.filter((m) => m.state !== 'spare' && m.state !== 'replacement').length;
      for (let i = used; i < array.raid_disks; i++) out.push({ device: '', state: 'missing' });
    }
    return out;
  });

  const memberCls = (s: string) =>
    s.includes('faulty') ? 'bad' : s === 'missing' ? 'missing' : s === 'spare' ? 'spare' : s.includes('in_sync') ? 'ok' : 'warn';
</script>

<svelte:window onclick={() => (menu = null)} onkeydown={(e) => e.key === 'Escape' && (menu = null)} />

<div class="array" class:compact>
  <div class="head">
    <div class="name">
      <strong>/dev/{array.name}</strong>
      <span class="muted">{array.level.toUpperCase()} · {capacity(array.size_bytes)}</span>
    </div>
    <span class="pill {health.cls}">{health.label}</span>
  </div>

  <div class="slots">
    {#each slots as s}
      {@const ops = onmember && s.device ? memberOps(s.state) : []}
      {#if ops.length}
        <div class="slot-wrap">
          <button
            class="slot {memberCls(s.state)}"
            class:open={menu === s.device}
            title="{s.device} · {s.state}"
            onclick={(e) => {
              e.stopPropagation();
              menu = menu === s.device ? null : s.device;
            }}><span>{s.device}</span></button
          >
          {#if menu === s.device}
            <div class="menu" role="menu">
              <div class="menu-head">{s.device} · {s.state.replace('_', ' ')}</div>
              {#each ops as o}
                <button role="menuitem" class:danger={o.danger} disabled={busy} onclick={() => ((menu = null), onmember?.(s.device, o.op))}>{o.label}</button>
              {/each}
            </div>
          {/if}
        </div>
      {:else}
        <div class="slot {memberCls(s.state)}" title="{s.device || 'empty slot'} · {s.state}">
          <span>{s.device || '—'}</span>
        </div>
      {/if}
    {/each}
  </div>

  {#if array.sync}
    <div class="sync">
      <div class="sync-top">
        <span>{array.sync.action} {array.sync.percent.toFixed(1)}%</span>
        <span class="muted num">
          {#if array.sync.speed_kib_s}{(array.sync.speed_kib_s / 1024).toFixed(0)} MiB/s{/if}
          {#if array.sync.finish_minutes} · {duration(array.sync.finish_minutes * 60)} left{/if}
        </span>
      </div>
      <div class="bar {health.cls === 'warn' ? 'warn' : ''}"><span style:width="{array.sync.percent}%"></span></div>
    </div>
  {/if}

  {#if !compact && array.state === 'inactive' && onstop}
    <div class="foot">
      <span class="faint">Not running: usually a leftover from a disk that was once in another array</span>
      <span class="actions"><button class="sm" disabled={busy} onclick={onstop}>Stop array…</button></span>
    </div>
  {/if}

  {#if !compact && array.state !== 'inactive' && (onaction || lastRun)}
    <div class="foot">
      <span class="last">
        {#if lastRun}
          {#if lastRun.mismatches === 0}
            <span class="muted">Last {lastRun.action} found no mismatches</span>
          {:else}
            <span class="warn-text">Last {lastRun.action}: {lastRun.mismatches.toLocaleString()} mismatched sectors</span>
          {/if}
        {:else if !array.sync && array.state !== 'inactive'}
          <span class="faint">No check since boot</span>
        {/if}
      </span>
      {#if onaction && array.state !== 'inactive'}
        <span class="actions">
          {#if ongrow && canReshape}
            <button class="sm primary" disabled={busy} onclick={() => ongrow('spares')} title="Make the spare an active member and grow the array">
              Grow onto {spares} spare{spares > 1 ? 's' : ''}…
            </button>
          {/if}
          {#if ongrow && idle && array.can_grow_size}
            <button class="sm primary" disabled={busy} onclick={() => ongrow('size')} title="Every member has unused space">Use full disk size…</button>
          {/if}
          {#if onadd && !array.sync}
            <button class="sm" class:primary={array.degraded > 0 && !array.sync} disabled={busy} onclick={onadd}>
              {array.degraded > 0 ? 'Rebuild…' : 'Add disk…'}
            </button>
          {/if}
          {#if scrubbing}
            <button class="sm" disabled={busy} onclick={() => onaction('stop')}>Stop {array.sync?.action}</button>
          {:else}
            {#if array.last_sync_action === 'check' && (array.mismatch_cnt ?? 0) > 0}
              <button class="sm" disabled={busy || !!array.sync} onclick={() => onaction('repair')}>Repair</button>
            {/if}
            <button class="sm" disabled={busy || !!array.sync} title={array.sync ? `Busy (${array.sync.action})` : 'Read every stripe and count inconsistencies'} onclick={() => onaction('check')}>Check</button>
          {/if}
        </span>
      {/if}
    </div>
  {/if}
</div>

<style>
  .array { background: var(--bg-2); border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px; display: flex; flex-direction: column; gap: 10px; }
  .head { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .name { display: flex; align-items: baseline; gap: 10px; flex-wrap: wrap; }
  .name strong { font-family: var(--mono); font-size: 13.5px; }
  .name span { font-size: 12.5px; }
  .slots { display: flex; gap: 6px; flex-wrap: wrap; }
  .slot { flex: 1 1 64px; max-width: 120px; padding: 6px 8px; border-radius: 6px; font-family: var(--mono); font-size: 11.5px; text-align: center; border: 1px solid transparent; position: relative; overflow: hidden; }
  .slot span { position: relative; }
  .slot-wrap { flex: 1 1 64px; max-width: 120px; position: relative; display: flex; }
  button.slot { flex: 1; max-width: none; font: inherit; font-family: var(--mono); font-size: 11.5px; cursor: pointer; }
  button.slot:hover, button.slot.open { border-color: currentColor; }
  .menu { position: absolute; top: calc(100% + 4px); left: 0; z-index: 30; min-width: 190px; background: var(--surface-2); border: 1px solid var(--border-strong); border-radius: 9px; padding: 4px; box-shadow: 0 12px 32px rgba(0, 0, 0, 0.45); display: flex; flex-direction: column; }
  .menu-head { font-size: 11.5px; color: var(--faint); padding: 5px 9px 6px; font-family: var(--mono); }
  .menu button { background: transparent; border: 0; text-align: left; padding: 7px 9px; border-radius: 6px; font-size: 13px; }
  .menu button:hover:not(:disabled) { background: var(--surface); }
  .menu button.danger { color: var(--bad); }
  .slot.ok { background: var(--ok-dim); color: var(--ok); }
  .slot.bad { background: var(--bad-dim); color: var(--bad); }
  .slot.warn { background: var(--warn-dim); color: var(--warn); }
  .slot.spare { background: var(--surface-2); color: var(--muted); border-style: dashed; border-color: var(--border-strong); }
  .slot.missing { background: transparent; color: var(--faint); border: 1px dashed var(--border-strong); }
  .sync { display: flex; flex-direction: column; gap: 6px; }
  .sync-top { display: flex; justify-content: space-between; font-size: 12.5px; text-transform: capitalize; }
  .foot { display: flex; align-items: center; justify-content: space-between; gap: 10px; font-size: 12.5px; min-height: 26px; }
  .actions { display: flex; gap: 6px; }
  .warn-text { color: var(--warn); }
  .compact .slot { padding: 4px 6px; }
  .array.compact { padding: 9px 12px; gap: 7px; }
</style>
