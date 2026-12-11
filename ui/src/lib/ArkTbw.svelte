<script lang="ts">
  /** ark-tbw (reward sharing on Mainsail) under one account: service, terms, the next payout,
   * forged blocks, payout periods and payouts, from `ark-tbw status --json`. */
  import Card from './Card.svelte';
  import { ago, duration } from './format';
  import type { MsTbw } from './types';

  let {
    tbw,
    now,
    admin = false,
    busy = false,
    run,
    ondialog,
    part = 'all',
  }: {
    tbw: MsTbw;
    /** The status card ('main'), the blocks/periods/payouts cards ('details'), or both. */
    part?: 'all' | 'main' | 'details';
    now: number;
    admin?: boolean;
    /** A job runs for this account: the buttons wait. */
    busy?: boolean;
    /** Run `ark-tbw ACTION` as a job. */
    run?: (action: string) => void;
    ondialog?: (kind: 'settings' | 'phrase') => void;
  } = $props();
  const version = $derived(tbw.version || tbw.status?.version || '');
  const verTitle = $derived(tbw.update_error ? `Couldn't check for updates: ${tbw.update_error}` : tbw.update_at ? `Checked ${ago(tbw.update_at * 1000)}` : 'Checking for updates…');
  const svcBtns = $derived(tbw.active === 'active' ? ['restart', 'stop'] : ['start']);
  let s = $derived(tbw.status);
  const sym = $derived(s?.symbol || 'TARK');
  const dec = $derived(s?.decimals || 18);
  const nowMs = $derived(now * 1000);

  /** Base units to coins, grouped, at most `dp` decimals. */
  function coin(base: string, dp = 2): string {
    const neg = (base || '').startsWith('-');
    const d = (base || '0').replace(/^-/, '').replace(/^0+/, '') || '0';
    const whole = d.length > dec ? d.slice(0, -dec) : '0';
    const frac = d.padStart(dec + 1, '0').slice(-dec).slice(0, dp).replace(/0+$/, '');
    return (neg ? '−' : '') + BigInt(whole).toLocaleString() + (frac ? '.' + frac : '');
  }
  const pct = (bp: number) => `${(bp / 100).toLocaleString(undefined, { maximumFractionDigits: 2 })}%`;
  const day = (ms: number) => new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
  const unitCls = (a: string) => (a === 'active' ? 'ok' : a === 'failed' ? 'bad' : a ? 'warn' : '');
  const perCls = (st: string) => (st === 'done' ? 'ok' : st === 'pending' ? 'warn' : 'plain');
  const payCls = (st: string) => (st === 'done' ? 'ok' : st === 'failed' ? 'bad' : st === 'pending' || st === 'sending' ? 'warn' : 'plain');
  /** The voter share that your own voting wallets (the validator's, a keep address) earned
   * in a period: ark-tbw books it to the keep, but it's a voter payout that stays with you.
   * `expected − owed` (ark-tbw 0.1.7 on; 0 before). */
  const own = (p: { expected: string; owed?: string | null } | undefined) => {
    if (!p || p.owed == null) return 0n;
    const d = BigInt(p.expected || '0') - BigInt(p.owed || '0');
    return d > 0n ? d : 0n;
  };
  /** Paid to voters in a period, own wallets' shares included. */
  const paidAll = (p: { expected: string; owed?: string | null; paid: string }) => (BigInt(p.paid || '0') + own(p)).toString();
  const openPeriod = $derived(s?.periods.find((p) => p.status === 'open'));
  /** Unpaid, with the open period's own-wallet shares moved from the keep to the voters. */
  const unpaidVoters = $derived(s?.unpaid ? (BigInt(s.unpaid.voters || '0') + own(openPeriod)).toString() : '0');
  const unpaidKeep = $derived(s?.unpaid ? (BigInt(s.unpaid.keep || '0') - own(openPeriod)).toString() : '0');
  const sumOf = (xs: string[]) => xs.reduce((a, x) => a + BigInt(x || '0'), 0n).toString();
  /** Paid / expected, as a percentage. */
  function ratio(e: string, p: string): string {
    const E = BigInt(e || '0');
    if (E === 0n) return '—';
    return `${(Number((BigInt(p || '0') * 10000n) / E) / 100).toFixed(2).replace(/\.00$/, '')}%`;
  }
  const indexedAge = $derived(s?.indexed.at ? Math.max(0, nowMs - s.indexed.at) / 1000 : null);
  function next(): string {
    const n = s?.next_payout;
    if (!n) return '—';
    const parts = [];
    if (n.blocks_left != null) parts.push(n.blocks_left > 0 ? `after ${n.blocks_left} more forged block${n.blocks_left === 1 ? '' : 's'}` : 'due now');
    if (n.at != null) parts.push(n.at > nowMs ? `at ${day(n.at)}` : 'time reached');
    return `${parts.join(' or ') || '—'} · ${n.own_blocks} block${n.own_blocks === 1 ? '' : 's'} since the last`;
  }
