<script lang="ts">
  /** A node tool job in a pop-up: its steps as a checklist beside the full output, live.
   * Closing leaves a running job running; closing a finished one clears it. */
  import { ApiError, post } from './api';
  import Icon from './Icon.svelte';
  import { duration } from './format';
  import type { IceJob } from './types';

  let {
    job,
    user,
    network,
    now,
    onclose,
    onchange,
    base = '/iceroot',
    command,
    label,
  }: {
    job: IceJob | undefined;
    user: string;
    network: string;
    now: number;
    onclose: () => void;
    onchange: (msg?: { cls: string; text: string }) => void;
    /** The API the job's stop and dismiss go to. */
    base?: string;
    /** The command line shown for the job's arguments (default: root-control's). */
    command?: (args: string[]) => string;
    /** Shown after the user in the title (default: the network). */
    label?: string;
  } = $props();

  let busy = $state(false);
  let logEl = $state<HTMLElement>();
  let follow = $state(true);

  $effect(() => {
    void job?.log.length;
    if (logEl && follow) logEl.scrollTop = logEl.scrollHeight;
  });
  function onScroll() {
    if (logEl) follow = logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 24;
  }

  const phase = $derived(!job ? 'starting' : job.running ? 'running' : job.ok ? 'done' : 'failed');
  const pill = $derived(!job || job.running ? 'warn' : job.ok ? 'ok' : 'bad');
  const secs = $derived(job?.started ? Math.max(0, now - job.started) : 0);
  const elapsed = $derived(job?.started ? (secs < 60 ? `${secs}s` : duration(secs)) : '');

  async function cancel() {
    if (!job || !confirm(`Stop "${job.title}"? The tool stops where it is; run it again to finish.`)) return;
    busy = true;
    try {
      await post(`${base}/cancel`, { user, network });
      onchange();
    } catch (e) {
      onchange({ cls: 'bad', text: e instanceof ApiError ? e.message : String(e) });
    } finally {
      busy = false;
    }
  }

  async function close() {
    if (job && !job.running) {
      try {
        await post(`${base}/dismiss`, { user, network });
      } catch {
        /* it stays listed; nothing to tell */
      }
      onchange();
    }
    onclose();
  }

  /** The command line the job runs, as the account would type it. */
  function cmdline(args: string[]): string {
    if (command) return command(args);
    const rc = (a: string[]) => `~/root-control/root-control --network ${network} ${a.join(' ')}`.trim();
    if (args[0] === 'tbw-install') {
      const env = [`TBW_VALIDATOR=${args[1]}`, args[2] !== '-' ? `TBW_API=${args[2]}` : '', args[3] !== '-' ? `TBW_KEEP=${args[3]}` : ''].filter(Boolean).join(' ');
      return `curl -fsSL https://raw.githubusercontent.com/geopsllc/root-tbw/main/install.sh | ${env} bash -s -- --rootless -y`;
    }
    if (args[0] === 'tbw') return args[1] === 'apply' ? 'root-tbw check && root-tbw reload' : args[1] === 'logs' ? 'root-tbw logs -n 200' : `root-tbw ${args[1]}`;
    if (args[0] !== 'tool-install') return rc(args);
    const clone = 'git clone https://github.com/geopsllc/root-control ~/root-control && ~/root-control/root-control alias';
    return args.length > 1 ? `${clone} && ${rc(args.slice(1))}` : clone;
  }
  const lineCls = (l: string) => (l.startsWith('==> ') ? 'step' : l.startsWith('error:') || l.startsWith('FAIL') ? 'bad' : l.startsWith('warning:') || l.startsWith('WARN') ? 'warn' : '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && close()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && close()}>
  <div class="panel">
    <div class="head">
      <div class="title"><Icon name="updates" size={16} /> {job?.title ?? 'Starting…'} <span class="faint">· {user} · {label ?? network}</span></div>
      <span class="pill {pill}">{phase}</span>
      {#if elapsed}<span class="faint small">{job?.running ? elapsed : `${elapsed} ago`}</span>{/if}
      {#if job?.running}<button class="ghost sm" disabled={busy} onclick={cancel}>Stop</button>{/if}
      <button class="ghost sm" onclick={close}><Icon name="x" size={15} /> Close</button>
    </div>
    <div class="cmd mono small"><span class="faint">{user}$</span> {cmdline(job?.args ?? [])}</div>
    <div class="main">
      {#if job?.steps.length}
        <ol class="steps">
          {#each job.steps as s}
            <li class={s.state}>
              <span class="mark">{#if s.state === 'running'}<span class="spin"></span>{:else if s.state === 'done'}✓{:else if s.state === 'warn'}!{:else}✕{/if}</span>
              <span>{s.title}</span>
            </li>
          {/each}
        </ol>
      {/if}
      <div class="body" bind:this={logEl} onscroll={onScroll}>
        {#if !job}
          <div class="faint">Starting the job…</div>
        {:else if !job.log.length}
          <div class="faint">{job.running ? 'No output yet.' : 'No output.'}</div>
        {:else}
          {#each job.log as l}<div class={lineCls(l)}>{l || ' '}</div>{/each}
        {/if}
      </div>
    </div>
    <div class="foot small">
      {#if job && !job.running && job.ok === false}
        <span class="bad-text">{job.exit == null ? 'The job stopped before it finished.' : `Failed (exit ${job.exit}); the output says why.`}</span>
      {:else if job?.running}
        <span class="faint">Closing this leaves the job running; reopen it from the node's header.</span>
      {:else if job}
        <span class="ok-text">Finished.</span>
      {/if}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .panel { width: min(1100px, calc(100vw - 40px)); height: min(720px, calc(100vh - 60px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; display: flex; flex-direction: column; overflow: hidden; }
  .head { display: flex; align-items: center; gap: 10px; padding: 10px 14px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .title { display: flex; align-items: center; gap: 7px; font-weight: 600; font-size: 14px; margin-right: auto; min-width: 0; }
  .title :global(svg) { color: var(--accent); }
  .head button { display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; }
  .cmd { color: var(--muted); padding: 8px 14px; border-bottom: 1px solid var(--border); overflow-wrap: anywhere; }
  .main { flex: 1; min-height: 0; display: flex; }
  .steps { list-style: none; margin: 0; padding: 12px 14px; display: flex; flex-direction: column; gap: 7px; font-size: 13px; width: 260px; flex: none; overflow: auto; border-right: 1px solid var(--border); }
  .steps li { display: flex; align-items: flex-start; gap: 9px; color: var(--muted); }
  .steps li.running { color: var(--text); }
  .steps li.done .mark { color: var(--ok); }
  .steps li.warn .mark { color: var(--warn); }
  .steps li.failed { color: var(--bad); }
  .mark { width: 16px; height: 18px; display: inline-grid; place-items: center; font-weight: 700; flex: none; }
  .spin { width: 11px; height: 11px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .body { flex: 1; min-width: 0; overflow: auto; padding: 8px 14px; font-family: var(--mono); font-size: 12px; line-height: 1.55; background: var(--bg-2); color: var(--muted); white-space: pre-wrap; overflow-wrap: anywhere; }
  .body .step { color: var(--accent); }
  .body .warn { color: var(--warn); }
  .body .bad { color: var(--bad); }
  .foot { padding: 8px 14px; border-top: 1px solid var(--border); min-height: 18px; }
  .small { font-size: 12px; }
  .faint { color: var(--faint); font-weight: 400; }
  .mono { font-family: var(--mono); }
  .bad-text { color: var(--bad); }
  .ok-text { color: var(--ok); }
</style>
