<script lang="ts">
  /** core3-tbw (reward sharing on ARK Core v3) under one account: its two pm2 scripts, the
   * share and keep from config.ini, the next payout, and what tbw.db holds (forged blocks,
   * voters' balances, payout runs). Laid out like ark-tbw's cards on the Mainsail page. */
  import Card from './Card.svelte';
  import { ago, duration } from './format';
  import type { C3Tbw, MsProcess } from './types';

  let {
    tbw,
    now,
    admin = false,
    busy = false,
    run,
    onlogs,
    part = 'all',
    old = false,
  }: {
    tbw: C3Tbw;
    part?: 'all' | 'main' | 'details';
    now: number;
    /** What the page shows is old: new values are on their way. */
    old?: boolean;
    admin?: boolean;
    busy?: boolean;
    /** Run `tbw ACTION` (start, stop, restart) as a job. */
    run?: (action: string) => void;
    onlogs?: () => void;
  } = $props();
  let s = $derived(tbw.status);
  /** A first read has its own line; this is for old values. */
  const updating = $derived(old || (tbw.updating && (!!s || !!tbw.error)));
  let c = $derived(tbw.config);
  const nowMs = $derived(now * 1000);
  const share = $derived(c ? Number(c.voter_share) || 0 : 0);
  const both = $derived(tbw.tbw?.status === 'online' && tbw.pay?.status === 'online');
  const any = $derived(tbw.tbw?.status === 'online' || tbw.pay?.status === 'online');

  /** Arktoshi to ARK, grouped, at most `dp` decimals. */
  function coin(base: string | number | bigint, dp = 2): string {
    const d = String(base || '0').replace(/^-/, '').replace(/^0+/, '') || '0';
    const whole = d.length > 8 ? d.slice(0, -8) : '0';
    const frac = d.padStart(9, '0').slice(-8).slice(0, dp).replace(/0+$/, '');
    return (String(base).startsWith('-') ? '−' : '') + BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  const big = (x: string) => BigInt(x || '0');
  const day = (ms: number) => new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
  const procCls = (p: MsProcess | null) => (p?.status === 'online' ? 'ok' : p?.status === 'errored' ? 'bad' : p ? 'warn' : 'bad');
  const short = (a: string) => (a.length > 16 ? `${a.slice(0, 7)}…${a.slice(-5)}` : a);
  /** The voters' part of a block: the share of its reward (fees stay with the keep). */
  const voters = (reward: string) => (big(reward) * BigInt(Math.round(share * 100))) / 10000n;
  const paid = $derived(tbw.paid);
  const last = $derived(paid?.runs[0] ?? null);
  const lastAge = $derived(s?.last_at ? Math.max(0, nowMs - s.last_at) / 1000 : null);
  const inInterval = $derived(s && c?.interval ? s.processed % c.interval : null);
  const blocksLeft = $derived(c?.interval && inInterval != null ? c.interval - inInterval : null);
  const keepPct = $derived(c ? c.keep.reduce((a, k) => a + (Number(k[0]) || 0), 0) : 0);
  /** 200000 → 200k, 1500000 → 1.5M: keeps the Share line on one row. */
  const kilo = (n: number) => n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${+(n / 1e3).toFixed(1)}k` : String(n);
  const options = $derived(
    c
      ? [Number(c.voter_cap) ? `cap ${kilo(Number(c.voter_cap))}` : '', Number(c.voter_min) ? `min ${kilo(Number(c.voter_min))}` : '', c.whitelist ? 'whitelist' : '', c.blacklist && !c.whitelist ? 'blacklist' : '', c.donate ? `donate ${c.donate}%` : '', c.exchange ? 'exchange' : ''].filter(Boolean)
      : [],
  );
</script>

{#if part !== 'details'}
  <Card title="Reward sharing" icon="users" span={6} {updating}>
    {#snippet extra()}
      <span class="faint small">{tbw.user} · {tbw.dir}</span>
    {/snippet}
    <div class="vhead">
      <span class="pill {old ? '' : procCls(tbw.tbw)}" title="tbw.py: reads the validator's blocks and shares them out">tbw {old ? 'updating…' : (tbw.tbw?.status ?? 'not in pm2')}</span>
      <span class="pill {old ? '' : procCls(tbw.pay)}" title="pay.py: sends the staged payments">pay {old ? 'updating…' : (tbw.pay?.status ?? 'not in pm2')}</span>
      {#if tbw.tbw?.status === 'online' && tbw.tbw.since}<span class="faint small">up {duration(Math.max(0, now - tbw.tbw.since))}</span>{/if}
      {#if s && !updating && s.last_height != null}<span class="small {lastAge != null && lastAge > 2700 ? 'warn-text' : 'faint'}" title="core3-tbw's newest block of the validator: {s.last_height.toLocaleString()}; it reads new ones every 20 minutes">· newest block {lastAge != null ? (lastAge < 90 ? `${Math.round(lastAge)}s` : duration(Math.round(lastAge))) + ' ago' : ''}</span>{/if}
      {#if (tbw.tbw?.restarts ?? 0) + (tbw.pay?.restarts ?? 0) > 0}<span class="warn-text small">{(tbw.tbw?.restarts ?? 0) + (tbw.pay?.restarts ?? 0)} restarts</span>{/if}
    </div>
    {#if tbw.error && !updating}<p class="bad-text small">{tbw.error}</p>{/if}
    <dl>
      {#if c}
        <dt>Share</dt><dd>{c.voter_share}% to voters · keep {100 - share}% + fees{options.length ? ` · ${options.join(' · ')}` : ''}</dd>
        <dt>Keep goes to</dt>
        <dd>
          {#each c.keep as [p, a], i}<span class="kp"><span class="mono small" title={a}>{short(a)}</span> {p}%{i === 0 ? ' + fees' : ''}</span>{/each}
          {#if keepPct + share !== 100}<span class="warn-text small" title="voter_share plus delegate_fee should be 100"> · adds up to {keepPct + share}%</span>{/if}
        </dd>
      {/if}
      {#if s}
        <dt>Next payout</dt><dd>{blocksLeft != null ? `after ${blocksLeft} more forged block${blocksLeft === 1 ? '' : 's'} · ${inInterval} of ${c?.interval} so far` : '—'}</dd>
        {#if last}<dt>Last payout</dt><dd>{coin(big(last.total) - big(last.kept), 2)} ARK to {paid?.voters_last} voter{paid?.voters_last === 1 ? '' : 's'} · {ago(last.at)}</dd>{/if}
        {#if s.staged}<dt>Now</dt><dd class="warn-text">{s.staged} payment{s.staged === 1 ? '' : 's'} staged · {coin(s.staged_total)} ARK waiting for pay</dd>{/if}
      {:else if !tbw.error}
        <dt>Status</dt><dd class="muted">Reading core3-tbw's database…</dd>
      {/if}
      {#if c}<dt>Payouts</dt><dd>every {c.interval || '—'} forged blocks · {c.multi ? 'multipayments' : 'transfers'}{#if !c.passphrase}<span class="warn-text"> · no passphrase</span>{/if}</dd>{/if}
    </dl>
    {#if admin && run}
      <div class="btns">
        <button disabled={busy} onclick={() => onlogs?.()}>Log</button>
        {#if any}
          <button disabled={busy} title="pm2 restart tbw pay" onclick={() => run('restart')}>Restart</button>
          <button class="danger" disabled={busy} title="pm2 stop tbw pay" onclick={() => run('stop')}>Stop</button>
        {/if}
        {#if !both}<button disabled={busy} title="pm2 start tbw pay" onclick={() => run('start')}>Start</button>{/if}
      </div>
    {/if}
  </Card>
{/if}

{#if s && part !== 'main'}
  <Card title="Forged blocks" icon="activity" span={4} {updating}>
    <div class="big num">{s.processed.toLocaleString()} <span class="unit">blocks processed</span></div>
    <dl>
      {#if s.since_height != null}<dt>Since</dt><dd>height {s.since_height.toLocaleString()}{s.stored > s.processed ? ` · ${s.stored - s.processed} waiting` : ''}</dd>{/if}
      <dt>Last payout</dt><dd>{last ? ago(last.at) : '—'}</dd>
    </dl>
    {#if s.recent.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Height</th><th>When</th><th class="r">Reward</th><th class="r" title="The voters' share of the reward ({c?.voter_share ?? '?'}%), split by vote weight">Voters</th><th class="r" title="What the keep addresses get: the rest of the reward and all fees">Kept</th></tr></thead>
        <tbody>
          {#each s.recent as b (b.height)}
            {@const v = voters(b.reward)}
            <tr title={`${b.processed ? 'Shared out' : 'Not shared out yet'}${b.fee !== '0' ? ` · fees ${coin(b.fee, 4)} ARK` : ''}`}><td class="mono">{b.height.toLocaleString()}</td><td class="faint">{ago(b.at)}</td><td class="r">{coin(big(b.reward) + big(b.fee), 4)}</td><td class="r">{b.processed ? coin(v, 4) : '—'}</td><td class="r">{b.processed ? coin(big(b.reward) + big(b.fee) - v, 4) : '—'}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No blocks of this validator yet.</p>
    {/if}
  </Card>

  <Card title="Voters" icon="users" span={4} updating={old || (tbw.paid_updating && !!paid)}>
    {#if paid}
      <div class="big num">{paid.voters_last.toLocaleString()} <span class="unit">voters paid in the last payout</span></div>
    {:else}
      <div class="big num">{s.voters.toLocaleString()} <span class="unit">voters</span></div>
    {/if}
    <dl>
      <dt>This interval</dt><dd>{inInterval != null ? `${inInterval} of ${c?.interval} blocks` : '—'}</dd>
      <dt>Voters</dt><dd>{s.voters.toLocaleString()} in core3-tbw</dd>
    </dl>
    {#if paid?.top.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Voter</th><th class="r" title="Paid in the last payout">Last payout</th><th class="r" title="Paid over the last {paid.days} days">{paid.days} days</th></tr></thead>
        <tbody>
          {#each paid.top as v (v.address)}
            <tr title={v.address}><td class="mono">{short(v.address)}</td><td class="r">{coin(v.last, 2)}</td><td class="r">{coin(v.period, 2)}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else if tbw.paid_error}
      <p class="bad-text small">{tbw.paid_error}</p>
    {:else}
      <p class="muted small">{paid ? 'No payouts yet.' : 'Reading the payouts from the chain…'}</p>
    {/if}
  </Card>

  <Card title="Payouts" icon="upload" span={4} updating={old || (tbw.paid_updating && !!paid)}>
    {#if paid}
      <div class="big num">{coin(paid.to_voters)} <span class="unit">ARK to voters in {paid.days} days</span></div>
      <dl>
        <dt>Runs</dt><dd>{paid.run_count.toLocaleString()} in {paid.days} days</dd>
        <dt>Keep</dt><dd>{coin(paid.kept)} ARK in {paid.days} days</dd>
      </dl>
    {/if}
    {#if paid?.runs.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>When</th><th class="r" title="Payments in the run (voters and keep addresses)">Payments</th><th class="r" title="Transactions sent (a multipayment holds up to 64 payments)">Txs</th><th class="r" title="Sent to voters (the keep addresses' part is in the row's tooltip)">To voters</th></tr></thead>
        <tbody>
          {#each paid.runs as r (r.at)}
            <tr title={`${day(r.at)} · total ${coin(r.total, 4)} ARK · ${coin(r.kept, 4)} of it to the keep addresses`}><td class="faint">{ago(r.at)}</td><td class="r">{r.payments}</td><td class="r">{r.txs}</td><td class="r">{coin(big(r.total) - big(r.kept), 2)}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else if tbw.paid_error}
      <p class="bad-text small">{tbw.paid_error}</p>
    {:else}
      <p class="muted small">{paid ? 'No payouts yet.' : 'Reading the payouts from the chain…'}</p>
    {/if}
  </Card>
{/if}

<style>
  .vhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-bottom: 8px; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; font-size: 12.5px; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .kp + .kp::before { content: ' · '; color: var(--faint); }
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
  .tw { overflow-x: auto; }
  .btns { display: grid; grid-template-columns: repeat(auto-fill, minmax(112px, 1fr)); gap: 6px; margin-top: 12px; }
  .btns > button { width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .btns button { font-size: 12px; padding: 4px 10px; }
</style>