</script>

{#snippet payRow()}
  {#if tbw.config}
    {@const c = tbw.config}
    <dt>Payouts</dt><dd title="Node API: {c.api}">every {c.every_blocks || '—'} forged blocks · fee ≤ {c.max_fee} {sym}{#if !c.passphrase}<span class="warn-text"> · no passphrase</span>{/if}</dd>
  {/if}
{/snippet}

{#if part !== 'details'}
<Card title="Reward sharing" icon="users" span={6}>
  {#snippet extra()}
    <span class="faint small">{tbw.user}</span>
    {#if tbw.update && admin && run}<button class="pill warn upd" disabled={busy} title="Update ark-tbw{tbw.service === 'system' ? ' (the system binary, then a restart)' : ''} · {verTitle}" onclick={() => run('upgrade')}>Update {version} → {tbw.latest}</button>
    {:else if tbw.update}<span class="pill warn" title={verTitle}>ark-tbw {version} → {tbw.latest}</span>
    {:else if version}<span class="pill {tbw.latest && !tbw.update_error ? 'ok' : ''}" title={verTitle}>ark-tbw {version}{tbw.latest && !tbw.update_error ? ' · current' : ''}</span>{/if}
  {/snippet}
  <div class="vhead">
    {#if tbw.service}<span class="pill {unitCls(tbw.active)}" title="{tbw.service} service">{tbw.active || 'unknown'}</span>{:else}<span class="pill warn">no service</span>{/if}
    {#if s}<span class="pill {s.live ? 'ok' : 'accent'}">{s.live ? 'live payouts' : 'shadow: nothing is sent'}</span>{/if}
    {#if s && s.blocked > 0}<span class="pill bad" title="ark-tbw payees">{s.blocked} can't be paid</span>{/if}
    {#if tbw.active === 'active' && tbw.since}<span class="faint small">up {duration(Math.max(0, now - tbw.since))}</span>{/if}
    {#if s && s.indexed.height != null}<span class="small {indexedAge != null && indexedAge > 600 ? 'warn-text' : 'faint'}" title="ark-tbw has read the chain to block {s.indexed.height.toLocaleString()}">· synced {indexedAge != null ? (indexedAge < 90 ? `${Math.round(indexedAge)}s` : duration(Math.round(indexedAge))) + ' ago' : ''}</span>{/if}
    {#if tbw.restarts > 0}<span class="warn-text small">{tbw.restarts} restart{tbw.restarts === 1 ? '' : 's'}</span>{/if}
  </div>
  {#if tbw.error}<p class="bad-text small">{tbw.error}</p>{/if}
  {#if s}
    <dl>
      {#if s.terms}
        <dt>Share</dt><dd>{pct(s.terms.share_bp)} to voters · keep {pct(s.terms.keep_bp)}{s.terms.share_fees ? ' · fees shared' : ''}</dd>
        <dt>Keep goes to</dt><dd class:mono={!!s.terms.keep_address} class:small={!!s.terms.keep_address}>{s.terms.keep_address || 'stays in the validator wallet'}</dd>
      {/if}
      {#each s.pending_terms as p}<dt>From {p.from_height.toLocaleString()}</dt><dd>{pct(p.share_bp)} to voters</dd>{/each}
      <dt>Next payout</dt><dd>{next()}</dd>
      {#if s.unpaid}<dt>Unpaid</dt><dd>{coin(unpaidVoters)} {sym} to {s.voters} voter{s.voters === 1 ? '' : 's'} · keep {coin(unpaidKeep)}</dd>{/if}
      {#if s.settling || s.in_flight}<dt>Now</dt><dd>{s.settling} payout{s.settling === 1 ? '' : 's'} confirming · {s.in_flight} transaction{s.in_flight === 1 ? '' : 's'} in flight</dd>{/if}
      {@render payRow()}
    </dl>
  {:else if !tbw.error}
    <p class="muted small">Reading ark-tbw's status…</p>
  {/if}
  {#if !s && tbw.config}<dl>{@render payRow()}</dl>{/if}
  {#if admin && run}
    <div class="btns">
      <button disabled={busy || !tbw.config} title="Share, payouts, keep address, API" onclick={() => ondialog?.('settings')}>Settings…</button>
      <button disabled={busy || !tbw.config} title="The validator wallet's passphrase, that signs the payouts" onclick={() => ondialog?.('phrase')}>Passphrase…</button>
      <button disabled={busy} title="ark-tbw check: config, node and secret; changes nothing" onclick={() => run('check')}>Check</button>
      <button disabled={busy || tbw.active !== 'active'} title="Ask the service to pay out now" onclick={() => run('pay-now')}>Pay now</button>
      <button disabled={busy} onclick={() => run('logs')}>Log</button>
      {#each svcBtns as a}<button class:danger={a === 'stop'} disabled={busy || !tbw.service} onclick={() => run(a)}>{a[0].toUpperCase() + a.slice(1)}</button>{/each}
    </div>
  {/if}
</Card>
{/if}

{#if s && part !== 'main'}
  <Card title="Forged blocks" icon="activity" span={4}>
    <div class="big num">{s.blocks.count.toLocaleString()} <span class="unit">blocks processed</span></div>
    <dl>
      {#if s.blocks.since_height != null}<dt>Since</dt><dd>height {s.blocks.since_height.toLocaleString()}</dd>{/if}
      {#if s.last_payout}<dt>Last payout</dt><dd>block {s.last_payout.height.toLocaleString()} · {ago(s.last_payout.at)}</dd>{/if}
    </dl>
    {#if s.blocks.recent.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Height</th><th>When</th><th class="r">Reward</th><th class="r">Voters</th><th class="r">Kept</th></tr></thead>
        <tbody>
          {#each s.blocks.recent as b (b.height)}
            <tr title={`${pct(b.share_bp)} to ${b.voters} voter${b.voters === 1 ? '' : 's'}${b.fee !== '0' ? ` · fees ${coin(b.fee, 4)} ${sym}` : ''}`}><td class="mono">{b.height.toLocaleString()}</td><td class="faint">{ago(b.at)}</td><td class="r">{coin(b.reward, 4)}</td><td class="r">{coin(b.payout, 4)}</td><td class="r">{coin(b.kept, 4)}</td></tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No blocks of this validator yet.</p>
    {/if}
  </Card>

  <Card title="Payout periods" icon="refresh" span={4}>
    {@const open = s.periods.find((p) => p.status === 'open')}
    {@const closed = s.periods.filter((p) => p.status !== 'open').slice(0, 5)}
    <div class="big num">{open ? coin(open.expected) : '0'} <span class="unit">{sym} owed so far</span></div>
    <dl>
      <dt>This period</dt><dd>{open ? `${open.blocks} block${open.blocks === 1 ? '' : 's'}${open.start ? ` since ${day(open.start)}` : ''}` : 'no blocks yet'}</dd>
      <dt>Paid</dt><dd title="Paid ÷ owed over the periods below (carried-over balances included)">{closed.length ? ratio(sumOf(closed.map((p) => p.expected)), sumOf(closed.map(paidAll))) + ' of what was owed' : '—'}</dd>
    </dl>
    {#if closed.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>Start</th><th>Status</th><th class="r">Blocks</th><th class="r" title="The voters' share of the period's blocks">Owed</th><th class="r" title="Paid ÷ owed (carried-over balances included); hover a row for details">Paid</th></tr></thead>
        <tbody>
          {#each closed as p (p.from_height)}
            <tr title={`Blocks ${p.from_height.toLocaleString()}–${p.to_height?.toLocaleString() ?? 'now'} · owed ${coin(p.expected, 4)} · paid ${coin(p.paid, 4)} ${sym} to ${p.voters} voter${p.voters === 1 ? '' : 's'}${own(p) > 0n ? ` + ${coin(own(p).toString(), 4)} earned by your own voting wallets (they keep it)` : ''}${p.payout_id != null ? ` · payout #${p.payout_id}` : ''}`}>
              <td>{p.start ? day(p.start) : '—'}</td>
              <td><span class="pill {perCls(p.status)} k">{p.mode === 'shadow' ? 'shadow' : p.status}</span></td>
              <td class="r">{p.blocks}</td>
              <td class="r">{coin(p.expected, 2)}</td>
              <td class="r">{p.status === 'open' ? '—' : ratio(p.expected, paidAll(p))}</td>
            </tr>
          {/each}
        </tbody>
      </table></div>
    {:else}
      <p class="muted small">No finished periods yet.</p>
    {/if}
  </Card>

  <Card title="Payouts" icon="upload" span={4}>
    <div class="big num">{coin(s.paid.total)} <span class="unit">{sym} paid</span></div>
    <dl>
      <dt>Live payouts</dt><dd>{s.paid.count} done{s.paid.pending ? ` · ${s.paid.pending} pending` : ''}{#if s.paid.failed}<span class="bad-text"> · {s.paid.failed} failed</span>{/if}</dd>
      <dt>Fees</dt><dd>{coin(s.paid.fees, 4)} {sym}</dd>
    </dl>
    {#if s.payouts.length}
      <div class="tw"><table class="mini">
        <thead><tr><th>#</th><th>When</th><th>Status</th><th class="r" title="Voters paid by transfer; your own voting wallets (the validator's, the keep address) keep their share without one">Voters</th><th class="r" title="The voters' share paid out, your own voting wallets' shares included">To voters</th></tr></thead>
        <tbody>
          {#each s.payouts as p (p.id)}
            <tr title={`${p.reason} · block ${p.height.toLocaleString()} · total ${coin(p.total, 4)} ${sym} · fees ${coin(p.fees, 4)}`}>
              <td class="mono">{p.id}</td>
              <td class="faint">{ago(p.at)}</td>
              <td><span class="pill {payCls(p.status)} k">{p.mode === 'shadow' ? 'shadow' : p.status}</span></td>
              <td class="r">{p.voters}</td>
              <td class="r">{coin((BigInt(p.to_voters || '0') + own(s.periods.find((x) => x.payout_id === p.id))).toString(), 4)}</td>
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
  .mini td { padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; height: 26px; box-sizing: border-box; }
  .mini tr:last-child td { border-bottom-color: transparent; }
  .mini .r { text-align: right; }
  .k { font-size: 11px; padding: 1px 7px; }
  .tw { overflow-x: auto; }
  .btns { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 12px; }
  .upd { cursor: pointer; font: inherit; font-size: 12px; }
  .upd:hover:not(:disabled) { filter: brightness(1.2); }
  .btns button { font-size: 12px; padding: 4px 10px; }
</style>
