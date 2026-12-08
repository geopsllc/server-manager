<script lang="ts">
  /** A node tool job: its steps as a checklist, and its output. */
  import { ApiError, post } from './api';
  import Card from './Card.svelte';
  import Icon from './Icon.svelte';
  import { duration } from './format';
  import type { IceJob } from './types';

  let { job, now, onchange }: { job: IceJob; now: number; onchange: (msg?: { cls: string; text: string }) => void } = $props();

  // Commands whose output is the point: their log is open from the start.
  const READS = ['keys', 'node-id', 'status', 'doctor', 'check', 'backup', 'log-level'];
  let open = $state<boolean | null>(null);
  let showLog = $derived(open ?? (READS.includes(job.args[0]) || job.ok === false || !job.steps.length));
  let busy = $state(false);
  let logEl = $state<HTMLElement>();

  $effect(() => {
    void job.log.length;
    if (logEl && job.running) logEl.scrollTop = logEl.scrollHeight;
  });

  const phase = $derived(job.running ? 'running' : job.ok ? 'done' : 'failed');
  const pill = $derived(job.running ? 'warn' : job.ok ? 'ok' : 'bad');
  const secs = $derived(Math.max(0, now - job.started));
  const elapsed = $derived(job.started ? (secs < 60 ? `${secs}s` : duration(secs)) : '');

  async function act(what: 'cancel' | 'dismiss') {
    if (what === 'cancel' && !confirm(`Stop "${job.title}"? The tool stops where it is; run it again to finish.`)) return;
    busy = true;
    try {
      await post(`/iceroot/${what}`, { user: job.user, network: job.network });
      onchange();
    } catch (e) {
      onchange({ cls: 'bad', text: e instanceof ApiError ? e.message : String(e) });
    } finally {
      busy = false;
    }
  }

  const lineCls = (l: string) => (l.startsWith('==> ') ? 'step' : l.startsWith('error:') || l.startsWith('FAIL') ? 'bad' : l.startsWith('warning:') || l.startsWith('WARN') ? 'warn' : '');
</script>

<Card title={job.title} icon="updates" span={12}>
  {#snippet extra()}
    <span class="pill {pill}">{phase}</span>
    {#if elapsed}<span class="faint small">{job.running ? elapsed : `${elapsed} ago`}</span>{/if}
    {#if job.running}
      <button class="ghost sm" disabled={busy} onclick={() => act('cancel')}>Stop</button>
    {:else}
      <button class="ghost sm" disabled={busy} onclick={() => act('dismiss')}>Dismiss</button>
    {/if}
  {/snippet}
  <div class="cmd mono small"><span class="faint">{job.user}$</span> iceroot-node --network {job.network} {job.args.join(' ')}</div>
  {#if job.steps.length}
    <ol class="steps">
      {#each job.steps as s}
        <li class={s.state}>
          <span class="mark">{#if s.state === 'running'}<span class="spin"></span>{:else if s.state === 'done'}✓{:else if s.state === 'warn'}!{:else}✕{/if}</span>
          {s.title}
        </li>
      {/each}
    </ol>
  {/if}
  {#if !job.running && job.ok === false}
    <p class="bad-text small">{job.exit == null ? 'The job stopped before it finished.' : `Failed (exit ${job.exit}); the log says why.`}</p>
  {/if}
  {#if job.log.length}
    <button class="link small" onclick={() => (open = !showLog)}>
      <Icon name="chevron" size={12} />{showLog ? 'Hide' : 'Show'} output ({job.log.length} line{job.log.length === 1 ? '' : 's'})
    </button>
    {#if showLog}
      <div class="log" bind:this={logEl}>{#each job.log as l}<div class={lineCls(l)}>{l || ' '}</div>{/each}</div>
    {/if}
  {/if}
</Card>

<style>
  .cmd { color: var(--muted); margin-bottom: 8px; overflow-wrap: anywhere; }
  .small { font-size: 12px; }
  .faint { color: var(--faint); }
  .mono { font-family: var(--mono); }
  .bad-text { color: var(--bad); margin: 6px 0 0; }
  .steps { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 5px; font-size: 13px; }
  .steps li { display: flex; align-items: center; gap: 9px; color: var(--muted); }
  .steps li.running { color: var(--text); }
  .steps li.done .mark { color: var(--ok); }
  .steps li.warn .mark { color: var(--warn); }
  .steps li.failed { color: var(--bad); }
  .mark { width: 16px; display: inline-grid; place-items: center; font-weight: 700; flex: none; }
  .spin { width: 11px; height: 11px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .link { all: unset; cursor: pointer; color: var(--accent); display: inline-flex; align-items: center; gap: 4px; margin-top: 10px; }
  .log { font-family: var(--mono); font-size: 12px; line-height: 1.5; background: var(--bg-2); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; margin-top: 8px; max-height: 320px; overflow: auto; white-space: pre-wrap; color: var(--muted); }
  .log .step { color: var(--accent); }
  .log .warn { color: var(--warn); }
  .log .bad { color: var(--bad); }
</style>
