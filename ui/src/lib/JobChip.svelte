<script lang="ts">
  /** A small button for a background job: spinner while it runs, ✓ or ✕ after; opens its pop-up. */
  import type { JobLike } from './jobview.svelte';

  let { job, title = 'Job', onclick }: { job: JobLike; title?: string; onclick: () => void } = $props();
  const name = $derived(job.title || title);
</script>

<button class="jobchip {job.running ? 'run' : job.ok ? 'ok' : 'bad'}" title="Show this job's output" {onclick}>
  {#if job.running}<span class="spin"></span>{:else}<span class="mk">{job.ok ? '✓' : '✕'}</span>{/if}
  {name}{job.running ? '…' : job.ok ? '' : ' failed'}
</button>

<style>
  .jobchip { display: inline-flex; align-items: center; gap: 7px; font-size: 12px; padding: 3px 11px; border-radius: 99px; background: transparent; border: 1px solid var(--border-strong); color: var(--muted); white-space: nowrap; }
  .jobchip.run { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); background: var(--accent-dim); }
  .jobchip.ok .mk { color: var(--ok); }
  .jobchip.bad { color: var(--bad); border-color: color-mix(in srgb, var(--bad) 50%, transparent); }
  .spin { width: 10px; height: 10px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
