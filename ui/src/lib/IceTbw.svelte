<script lang="ts">
  /** root-tbw (reward sharing) under one account: service, terms, processed blocks,
   * intervals and payouts, from `root-tbw status --json`. */
  import Card from './Card.svelte';
  import { ago, duration } from './format';
  import type { IceTbw } from './types';

  let {
    tbw,
    now,
    admin = false,
    busy = false,
    run,
    ondialog,
    part = 'all',
    old = false,
  }: {
    tbw: IceTbw;
    /** The status card ('main'), the blocks/intervals/payouts cards ('details'), or both. */
    part?: 'all' | 'main' | 'details';
    now: number;
    /** What the page shows is old: new values are on their way. */
    old?: boolean;
    admin?: boolean;
    /** A job runs for this account: the buttons wait. */
    busy?: boolean;
    /** Run `root-tbw ACTION` as a job. */
    run?: (action: string) => void;
    ondialog?: (kind: 'settings' | 'phrase') => void;
  } = $props();
  const version = $derived(tbw.version || tbw.status?.version || '');
  const verTitle = $derived(tbw.update_error ? `Couldn't check for updates: ${tbw.update_error}` : tbw.update_at ? `Checked ${ago(tbw.update_at * 1000)}` : 'Checking for updates…');
  const svcBtns = $derived(tbw.active === 'active' ? ['restart', 'stop'] : ['start']);
  let s = $derived(tbw.status);
  /** A first read has its own line; this is for old values. */
  const updating = $derived(old || (tbw.updating && (!!s || !!tbw.error)));
  const nowMs = $derived(now * 1000);

  /** Base units (18 decimals) to ROOT, grouped, at most `dp` decimals. */
  function root(base: string, dp = 2): string {
    const d = (base || '0').replace(/^0+/, '') || '0';
    const whole = d.length > 18 ? d.slice(0, -18) : '0';
    const frac = d.padStart(19, '0').slice(-18).slice(0, dp).replace(/0+$/, '');
    return BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  const pct = (bp: number) => `${(bp / 100).toLocaleString(undefined, { maximumFractionDigits: 2 })}%`;
  const day = (ms: number) => new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
  const short = (a: string) => (a.length > 22 ? `${a.slice(0, 12)}…${a.slice(-6)}` : a);
  const unitCls = (a: string) => (a === 'active' ? 'ok' : a === 'failed' ? 'bad' : a ? 'warn' : '');
  const ivCls = (st: string) => (st === 'settled' ? 'ok' : st === 'short' || st === 'late' ? 'bad' : st === 'paying' || st === 'waiting' ? 'warn' : 'plain');
  const payCls = (st: string) => (st === 'done' ? 'ok' : st === 'failed' ? 'bad' : st === 'pending' ? 'warn' : 'plain');
  /** Credited / expected, as a percentage (100% = paid what the network measures). */
  function ratio(e: string, c: string): string {
    const E = BigInt(e || '0');
    if (E === 0n) return '—';
    return `${(Number((BigInt(c || '0') * 10000n) / E) / 100).toFixed(2).replace(/\.00$/, '')}%`;
  }
  const sumOf = (xs: string[]) => xs.reduce((a, x) => a + BigInt(x || '0'), 0n).toString();
  const until = (ms: number) => (ms > nowMs ? `in ${duration(Math.round((ms - nowMs) / 1000))}` : `${ago(ms)}`);
  const indexedAge = $derived(s?.indexed.at ? Math.max(0, nowMs - s.indexed.at) / 1000 : null);
</script>

{#if part !== 'details'}
<Card title="Reward sharing" icon="users" span={6} {updating}>
  {#snippet extra()}
    <span class="faint small">{tbw.user}</span>
    {#if tbw.update && admin && run}<button class="pill warn upd" disabled={busy} title="Update root-tbw · {verTitle}" onclick={() => run('upgrade')}>Update {version} → {tbw.latest}</button>
    {:else if tbw.update}<span class="pill warn" title={verTitle}>root-tbw {version} → {tbw.latest}</span>
    {:else if version}<span class="pill {tbw.latest && !tbw.update_error ? 'ok' : ''}" title={verTitle}>root-tbw {version}{tbw.latest && !tbw.update_error ? ' · current' : ''}</span>{/if}
  {/snippet}
  <div class="vhead">
    {#if tbw.service}<span class="pill {unitCls(tbw.active)}">{tbw.active || 'unknown'}</span>{:else}<span class="pill warn">no service</span>{/if}
    {#if s}<span class="pill {s.live ? 'ok' : 'accent'}">{s.live ? 'live payouts' : 'shadow: nothing is sent'}</span>{/if}
    {#if s && !updating && s.short_or_late > 0}<span class="pill bad">{s.short_or_late} short or late</span>{/if}
    {#if tbw.active === 'active' && tbw.since}<span class="faint small">up {duration(Math.max(0, now - tbw.since))}</span>{/if}
    {#if tbw.restarts > 0}<span class="warn-text small">{tbw.restarts} restart{tbw.restarts === 1 ? '' : 's'}</span>{/if}
  </div>
  {#if tbw.error && !updating}<p class="bad-text small">{tbw.error}</p>{/if}
  {#if s}
    <dl>
      <dt>Validator</dt><dd>{s.validator.name} <span class="faint">· {s.validator.network}</span></dd>
      {#if s.terms}
        <dt>Terms</dt><dd>{pct(s.terms.share_bp)} to voters every {s.terms.days} day{s.terms.days === 1 ? '' : 's'}</dd>
        <dt>Paid from</dt><dd class="mono small" title={s.terms.payout}>{short(s.terms.payout)}</dd>
        <dt>Interval</dt><dd>{day(s.terms.interval_start)} → {day(s.terms.interval_end)} <span class="faint">(ends {until(s.terms.interval_end)})</span></dd>
      {:else}
        <dt>Terms</dt><dd class="warn-text">none in force: declare them from the wallet</dd>
      {/if}
      {#if s.pending_terms}<dt>Next terms</dt><dd>{pct(s.pending_terms.share_bp)} every {s.pending_terms.days} day{s.pending_terms.days === 1 ? '' : 's'} from {day(s.pending_terms.effective)}</dd>{/if}
      <dt>Synced to</dt><dd class:warn-text={indexedAge != null && indexedAge > 600}>{#if updating}…{:else if s.indexed.height != null}block {s.indexed.height.toLocaleString()} <span class="faint">({indexedAge != null ? `${indexedAge < 90 ? `${Math.round(indexedAge)}s` : duration(Math.round(indexedAge))} ago` : ''})</span>{:else}—{/if}</dd>
      {#if s.last_check}<dt>Voters</dt><dd>checked {ago(s.last_check.at)}{s.last_check.changes ? ` · ${s.last_check.changes} change${s.last_check.changes === 1 ? '' : 's'}` : ''}</dd>{/if}
      {#if s.sweep}<dt>Sweep</dt><dd title={s.sweep_now_at ? `All the next live payout would send to the keep address, keep included, as of ${ago(s.sweep_now_at)}` : 'Live payouts send the rest of the wallet to the keep address'} class:faint={!!s.sweep_now_at && nowMs - s.sweep_now_at > 1_800_000}>{s.sweep_now != null ? `on · ≈ ${root(s.sweep_now, 4)} ROOT to keep now` : 'on'}</dd>{/if}
      <dt>Now</dt><dd>{s.settling} settling · {s.in_flight} transaction{s.in_flight === 1 ? '' : 's'} in flight</dd>
    </dl>
  {:else if !tbw.error}
    <p class="muted small">Reading root-tbw's status…</p>
  {/if}
  {#if tbw.config}
    {@const c = tbw.config}
    <dl class="cfg">
      <dt>Payouts</dt><dd>{c.enabled ? 'live' : 'shadow'} · phrase {c.phrase ? 'set' : 'not set'}{c.keep_address ? (c.sweep ? ' · sweeps to keep' : ' · keeps the rest') : ''} · {c.delay_minutes ? `final + ${c.delay_minutes} min` : 'on finality'} · fee ≤ {c.max_fee} ROOT</dd>
      <dt>API</dt><dd class="mono small">{c.api}</dd>
    </dl>
  {/if}
  {#if admin && run}
    <div class="btns">
      <button disabled={busy || !tbw.config} onclick={() => ondialog?.('settings')}>Settings…</button>
      <button disabled={busy || !tbw.config} title="The payout address's recovery phrase" onclick={() => ondialog?.('phrase')}>Recovery phrase…</button>
      <button disabled={busy} title="root-tbw check: config, API, terms and secret; changes nothing" onclick={() => run('check')}>Check</button>
      <button disabled={busy || tbw.active !== 'active'} title="Settle the ended intervals now (skips the extra wait, not finality)" onclick={() => run('settle-now')}>Settle now</button>
      <button disabled={busy} onclick={() => run('logs')}>Log</button>
      {#each svcBtns as a}<button class:danger={a === 'stop'} disabled={busy || !tbw.service} onclick={() => run(a)}>{a[0].toUpperCase() + a.slice(1)}</button>{/each}
    </div>
  {/if}
</Card>
{/if}

{#if s && part !== 'main'}
  <Card title="Forged blocks" icon="activity" span={4} {updating}>
    <div class="big num">{s.blocks.count.toLocaleString()} <span class="unit">blocks processed</span></div>
    <dl>
      {#if s.blocks.since_height != null}<dt>Since</dt><dd>height {s.blocks.since_height.toLocaleString()}</dd>{/if}
      {#if s.last_payout}<dt>Last payout</dt><dd>{s.last_payout.height != null ? `block ${s.last_payout.height.toLocaleString()} · ` : ''}{ago(s.last_payout.at)}</dd>{/if}
    </dl>
    {#if s.blocks.recent.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Height</th><th>When</th><th class="r" title="What the network credits the validator: the block reward minus the 10% donation cut, plus the unburned 10% of fees">Reward</th><th class="r">Voters</th><th class="r">Kept</th></tr></thead>
        <tbody>
          {#each s.blocks.recent as b (b.height)}
            <tr title={`${b.share_bp != null ? `${pct(b.share_bp)} to voters · ` : ''}gross ${root(b.reward, 4)} ROOT${b.fee !== '0' ? ` · fees ${root(b.fee, 4)} ROOT` : ''}`}><td class="mono">{b.height.toLocaleString()}</td><td class="faint">{ago(b.at)}</td><td class="r">{root(b.payout, 4)}</td><td class="r">{b.voters != null ? root(b.voters, 4) : '—'}</td><td class="r">{b.kept != null ? root(b.kept, 4) : '—'}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No blocks of this validator yet.</p>
    {/if}
  </Card>

  <Card title="Intervals" icon="refresh" span={4} {updating}>
    {@const owedNow = s.terms ? ((BigInt(s.blocks.interval_payout || '0') * BigInt(s.terms.share_bp)) / 10000n).toString() : '0'}
    {@const done = s.intervals.slice(0, 5).filter((iv) => iv.status !== 'paying' && iv.status !== 'waiting')}
    <div class="big num">{root(owedNow)} <span class="unit">ROOT owed so far</span></div>
    <dl>
      <dt>This interval</dt><dd>{s.terms ? `${s.blocks.in_interval} block${s.blocks.in_interval === 1 ? '' : 's'} since ${day(s.terms.interval_start)}` : 'no terms in force yet'}</dd>
      <dt>Paid</dt><dd title="Credited ÷ expected over the finished intervals below, as the network counts them">{done.length ? ratio(sumOf(done.map((iv) => iv.expected)), sumOf(done.map((iv) => iv.credited))) + ' of what was owed' : '—'}</dd>
    </dl>
    {#if s.intervals.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Start</th><th>Status</th><th class="r" title="What the network expects the voters to get (the share of the interval's pool)">Owed</th><th class="r" title="Credited ÷ expected, as of root-tbw's last check; hover a row for the pool">Paid</th><th class="r">Voters</th></tr></thead>
        <tbody>
          {#each s.intervals.slice(0, 5) as iv (iv.start)}
            <tr title={`Pool ${root(iv.pool)} ROOT · expected ${root(iv.expected, 4)} · credited ${root(iv.credited, 4)} ROOT${iv.note ? `\n${iv.note}` : ''}`}>
              <td>{day(iv.start)}</td>
              <td><span class="pill {ivCls(iv.status)} k">{iv.status}</span></td>
              <td class="r">{root(iv.expected, 2)}</td>
              <td class="r" class:warn-text={iv.status !== 'paying' && iv.status !== 'waiting' && !['100%', '—'].includes(ratio(iv.expected, iv.credited))}>{ratio(iv.expected, iv.credited)}</td>
              <td class="r">{iv.voters}</td>
            </tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No interval has ended under these terms yet.</p>
    {/if}
  </Card>

  <Card title="Payouts" icon="upload" span={4} {updating}>
    <div class="big num">{root(s.paid.total)} <span class="unit">ROOT paid</span></div>
    <dl>
      <dt>Payouts</dt><dd>{s.paid.count} done{s.paid.pending ? ` · ${s.paid.pending} pending` : ''}{#if s.paid.failed}<span class="bad-text"> · {s.paid.failed} failed</span>{/if}</dd>
      <dt>Fees</dt><dd>{root(s.paid.fees, 4)} ROOT</dd>
    </dl>
    {#if s.payouts.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>#</th><th>When</th><th>Status</th><th class="r">Voters</th><th class="r">Total</th></tr></thead>
        <tbody>
          {#each s.payouts as p (p.id)}
            <tr title={`fees ${root(p.fees, 4)} ROOT`}>
              <td class="mono">{p.id}</td>
              <td class="faint">{ago(p.at)}</td>
              <td><span class="pill {payCls(p.status)} k">{p.mode === 'shadow' ? 'shadow' : p.status}</span></td>
              <td class="r">{p.voters}</td>
              <td class="r">{root(p.total, 4)}</td>
            </tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No payouts yet.</p>
    {/if}
  </Card>
{/if}

<style>
  .vhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-bottom: 8px; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .big { font-size: 24px; font-weight: 600; margin: 2px 0 8px; font-variant-numeric: tabular-nums; }
  .unit { font-size: 13px; font-weight: 500; color: var(--muted); }
  .small { font-size: 12px; }
  .faint { color: var(--faint); }
  .muted { color: var(--muted); }
  .mono { font-family: var(--mono); }
  .warn-text { color: var(--warn); }
  .bad-text { color: var(--bad); }
  .mini { width: 100%; border-collapse: collapse; font-size: 12px; margin-top: 10px; font-variant-numeric: tabular-nums; }
  .mini th { text-align: left; font-weight: 500; color: var(--muted); padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; }
  .mini td { padding: 0 6px; border-bottom: 1px solid var(--border); white-space: nowrap; height: 30px; box-sizing: border-box; }
  .mini tr:last-child td { border-bottom-color: transparent; }
  .mini .r { text-align: right; }
  .k { font-size: 11px; padding: 1px 7px; vertical-align: middle; }
  .tw { overflow-x: auto; }
  .cfg { margin-top: 8px; padding-top: 8px; border-top: 1px solid var(--border); }
  .btns { display: grid; grid-template-columns: repeat(auto-fill, minmax(112px, 1fr)); gap: 6px; margin-top: 12px; }
  .btns > button { width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .upd { cursor: pointer; font: inherit; font-size: 12px; }
  .upd:hover:not(:disabled) { filter: brightness(1.2); }
  .btns button { font-size: 12px; padding: 4px 10px; }
</style>
