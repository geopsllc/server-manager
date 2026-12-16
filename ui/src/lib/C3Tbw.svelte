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
  }: {
    tbw: C3Tbw;
    part?: 'all' | 'main' | 'details';
    now: number;
    admin?: boolean;
    busy?: boolean;
    /** Run `tbw ACTION` (start, stop, restart, update) as a job. */
    run?: (action: string) => void;
    onlogs?: () => void;
  } = $props();
  let s = $derived(tbw.status);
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
  const lastAge = $derived(s?.last_at ? Math.max(0, nowMs - s.last_at) / 1000 : null);
  const inInterval = $derived(s && c?.interval ? s.processed % c.interval : null);
  const blocksLeft = $derived(c?.interval && inInterval != null ? c.interval - inInterval : null);
  const keepPct = $derived(c ? c.keep.reduce((a, k) => a + (Number(k[0]) || 0), 0) : 0);
  const options = $derived(
    c
      ? [Number(c.voter_cap) ? `cap ${Number(c.voter_cap).toLocaleString()} ARK` : '', Number(c.voter_min) ? `min ${Number(c.voter_min).toLocaleString()} ARK` : '', c.whitelist ? 'whitelist' : '', c.blacklist && !c.whitelist ? 'blacklist' : '', c.donate ? `donates ${c.donate}% of the keep` : '', c.exchange ? 'exchange on' : ''].filter(Boolean)
      : [],
  );
</script>

