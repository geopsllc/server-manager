<script lang="ts">
  /** Compact vertical bar gauge: value on top, bar filling from the bottom, label below. */
  import { heatColor } from './format';

  let {
    value,
    height = 96,
    label = '',
  }: { value: number; height?: number; label?: string } = $props();

  let v = $derived(Math.max(0, Math.min(100, value || 0)));
</script>

<div class="gauge">
  <strong class="num" style:color={heatColor(v)}>{v.toFixed(0)}<small>%</small></strong>
  <div class="bar" style:height="{height}px">
    <span class="heat-y" style:height="{v}%" style:--p={Math.max(v, 1)}></span>
  </div>
  {#if label}<em>{label}</em>{/if}
</div>

<style>
  .gauge { flex: none; width: 44px; display: flex; flex-direction: column; align-items: center; gap: 6px; }
  strong { font-size: 16px; font-weight: 600; letter-spacing: -0.02em; line-height: 1; }
  small { font-size: 10.5px; color: var(--muted); margin-left: 1px; }
  .bar { width: 14px; border-radius: 7px; background: var(--surface-2); display: flex; align-items: flex-end; overflow: hidden; }
  .bar span { width: 100%; min-height: 3px; border-radius: 7px; transition: height 0.25s linear; }
  em { font-style: normal; font-size: 9.5px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.06em; }
</style>
