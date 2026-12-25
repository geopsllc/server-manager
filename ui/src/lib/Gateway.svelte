<script lang="ts">
  /** ark-gateway, the indexer behind explorers and wallets: health, delay, streams, history
   * and its newest blocks, from `ark-gateway status --json`. One per server. */
  import Card from './Card.svelte';
  import { ago as since, bytes, duration } from './format';
  import type { MsGateway } from './types';

  let {
    gw,
    now,
    admin = false,
    busy = false,
    old = false,
    run,
    onlogs,
  }: {
    gw: MsGateway;
    now: number;
    admin?: boolean;
    /** A root job runs: the buttons wait. */
    busy?: boolean;
    /** What the page shows is old: new values are on their way. */
    old?: boolean;
    /** Run `ark-gateway ACTION` as a job. */
    run?: (action: string, ask?: string) => void;
    onlogs?: () => void;
  } = $props();

  let s = $derived(gw.status);
  const updating = $derived(old || (gw.updating && (!!s || !!gw.error)));
  const active = $derived(s?.service.state === 'active');
  const cls = $derived(!s?.ok ? 'bad' : s.problems.length ? 'warn' : 'ok');
  const state = $derived(!s ? 'unknown' : active && !s.ok ? 'not serving' : s.service.state);
  const current = $derived(!!gw.latest && !gw.update && !gw.update_error);
  const verTitle = $derived(gw.update_error ? `Update check failed: ${gw.update_error}` : gw.update_at ? `Checked ${since(gw.update_at * 1000)}` : '');

  const num = (v: number) => v.toLocaleString();
  const secs = (ms: number) => Math.max(0, now - Math.floor(ms / 1000));
  const ago = (ms: number) => (secs(ms) < 90 ? `${secs(ms)}s ago` : `${duration(secs(ms))} ago`);
  const days = (ms: number) => Math.floor(secs(ms) / 86400);
  const short = (a: string) => (a.length > 14 ? `${a.slice(0, 6)}…${a.slice(-4)}` : a);
</script>