{#if part !== 'details'}
  <Card title="Reward sharing" icon="users" span={6}>
    {#snippet extra()}
      <span class="faint small">{tbw.user} · {tbw.dir}</span>
      {#if tbw.behind && admin && run}<button class="pill warn upd" disabled={busy} title="git pull in {tbw.dir}; tbw and pay run the new code once restarted" onclick={() => run('update')}>Update core3-tbw</button>
      {:else if tbw.commit}<span class="pill {tbw.behind === false ? 'ok' : ''}" title={tbw.behind == null ? 'Not checked against GitHub yet' : tbw.behind ? 'GitHub has newer commits' : 'Same as GitHub'}>core3-tbw {tbw.commit}{tbw.behind === false ? ' · current' : ''}</span>{/if}
    {/snippet}
    <div class="vhead">
      <span class="pill {procCls(tbw.tbw)}" title="tbw.py: reads the validator's blocks and shares them out">tbw {tbw.tbw?.status ?? 'not in pm2'}</span>
      <span class="pill {procCls(tbw.pay)}" title="pay.py: sends the staged payments">pay {tbw.pay?.status ?? 'not in pm2'}</span>
      {#if tbw.tbw?.status === 'online' && tbw.tbw.since}<span class="faint small">up {duration(Math.max(0, now - tbw.tbw.since))}</span>{/if}
      {#if s && s.last_height != null}<span class="small {lastAge != null && lastAge > 2700 ? 'warn-text' : 'faint'}" title="core3-tbw's newest block of the validator: {s.last_height.toLocaleString()}; it reads new ones every 20 minutes">· newest block {lastAge != null ? (lastAge < 90 ? `${Math.round(lastAge)}s` : duration(Math.round(lastAge))) + ' ago' : ''}</span>{/if}
      {#if (tbw.tbw?.restarts ?? 0) + (tbw.pay?.restarts ?? 0) > 0}<span class="warn-text small">{(tbw.tbw?.restarts ?? 0) + (tbw.pay?.restarts ?? 0)} restarts</span>{/if}
    </div>
    {#if tbw.error}<p class="bad-text small">{tbw.error}</p>{/if}
    <dl>
      {#if c}
        <dt>Share</dt><dd>{c.voter_share}% of each reward to voters · keep {100 - share}% and the fees{options.length ? ` · ${options.join(' · ')}` : ''}</dd>
        <dt>Keep goes to</dt>
        <dd>
          {#each c.keep as [p, a], i}<span class="kp"><span class="mono small" title={a}>{short(a)}</span> {p}%{i === 0 ? ' + fees' : ''}</span>{/each}
          {#if keepPct + share !== 100}<span class="warn-text small" title="voter_share plus delegate_fee should be 100"> · adds up to {keepPct + share}%</span>{/if}
        </dd>
      {/if}
      {#if s}
        <dt>Next payout</dt><dd>{blocksLeft != null ? `after ${blocksLeft} more forged block${blocksLeft === 1 ? '' : 's'} · ${inInterval} of ${c?.interval} so far` : '—'}</dd>
        <dt>Unpaid</dt><dd>{coin(s.unpaid)} ARK to {s.voters_unpaid} voter{s.voters_unpaid === 1 ? '' : 's'} · keep {coin(s.keep_unpaid)}</dd>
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
  <Card title="Forged blocks" icon="activity" span={4}>
    <div class="big num">{s.processed.toLocaleString()} <span class="unit">blocks processed</span></div>
    <dl>
      {#if s.since_height != null}<dt>Since</dt><dd>height {s.since_height.toLocaleString()}{s.stored > s.processed ? ` · ${s.stored - s.processed} waiting` : ''}</dd>{/if}
      <dt>Last payout</dt><dd>{s.runs[0] ? ago(s.runs[0].at) : '—'}</dd>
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

  <Card title="Voters" icon="users" span={4}>
    <div class="big num">{coin(s.unpaid)} <span class="unit">ARK owed so far</span></div>
    <dl>
      <dt>This interval</dt><dd>{inInterval != null ? `${inInterval} of ${c?.interval} blocks` : '—'}</dd>
      <dt>Voters</dt><dd>{s.voters.toLocaleString()} · {s.voters_unpaid.toLocaleString()} with a balance</dd>
    </dl>
    {#if s.top.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Voter</th><th class="r" title="Their share of the voters' part, in percent (core3-tbw can set it per voter)">Share</th><th class="r" title="Owed so far: paid at the next payout">Unpaid</th><th class="r">Paid</th></tr></thead>
        <tbody>
          {#each s.top as v (v.address)}
            <tr title={v.address}><td class="mono">{short(v.address)}</td><td class="r" class:warn-text={String(v.share) !== c?.voter_share}>{v.share.toLocaleString()}%</td><td class="r">{coin(v.unpaid, 2)}</td><td class="r">{coin(v.paid, 0)}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No voters yet.</p>
    {/if}
  </Card>

  <Card title="Payouts" icon="upload" span={4}>
    <div class="big num">{coin(s.paid)} <span class="unit">ARK paid to voters</span></div>
    <dl>
      <dt>Runs</dt><dd>{s.run_count.toLocaleString()} · {coin(s.tx_total)} ARK sent</dd>
      <dt>Keep paid</dt><dd>{coin(s.keep_paid)} ARK</dd>
    </dl>
    {#if s.runs.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>When</th><th class="r" title="Payments in the run (voters and keep addresses)">Payments</th><th class="r" title="Transactions sent (a multipayment holds many)">Txs</th><th class="r" title="Sent to voters (the keep addresses' part is in the row's tooltip)">To voters</th></tr></thead>
        <tbody>
          {#each s.runs as r (r.at)}
            <tr title={`${day(r.at)} · total ${coin(r.total, 4)} ARK · ${coin(r.kept, 4)} of it to the keep addresses`}><td class="faint">{ago(r.at)}</td><td class="r">{r.payments}</td><td class="r">{r.txs}</td><td class="r">{coin(big(r.total) - big(r.kept), 2)}</td></tr>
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
  .mini td { padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; height: 26px; box-sizing: border-box; }
  .mini tr:last-child td { border-bottom-color: transparent; }
  .mini .r { text-align: right; }
  .tw { overflow-x: auto; }
  .btns { display: grid; grid-template-columns: repeat(auto-fill, minmax(112px, 1fr)); gap: 6px; margin-top: 12px; }
  .btns > button { width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .upd { cursor: pointer; font: inherit; font-size: 12px; }
  .upd:hover:not(:disabled) { filter: brightness(1.2); }
  .btns button { font-size: 12px; padding: 4px 10px; }
</style>
