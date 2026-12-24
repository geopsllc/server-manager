<script lang="ts">
  /** A background job's output in a pop-up, live. Closing it leaves the job running. */
  import Icon from './Icon.svelte';
  import { duration } from './format';
  import type { JobLike } from './jobview.svelte';

  let { job, title = 'Job', onclose }: { job: JobLike | undefined; title?: string; onclose: () => void } = $props();

  let now = $state(Math.floor(Date.now() / 1000));

  $effect(() => {
    const t = setInterval(() => (now = Math.floor(Date.now() / 1000)), 1000);
    return () => clearInterval(t);
  });
  const phase = $derived(!job ? 'starting' : job.running ? 'running' : job.ok ? 'done' : 'failed');
  const pill = $derived(!job || job.running ? 'warn' : job.ok ? 'ok' : 'bad');
  const secs = $derived(job?.started ? Math.max(0, now - job.started) : 0);
  const elapsed = $derived(job?.started ? (secs < 60 ? `${secs}s` : duration(secs)) : '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="panel">
    <div class="head">
      <div class="title"><Icon name="updates" size={16} /> {job?.title || title}</div>
      <span class="pill {pill}">{phase}</span>
      {#if elapsed}<span class="faint small">{job?.running ? elapsed : `${elapsed} ago`}</span>{/if}
      <button class="ghost sm" onclick={onclose}><Icon name="x" size={15} /> Close</button>
    </div>
    <div class="body">
      {#if job}
        <!-- xterm.js is big: loaded when a job is shown. -->
        {#key job.started}
          {#await import('./JobTerminal.svelte') then m}<m.default job={{ kind: 'software' }} />{/await}
        {/key}
      {/if}
    </div>
    <div class="foot small">
      {#if job && !job.running && job.ok === false}
        <span class="bad-text">{job.log.at(-1) || 'Failed; the output says why.'}</span>
      {:else if job && !job.running}
        <span class="ok-text">Finished.</span>
      {:else}
        <span class="faint">{job ? 'It keeps running if you close this window.' : 'Starting…'}</span>
      {/if}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .panel { width: min(1000px, calc(100vw - 40px)); height: min(700px, calc(100vh - 60px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; display: flex; flex-direction: column; overflow: hidden; }
  .head { display: flex; align-items: center; gap: 10px; padding: 10px 14px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .head button { display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; }
  .title { display: flex; align-items: center; gap: 7px; font-weight: 600; font-size: 14px; margin-right: auto; min-width: 0; }
  .title :global(svg) { color: var(--accent); }
  .body { flex: 1; min-height: 0; display: flex; background: var(--bg-2); }
  .foot { padding: 8px 14px; border-top: 1px solid var(--border); min-height: 18px; }
  .small { font-size: 12px; }
  .faint { color: var(--faint); font-weight: 400; }
  .bad-text { color: var(--bad); }
  .ok-text { color: var(--ok); }
</style>