<Card title="Indexer" icon="storage" span={12} {updating}>
  {#snippet extra()}
    {#if s && gw.update && admin && run}<button class="pill warn upd" disabled={busy} title="Update ark-gateway; config and data stay · {verTitle}" onclick={() => run('update')}>Update {s.installed} → {gw.latest}</button>
    {:else if s && gw.update}<span class="pill warn" title={verTitle}>ark-gateway {s.installed} → {gw.latest}</span>
    {:else if s}<span class="pill {current ? 'ok' : ''}" title={verTitle}>ark-gateway {s.installed}{current ? ' · current' : ''}</span>{/if}
  {/snippet}
  {#if gw.error && !updating}<p class="bad-text small">{gw.error}</p>{/if}
  {#if s}
    <div class="cols">
      <div>
        <div class="vhead">
          <span class="pill {updating ? '' : cls}" title={updating ? '' : s.problems.join('\n')}>{updating ? 'updating…' : state}</span>
          {#if active && s.service.started}<span class="faint small">up {duration(secs(s.service.started))}</span>{/if}
          {#if s.service.restarts}<span class="warn-text small">{s.service.restarts} restart{s.service.restarts === 1 ? '' : 's'}</span>{/if}
        </div>
        {#if !updating}
          {#each s.problems as p}<p class="small {s.ok ? 'warn-text' : 'bad-text'}">{p}</p>{/each}
        {/if}
        <dl>
          {#if s.block.number != null}
            <dt>Block</dt><dd title={s.block.round != null ? `Round ${num(s.block.round)}` : ''}>{num(s.block.number)}{#if !updating && s.recent[0]?.number === s.block.number && s.recent[0].at}{' · '}{ago(s.recent[0].at)}{:else if !updating && s.block.age_s != null}{' · '}{s.block.age_s}s ago{/if}</dd>
          {/if}
          {#if s.block.lag_ms != null}
            <dt>Delay</dt><dd title="From the block's time to its arrival here. Blocks since the start: {num(s.source.pushed ?? 0)} pushed by the node, {num(s.source.polled ?? 0)} polled">{(s.block.lag_ms / 1000).toFixed(2)} s · {s.source.last === 'webhook' ? 'pushed' : s.source.last === 'rpc' ? 'polled' : 'starting'}</dd>
          {/if}
          {#if s.streams.open != null}
            <dt>Streams</dt><dd title="Open explorer pages and wallets; at most {s.streams.peak ?? '—'} at once since the start" class:warn-text={s.streams.max != null && s.streams.open >= s.streams.max}>{s.streams.open} open{s.streams.max != null ? ` of ${s.streams.max}` : ''}</dd>
          {/if}
          {#if s.history.since != null}
            <dt>History</dt><dd title="From block {num(s.history.from ?? 0)}; it keeps {s.history.keep_days ?? '—'} days">{days(s.history.since)} day{days(s.history.since) === 1 ? '' : 's'}{s.history.db_bytes != null ? ` · ${bytes(s.history.db_bytes)}` : ''}</dd>
          {/if}
          {#if s.service.memory_bytes != null}<dt>Memory</dt><dd>{bytes(s.service.memory_bytes)}</dd>{/if}
          <dt>Address</dt><dd class="mono small" title="Set in /etc/ark-gateway.toml">{s.listen}</dd>
        </dl>
      </div>
      <div class="tw">
        {#if s.recent.length}
          <table class="mini">
            <thead><tr><th>Height</th><th>When</th><th>Validator</th><th class="r" title="Transactions">Txs</th></tr></thead>
            <tbody>
              {#each s.recent as b (b.number)}
                <tr><td class="mono">{b.number != null ? num(b.number) : '—'}</td><td class="faint">{b.at && !updating ? ago(b.at) : '…'}</td><td class:mono={!b.username} title={b.proposer ?? ''}>{b.username || short(b.proposer ?? '—')}</td><td class="r">{b.transactions ?? '—'}</td></tr>
              {/each}
            </tbody>
          </table>
        {:else}
          <p class="muted small">No blocks while it's {active ? 'starting' : 'stopped'}.</p>
        {/if}
      </div>
    </div>
  {:else if !gw.error || updating}
    <p class="muted small">Reading ark-gateway's status…</p>
  {/if}
  {#if admin && run}
    <div class="btns">
      {#if onlogs}<button onclick={onlogs}>Log</button>{/if}
      {#if active}
        <button disabled={busy} title="Takes about a second; clients reconnect by themselves" onclick={() => run('restart')}>Restart</button>
        <button class="danger" disabled={busy} onclick={() => run('stop', 'Stop ark-gateway? Explorers and wallets lose their live feed until it starts again.')}>Stop…</button>
      {:else}
        <button disabled={busy} onclick={() => run('start')}>Start</button>
      {/if}
    </div>
  {/if}
</Card>

<style>
  .cols { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 12px 28px; }
  @media (max-width: 1100px) { .cols { grid-template-columns: minmax(0, 1fr); } }
  .upd { border: none; cursor: pointer; font: inherit; font-size: 12px; font-weight: 500; }
  .upd:hover:not(:disabled) { filter: brightness(1.2); }
  .vhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-bottom: 8px; }
  p { margin: 0 0 6px; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .small { font-size: 12px; }
  .faint { color: var(--faint); }
  .muted { color: var(--muted); }
  .mono { font-family: var(--mono); }
  .warn-text { color: var(--warn); }
  .bad-text { color: var(--bad); }
  .tw { overflow-x: auto; }
  .mini { width: 100%; border-collapse: collapse; font-size: 12px; font-variant-numeric: tabular-nums; }
  .mini th { text-align: left; font-weight: 500; color: var(--muted); padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; }
  .mini td { padding: 0 6px; border-bottom: 1px solid var(--border); white-space: nowrap; height: 30px; box-sizing: border-box; }
  .mini tr:last-child td { border-bottom-color: transparent; }
  .mini .r { text-align: right; }
  .btns { display: grid; grid-template-columns: repeat(auto-fill, minmax(112px, 1fr)); gap: 6px; margin-top: 12px; }
  .btns button { width: 100%; white-space: nowrap; font-size: 12px; padding: 4px 10px; }
</style>
