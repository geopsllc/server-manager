<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import { ago, time } from '../lib/format';
  import type { Jail, Me, Offender, SecEvent, SecurityOverview } from '../lib/types';
  import JobChip from '../lib/JobChip.svelte';
  import JobPopup from '../lib/JobPopup.svelte';
  import { JobView } from '../lib/jobview.svelte';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  const WINDOWS = [
    { h: 1, label: '1 hour' },
    { h: 24, label: '24 hours' },
    { h: 168, label: '7 days' },
  ];
  const COLORS: Record<string, string> = { ssh: 'var(--accent)', 'server-manager': 'var(--accent-2)', sudo: 'var(--warn)', web: 'var(--orange)', firewall: 'var(--faint)' };
  const LABELS: Record<string, string> = { ssh: 'SSH', 'server-manager': 'Server Manager', sudo: 'sudo', web: 'Web', firewall: 'Firewall', fail2ban: 'fail2ban' };
  const KINDS: Record<string, string> = { fail: 'failed login', invalid_user: 'unknown user', probe: 'probe', success: 'login', blocked: 'blocked', ban: 'banned', unban: 'unbanned' };
  const BANS = [
    { s: 600, label: '10 minutes' },
    { s: 3600, label: '1 hour' },
    { s: 86400, label: '1 day' },
    { s: 604800, label: '1 week' },
    { s: -1, label: 'forever' },
  ];
  const FINDS = [
    { s: 600, label: '10 minutes' },
    { s: 3600, label: '1 hour' },
    { s: 86400, label: '1 day' },
  ];

  let hours = $state(24);
  let ov = $state<SecurityOverview | null>(null);
  let error = $state('');
  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);
  let showFirewall = $state(false);
  let showLocal = $state(true);
  let evSource = $state('all');
  let editing = $state<{ name: string; enabled: boolean; maxretry: number; findtime: number; bantime: number } | null>(null);
  let banIp = $state('');
  let banJail = $state('');
  let ignoreText = $state<string | null>(null);
  /** Lists show this many rows until expanded. */
  const FEW = 5;
  let expanded = $state<Record<string, boolean>>({});
  const few = <T,>(key: string, list: T[], max = list.length): T[] => list.slice(0, expanded[key] ? max : FEW);
  let showChecks = $state(false);
  const IGNORED_KEY = 'sm.security.ignored';
  let ignored = $state<string[]>(JSON.parse(localStorage.getItem(IGNORED_KEY) ?? '[]'));
  const checkKey = (c: { id: string; title: string }) => `${c.id}|${c.title}`;
  function setIgnored(c: { id: string; title: string }, on: boolean) {
    const k = checkKey(c);
    ignored = on ? [...ignored.filter((x) => x !== k), k] : ignored.filter((x) => x !== k);
    localStorage.setItem(IGNORED_KEY, JSON.stringify(ignored));
  }

  let seq = 0;
  let loading = $state(false);
  const load = () => {
    const n = ++seq;
    loading = true;
    return api<SecurityOverview>(`/security?hours=${hours}`)
      .then((o) => {
        if (n !== seq) return; // a newer request (another window) wins
        ov = o;
        error = '';
      })
      .catch((e) => {
        if (n === seq) error = e.message;
      })
      .finally(() => {
        if (n === seq) loading = false;
      });
  };

  /** Poll again now, at the rate that fits (after starting a job, so its output follows at once). */
  let kick = () => {};
  onMount(() => {
    load();
    let t: ReturnType<typeof setTimeout>;
    let alive = true;
    const tick = () => {
      clearTimeout(t);
      t = setTimeout(() => load().finally(() => alive && tick()), ov?.fail2ban.job?.running ? 1000 : 30000);
    };
    kick = tick;
    tick();
    return () => {
      alive = false;
      clearTimeout(t);
    };
  });

  function setWindow(h: number) {
    hours = h;
    load();
  }

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 7000 : 4000);
  }

  async function run(key: string, path: string, body?: unknown, sure?: string) {
    if (sure && !confirm(sure)) return false;
    busy = key;
    try {
      const r = await post<{ message: string }>(path, body);
      flash('ok', r.message);
      return true;
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
      return false;
    } finally {
      busy = null;
      load();
    }
  }

  const jv = new JobView();
  /** Install or start fail2ban: a job, shown in the pop-up. */
  async function setup(sure: string) {
    if (!confirm(sure)) return;
    jv.starting();
    busy = 'setup';
    try {
      await post('/security/fail2ban/setup');
    } catch (e) {
      jv.refused();
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
    await load();
    jv.started();
    kick();
  }

  let f2b = $derived(ov?.fail2ban);
  let jails = $derived(f2b?.running ? f2b.jails : []);
  let present = $derived((ov?.sources ?? []).filter((s) => s.present));
  let issues = $derived((ov?.checks ?? []).filter((c) => c.level !== 'ok'));
  let problems = $derived(issues.filter((c) => !ignored.includes(checkKey(c))));
  let muted = $derived(issues.filter((c) => ignored.includes(checkKey(c))));
  let nBad = $derived(problems.filter((c) => c.level === 'bad').length);
  let fine = $derived((ov?.checks ?? []).filter((c) => c.level === 'ok'));
  $effect(() => {
    if (!jails.some((j) => j.name === banJail)) banJail = jails.find((j) => j.name !== 'recidive')?.name ?? jails[0]?.name ?? '';
  });
  /** The server's own networks not yet in the never-ban text being edited. */
  let missingNets = $derived.by(() => {
    const have = new Set((ignoreText ?? '').split(/[\s,]+/).filter(Boolean));
    return (f2b?.networks ?? []).filter((n) => !have.has(n));
  });
  let bannedNow = $derived(jails.reduce((n, j) => n + j.banned_now, 0));
  let offenders = $derived(
    (ov?.offenders ?? []).filter((o) => (showFirewall || o.sources.some((s) => s !== 'firewall')) && (showLocal || !o.local)),
  );
  let events = $derived((ov?.events ?? []).filter((e) => (evSource === 'all' ? e.source !== 'firewall' : e.source === evSource)).slice(0, 150));

  /** The jail that watches where an address showed up; else the first one. */
  function jailFor(o: Offender): string | null {
    const want: Record<string, string[]> = { ssh: ['sshd'], 'server-manager': ['server-manager'], web: ['nginx-botsearch', 'nginx-http-auth', 'apache-auth', 'apache-badbots'] };
    for (const s of o.sources) for (const j of want[s] ?? []) if (jails.some((x) => x.name === j)) return j;
    return jails.find((j) => j.name !== 'recidive')?.name ?? jails[0]?.name ?? null;
  }

  function ban(o: Offender) {
    const jail = jailFor(o);
    if (jail) run('ban:' + o.ip, '/security/fail2ban/ban', { jail, ip: o.ip }, `Ban ${o.ip} in the ${jail} jail?\n\nIt can't reach any port that jail guards until the ban ends (${banLen(jails.find((j) => j.name === jail)?.bantime ?? 0)}).`);
  }

  function unban(ip: string, jail = '') {
    run('unban:' + ip, '/security/fail2ban/unban', { jail, ip }, `Lift the ban on ${ip}${jail ? ` in ${jail}` : ' in every jail'}?`);
  }

  function manualBan() {
    const ip = banIp.trim();
    const jail = banJail || jails[0]?.name;
    if (!ip || !jail) return;
    run('manual', '/security/fail2ban/ban', { jail, ip }).then((ok) => ok && (banIp = ''));
  }

  function edit(j: Jail) {
    editing = { name: j.name, enabled: true, maxretry: j.maxretry || 5, findtime: j.findtime || 600, bantime: j.bantime || 3600 };
  }

  function enable(name: string) {
    const long = name === 'recidive';
    run('jail:' + name, '/security/fail2ban/jail', { name, enabled: true, maxretry: 5, findtime: long ? 86400 : 600, bantime: long ? 604800 : 3600 });
  }

  function disable(j: Jail) {
    run('jail:' + j.name, '/security/fail2ban/jail', { name: j.name, enabled: false, maxretry: j.maxretry || 5, findtime: j.findtime || 600, bantime: j.bantime || 3600 }, `Turn off the ${j.name} jail?\n\nIts current bans are lifted and it stops watching ${j.description || 'its log'}.`);
  }

  async function saveJail() {
    if (editing && (await run('jail:' + editing.name, '/security/fail2ban/jail', editing))) editing = null;
  }

  async function saveIgnore() {
    if (ignoreText === null) return;
    const ips = ignoreText.split(/[\s,]+/).filter(Boolean);
    if (await run('ignore', '/security/fail2ban/ignore', { ips })) ignoreText = null;
  }

  function banLen(s: number) {
    if (s < 0) return 'forever';
    return BANS.find((b) => b.s === s)?.label ?? dur(s);
  }
  function dur(s: number) {
    if (s % 86400 === 0) return `${s / 86400} day${s === 86400 ? '' : 's'}`;
    if (s % 3600 === 0) return `${s / 3600} hour${s === 3600 ? '' : 's'}`;
    return `${Math.round(s / 60)} min`;
  }
  /** Options for a select, keeping a value that isn't one of the presets. */
  const opts = (list: { s: number; label: string }[], v: number) => (list.some((x) => x.s === v) ? list : [...list, { s: v, label: dur(v) }].sort((a, b) => (a.s < 0 ? 1 : b.s < 0 ? -1 : a.s - b.s)));

  // ---------- chart ----------
  let chart = $derived.by(() => {
    if (!ov) return null;
    const ids = ov.sources.map((s) => s.id);
    const show = ids.map((id) => showFirewall || id !== 'firewall');
    const bars = ov.buckets.map((b) => ({ t: b.t, parts: b.counts.map((c, i) => (show[i] ? c : 0)) }));
    const max = Math.max(1, ...bars.map((b) => b.parts.reduce((a, c) => a + c, 0)));
    return { ids, bars, max };
  });
  const tickLabel = (t: number) => {
    const d = new Date(t * 1000);
    return hours > 24 ? d.toLocaleDateString(undefined, { weekday: 'short', day: 'numeric' }) : d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  };
  const evIcon = (e: SecEvent) => (e.kind === 'success' ? 'ok' : e.kind === 'ban' ? 'accent' : e.kind === 'probe' ? 'warn' : e.kind === 'unban' || e.kind === 'blocked' ? '' : 'bad');
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Security</h1>
      <p>
        Login attempts and probes{ov ? ` · scanned ${ago(ov.scanned * 1000)}` : ''}
      </p>
    </div>
    <div class="head-right">
    {#if ov?.fail2ban.job && jv.chip(ov.fail2ban.job)}<JobChip job={ov.fail2ban.job} onclick={() => jv.show()} />{/if}
    {#if ov}
      <button class="checks-btn" class:bad={nBad > 0} class:warn={!nBad && problems.length > 0} class:open={showChecks} onclick={() => (showChecks = !showChecks)} title="Security checks">
        <span class="dot" style:background={nBad ? 'var(--bad)' : problems.length ? 'var(--warn)' : 'var(--ok)'}></span>
        {problems.length ? [nBad && `${nBad} problem${nBad === 1 ? '' : 's'}`, problems.length - nBad && `${problems.length - nBad} warning${problems.length - nBad === 1 ? '' : 's'}`].filter(Boolean).join(', ') : 'All checks passed'}{muted.length ? ` · ${muted.length} ignored` : ''}
        <span class="caret">{showChecks ? '▴' : '▾'}</span>
      </button>
    {/if}
    <div class="seg" class:busy={loading}>
      {#each WINDOWS as w}<button class:on={hours === w.h} onclick={() => setWindow(w.h)}>{w.label}</button>{/each}
    </div>
    </div>
  </div>

  {#snippet more(key: string, total: number)}
    {#if total > FEW}
      <button class="ghost sm" onclick={() => (expanded[key] = !expanded[key])}>{expanded[key] ? 'Show fewer' : `Show all ${total}`}</button>
    {/if}
  {/snippet}

  {#if error && ov}<p class="err small">Couldn't refresh: {error}</p>{/if}
  {#if error && !ov}
    <p class="err">{error}</p>
  {:else if !ov || !f2b}
    <p class="muted">Reading the logs…</p>
  {:else}
    {#if showChecks}
      <section class="panel checks">
        {#each problems as c (checkKey(c))}
          <div class="check">
            <span class="pill {c.level}">{c.level === 'bad' ? 'Problem' : 'Warning'}</span>
            <span class="txt"><strong>{c.title}</strong>{#if c.detail}<span class="muted small">{` — ${c.detail}`}</span>{/if}</span>
            <button class="sm ghost" title="Hide this; it comes back if the situation changes" onclick={() => setIgnored(c, true)}>Ignore</button>
          </div>
        {/each}
        {#each muted as c (checkKey(c))}
          <div class="check dim">
            <span class="pill plain">Ignored</span>
            <span class="txt">{c.title}</span>
            <button class="sm ghost" onclick={() => setIgnored(c, false)}>Restore</button>
          </div>
        {/each}
        {#if fine.length}
          <div class="fine">{#each fine as c (checkKey(c))}<span class="pill ok" title={c.detail}>{c.title}</span>{/each}</div>
        {/if}
      </section>
    {/if}

    <section class="tiles">
      {#each present as s (s.id)}
        <div class="tile" title={s.note ?? ''}>
          <span class="dot" style:background={COLORS[s.id]}></span>
          <span class="lbl">{s.label}</span>
          <strong class="num">{s.failures.toLocaleString()}</strong>
          <span class="faint small">{s.id === 'firewall' ? 'blocked from ' : ''}{s.ips} address{s.ips === 1 ? '' : 'es'}</span>
          {#if s.note}<span class="note warn-text small">{s.note}</span>{/if}
        </div>
      {/each}
      <div class="tile">
        <span class="dot" style:background="var(--ok)"></span>
        <span class="lbl">Banned now</span>
        <strong class="num">{f2b.running ? bannedNow : '—'}</strong>
        <span class="faint small">{f2b.running ? `in ${jails.length} fail2ban jail${jails.length === 1 ? '' : 's'}` : f2b.installed ? 'fail2ban is stopped' : 'fail2ban not installed'}</span>
      </div>
    </section>

    {#if chart}
      <section class="panel chart">
        <header>
          <strong>Attempts over time</strong>
          <span class="legend">
            {#each ov.sources.filter((s) => s.present && (showFirewall || s.id !== 'firewall')) as s}<span><i style:background={COLORS[s.id]}></i>{s.label}</span>{/each}
          </span>
          <label class="toggle"><input type="checkbox" bind:checked={showFirewall} /> firewall blocks</label>
        </header>
        <div class="plot">
          <span class="ymax faint small num">{chart.max}</span>
          <div class="bars">
            {#each chart.bars as b}
              {@const total = b.parts.reduce((a, c) => a + c, 0)}
              <div class="col" title={`${tickLabel(b.t)}: ${total} attempt${total === 1 ? '' : 's'}${b.parts.map((c, i) => (c ? `\n${LABELS[chart.ids[i]]}: ${c}` : '')).join('')}`}>
                {#each b.parts as c, i}{#if c}<span style:height={`${(c / chart.max) * 100}%`} style:background={COLORS[chart.ids[i]]}></span>{/if}{/each}
              </div>
            {/each}
          </div>
          <div class="xaxis faint small">
            {#each [0, Math.floor(chart.bars.length / 2), chart.bars.length - 1] as i}<span>{chart.bars[i] ? tickLabel(chart.bars[i].t) : ''}</span>{/each}
          </div>
        </div>
      </section>
    {/if}

    <section class="block">
      <div class="block-head">
        <div>
          <h2>Who's knocking</h2>
          <p class="muted small">Addresses with failed logins or probes, most first. Bans go to the fail2ban jail that watches where they showed up.</p>
        </div>
        <span class="filters">
          <label class="toggle"><input type="checkbox" bind:checked={showLocal} /> LAN addresses</label>
          <label class="toggle"><input type="checkbox" bind:checked={showFirewall} /> firewall-only</label>
          {@render more('offenders', Math.min(offenders.length, 100))}
        </span>
      </div>
      {#if offenders.length}
        <div class="panel scroll">
          <table>
            <thead><tr><th>Address</th><th class="r">Attempts</th><th>Where</th><th>Names tried</th><th>Last seen</th><th>Status</th><th></th></tr></thead>
            <tbody>
              {#each few('offenders', offenders, 100) as o (o.ip)}
                <tr class:dim={o.local}>
                  <td class="mono ip">{o.ip}</td>
                  <td class="r num"><strong>{o.failures.toLocaleString()}</strong></td>
                  <td class="nowrap">{#each o.sources as s}<span class="src" style:--c={COLORS[s]}>{LABELS[s] ?? s}</span>{/each}</td>
                  <td class="users small">{#if o.users.length}<span class="mono">{o.users.slice(0, 5).join(', ')}</span>{#if o.users.length > 5}<span class="faint">{` +${o.users.length - 5}`}</span>{/if}{:else}<span class="faint">—</span>{/if}</td>
                  <td class="small nowrap" title={`first ${time(o.first * 1000)}\nlast ${time(o.last * 1000)}`}>{ago(o.last * 1000)}</td>
                  <td class="nowrap">
                    {#if o.succeeded}<span class="pill bad" title="This address also logged in successfully">logged in</span>{/if}
                    {#if o.banned.length}<span class="pill ok" title={o.banned.join(', ')}>banned</span>{:else if o.local}<span class="pill plain">LAN</span>{/if}
                  </td>
                  <td class="r nowrap">
                    {#if admin && f2b.running}
                      {#if o.banned.length}
                        <button class="sm ghost" disabled={!!busy} onclick={() => unban(o.ip)}>Unban</button>
                      {:else if jails.length}
                        <button class="sm" disabled={!!busy} onclick={() => ban(o)}>Ban</button>
                      {/if}
                    {/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else}
        <p class="muted small empty">No failed logins or probes in the last {WINDOWS.find((w) => w.h === hours)?.label ?? `${hours} hours`}.</p>
      {/if}
    </section>

    <div class="two">
      <section class="block">
        <div class="block-head">
          <h2>Recent activity</h2>
          <span class="filters"><select class="sm-select" bind:value={evSource}>
            <option value="all">All but firewall</option>
            {#each present as s}<option value={s.id}>{s.label}</option>{/each}
          </select>{@render more('events', events.length)}</span>
        </div>
        <div class="panel feed">
          {#each few('events', events) as e}
            <div class="ev" title={e.detail}>
              <span class="faint small nowrap t" title={time(e.t * 1000)}>{ago(e.t * 1000)}</span>
              <span class="src" style:--c={COLORS[e.source]}>{LABELS[e.source] ?? e.source}</span>
              {#if e.kind === 'invalid_user'}
                <span class="pill bad k mono" title="A user name that doesn't exist here">{e.user || '(blank name)'}</span>
              {:else}
                <span class="pill {evIcon(e)} k">{KINDS[e.kind] ?? e.kind}</span>
              {/if}
              <span class="what small">
                {#if e.user && e.kind !== 'invalid_user'}<span class="mono">{e.user}</span>{#if e.ip}<span class="faint">@</span>{/if}{/if}{#if e.ip}<span class="mono">{e.ip}</span>{/if}
              </span>
            </div>
          {:else}
            <p class="muted small pad">Nothing here.</p>
          {/each}
        </div>
      </section>

      <section class="block">
        <div class="block-head"><h2>Successful logins</h2>{@render more('logins', ov.logins.length)}</div>
        <div class="panel feed">
          {#each few('logins', ov.logins) as e}
            <div class="ev">
              <span class="faint small nowrap t" title={time(e.t * 1000)}>{ago(e.t * 1000)}</span>
              <span class="src" style:--c={COLORS[e.source]}>{LABELS[e.source] ?? e.source}</span>
              <span class="what small">
                <span class="mono">{e.user ?? '?'}</span><span class="faint">@</span><span class="mono">{e.ip ?? 'local'}</span>{#if e.detail}<span class="faint">{` · ${e.detail === 'publickey' ? 'key' : e.detail}`}</span>{/if}
              </span>
              {#if e.failures}<span class="pill bad k" title="Failed attempts from this address in the hour before this login">after {e.failures} failure{e.failures === 1 ? '' : 's'}</span>{/if}
            </div>
          {:else}
            <p class="muted small pad">No logins in this period.</p>
          {/each}
        </div>
      </section>
    </div>

    <section class="block">
      <div class="block-head">
        <div>
          <h2>fail2ban</h2>
          <p class="muted small">
            {#if !f2b.installed}
              Not installed. fail2ban watches the same logs and blocks an address at the firewall after too many failures.
            {:else if !f2b.running}
              Installed{f2b.version ? ` (${f2b.version})` : ''} but not running.
            {:else}
              Running{f2b.version ? ` · ${f2b.version}` : ''} · {jails.length} jail{jails.length === 1 ? '' : 's'} · never bans {f2b.ignore.join(', ') || 'nothing'}
            {/if}
          </p>
        </div>
        {#if admin && (!f2b.installed || !f2b.running)}
          <button class="primary" disabled={!!busy || !!f2b.job?.running} onclick={() => setup(f2b.installed ? 'Start fail2ban?' : 'Install fail2ban?\n\nIt starts with jails for SSH and Server Manager logins (5 failures in 10 minutes → banned for an hour) and for repeat offenders, and never bans this server\'s own LAN. Its bans are its own firewall rules; your ufw settings aren\'t changed.')}>
            {f2b.installed ? 'Start fail2ban' : 'Install fail2ban'}
          </button>
        {/if}
      </div>
      {#if f2b.error}<p class="err small">{f2b.error}</p>{/if}


      {#if f2b.running}
        <div class="panel">
          <table>
            <thead><tr><th>Jail</th><th class="r">Banned now</th><th class="r">Bans</th><th class="r">Failures</th><th>Rule</th><th></th></tr></thead>
            <tbody>
              {#each jails as j (j.name)}
                <tr>
                  <td>
                    <div class="banned">
                      <strong class="mono">{j.name}</strong>
                      {#each j.banned.slice(0, 12) as ip}<span class="chip mono">{ip}{#if admin}<button class="x" title="Unban" disabled={!!busy} onclick={() => unban(ip, j.name)}>×</button>{/if}</span>{/each}
                      {#if j.banned.length > 12}<span class="faint small">+{j.banned.length - 12}</span>{/if}
                    </div>
                    {#if j.description}<div class="faint small">{j.description}</div>{/if}
                  </td>
                  <td class="r num">{j.banned_now}</td>
                  <td class="r num">{j.banned_total}</td>
                  <td class="r num" title="failing now / total since fail2ban started">{j.failed_now} / {j.failed_total}</td>
                  <td class="small">
                    {#if editing?.name === j.name}
                      <span class="form">
                        <input type="number" min="1" max="100" bind:value={editing.maxretry} />
                        <span>failures in</span>
                        <select bind:value={editing.findtime}>{#each opts(FINDS, editing.findtime) as o}<option value={o.s}>{o.label}</option>{/each}</select>
                        <span>→ ban for</span>
                        <select bind:value={editing.bantime}>{#each opts(BANS, editing.bantime) as o}<option value={o.s}>{o.label}</option>{/each}</select>
                      </span>
                    {:else}
                      {j.maxretry} failures in {dur(j.findtime)} → banned {j.bantime < 0 ? 'forever' : `for ${banLen(j.bantime)}`}
                    {/if}
                  </td>
                  <td class="r nowrap">
                    {#if admin}
                      {#if editing?.name === j.name}
                        <button class="sm ghost" onclick={() => (editing = null)}>Cancel</button>
                        <button class="sm primary" disabled={!!busy} onclick={saveJail}>Save</button>
                      {:else}
                        <button class="sm ghost" disabled={!!busy} onclick={() => edit(j)}>Edit</button>
                        <button class="sm ghost danger" disabled={!!busy} onclick={() => disable(j)}>Turn off</button>
                      {/if}
                    {/if}
                  </td>
                </tr>
              {:else}
                <tr><td colspan="6" class="muted small">No jails are running.</td></tr>
              {/each}
            </tbody>
          </table>
        </div>

        {#if f2b.available.length && admin}
          <div class="avail">
            <span class="muted small">More jails for this server:</span>
            {#each f2b.available as a}
              <button class="sm" disabled={!!busy} title={a.description} onclick={() => enable(a.name)}>+ {a.name}</button>
            {/each}
          </div>
        {/if}

        {#if admin}
          <div class="tools">
            <div class="tool">
              <strong class="small">Ban an address</strong>
              <span class="row">
                <input class="mono" placeholder="203.0.113.5" bind:value={banIp} onkeydown={(e) => e.key === 'Enter' && manualBan()} />
                <select bind:value={banJail}>{#each jails as j}<option value={j.name}>{j.name}</option>{/each}</select>
                <button disabled={!!busy || !banIp.trim() || !jails.length} onclick={manualBan}>Ban</button>
              </span>
            </div>
            <div class="tool grow">
              <strong class="small">Never ban</strong>
              {#if ignoreText === null}
                <span class="row">
                  <span class="mono small ignore">{f2b.ignore.join('  ') || '—'}</span>
                  {#if f2b.networks.length}<span class="pill warn" title={f2b.networks.join('\n')}>{f2b.networks.length} own network{f2b.networks.length === 1 ? '' : 's'} missing</span>{/if}
                  <button class="sm ghost" onclick={() => (ignoreText = f2b!.ignore.join('\n'))}>Edit</button>
                </span>
              {:else}
                <textarea class="mono" rows="4" bind:value={ignoreText} placeholder="192.168.1.0/24"></textarea>
                {#if missingNets.length}
                  <button class="sm ghost addnets" title={missingNets.join('\n')} onclick={() => (ignoreText = [...(ignoreText ?? '').split(/[\s,]+/).filter(Boolean), ...missingNets].join('\n'))}>Add this server's networks ({missingNets.length})</button>
                {/if}
                <span class="row end">
                  <span class="faint small">Addresses or networks, one per line. Keep your LAN or VPN here so a mistyped password can't lock you out. This server's own addresses (loopback included) are always skipped.</span>
                  <button class="sm ghost" onclick={() => (ignoreText = null)}>Cancel</button>
                  <button class="sm primary" disabled={!!busy} onclick={saveIgnore}>Save</button>
                </span>
              {/if}
            </div>
          </div>
        {/if}

        {#if f2b.history.length}
          <div class="block-head sub"><h3>Ban history</h3>{@render more('history', Math.min(f2b.history.length, 30))}</div>
          <div class="panel feed hist">
            {#each few('history', f2b.history, 30) as e}
              <div class="ev">
                <span class="faint small nowrap t" title={time(e.t * 1000)}>{ago(e.t * 1000)}</span>
                <span class="pill {e.kind === 'ban' ? 'accent' : 'plain'} k">{KINDS[e.kind]}</span>
                <span class="what small"><span class="mono">{e.ip}</span><span class="faint">{` · ${e.detail}`}</span></span>
              </div>
            {/each}
          </div>
        {/if}
      {/if}
    </section>
  {/if}
</div>

{#if jv.open}
  <JobPopup job={jv.shown(ov?.fail2ban.job)} title="fail2ban" onclose={() => jv.close(ov?.fail2ban.job)} />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .err { color: var(--bad); }
  .warn-text { color: var(--warn); }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .r { text-align: right; }
  .seg { flex: none; white-space: nowrap; display: inline-flex; border: 1px solid var(--border-strong); border-radius: var(--radius-sm); overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: transparent; color: var(--muted); padding: 6px 12px; }
  .seg button + button { border-left: 1px solid var(--border-strong); }
  .seg.busy button.on { opacity: 0.6; }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }

  .checks { display: flex; flex-direction: column; margin-bottom: 10px; }
  .check { display: flex; align-items: center; gap: 10px; padding: 7px 12px; font-size: 13px; border-bottom: 1px solid var(--border); }
  .check .txt { flex: 1; min-width: 0; }
  .check .pill, .check button { flex: none; }
  .check.dim { opacity: 0.6; }
  .checks .fine { padding: 8px 12px; }
  .head-right { display: flex; align-items: center; gap: 10px; flex: none; }
  .checks-btn { display: inline-flex; align-items: center; gap: 7px; padding: 6px 12px; font-size: 13px; white-space: nowrap; background: var(--surface); border: 1px solid var(--border-strong); color: var(--text); }
  .checks-btn .dot { width: 8px; height: 8px; border-radius: 50%; }
  .checks-btn .caret { color: var(--muted); font-size: 10px; }
  .checks-btn.bad { border-color: color-mix(in srgb, var(--bad) 55%, transparent); }
  .checks-btn.warn { border-color: color-mix(in srgb, var(--warn) 45%, transparent); }
  .fine { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 2px; }

  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px; margin-bottom: 14px; }
  .tile { display: grid; grid-template-columns: auto 1fr; align-items: center; column-gap: 8px; row-gap: 2px; padding: 12px 14px; border-radius: var(--radius); background: var(--surface); border: 1px solid var(--border); }
  .tile .dot { width: 8px; height: 8px; border-radius: 50%; }
  .tile .lbl { color: var(--muted); font-size: 12.5px; }
  .tile strong { grid-column: 1 / -1; font-size: 24px; font-weight: 600; letter-spacing: -0.02em; }
  .tile .faint, .tile .note { grid-column: 1 / -1; }

  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .scroll { overflow-x: auto; }
  .scroll table { min-width: 860px; }
  .panel td { padding: 7px 10px; font-size: 13px; }
  .panel th { padding-left: 10px; padding-right: 10px; white-space: nowrap; }
  .chart { margin-bottom: 24px; }
  .chart header { display: flex; align-items: center; gap: 14px; padding: 10px 14px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .legend { display: flex; gap: 12px; flex: 1; font-size: 12px; color: var(--muted); flex-wrap: wrap; }
  .legend i { display: inline-block; width: 8px; height: 8px; border-radius: 2px; margin-right: 5px; }
  .toggle { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; color: var(--muted); cursor: pointer; white-space: nowrap; }
  .toggle input { accent-color: var(--accent); padding: 0; }
  .plot { position: relative; padding: 14px 14px 8px 46px; }
  .ymax { position: absolute; left: 14px; top: 10px; }
  .bars { height: 130px; display: flex; align-items: flex-end; gap: 2px; border-bottom: 1px solid var(--border); border-left: 1px solid var(--border); }
  .col { flex: 1; height: 100%; display: flex; flex-direction: column-reverse; min-width: 2px; }
  .col:hover { background: rgba(255, 255, 255, 0.03); }
  .col span { display: block; width: 100%; opacity: 0.85; }
  .col span:last-child { border-radius: 2px 2px 0 0; }
  .xaxis { display: flex; justify-content: space-between; padding-top: 4px; }

  .block { margin-bottom: 24px; }
  .block-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; margin-bottom: 10px; min-height: 32px; }
  .block-head p { margin: 2px 0 0; }
  h2 { margin: 0; font-size: 15px; }
  .filters { display: inline-flex; align-items: center; gap: 14px; }
  .empty { padding: 14px 0; }
  tr.dim td { color: var(--muted); }
  .ip { white-space: nowrap; }
  .users { max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .src { display: inline-block; font-size: 11.5px; padding: 1px 7px; margin-right: 4px; border-radius: 5px; color: var(--c); background: color-mix(in srgb, var(--c) 14%, transparent); white-space: nowrap; }
  .block-head.sub { margin-top: 18px; align-items: center; }
  .block-head h3 { margin: 0; font-size: 14px; }
  .pill + .pill { margin-left: 4px; }

  .two { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 18px; }
  @media (max-width: 1100px) { .two { grid-template-columns: 1fr; } }
  .sm-select { padding: 3px 8px; font-size: 12.5px; }
  .feed { max-height: 380px; overflow: auto; }
  /* A fixed height, so both feeds line up row for row whatever each row holds. */
  .ev { display: flex; align-items: center; gap: 8px; height: 32px; box-sizing: border-box; padding: 0 12px; border-bottom: 1px solid var(--border); min-width: 0; line-height: 18px; }
  .ev:last-child { border-bottom-color: transparent; }
  .ev .t { width: 62px; flex: none; }
  .ev .src { flex: none; line-height: 16px; }
  .ev .k { flex: none; font-size: 11px; padding: 1px 7px; line-height: 16px; }
  .ev .k.mono { max-width: 180px; overflow: hidden; white-space: nowrap; }
  .ev .what { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pad { padding: 12px; margin: 0; }

  .banned { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 6px; }
  .banned strong { margin-right: 4px; }
  .chip { display: inline-flex; align-items: center; gap: 2px; font-size: 11.5px; padding: 1px 2px 1px 7px; border-radius: 5px; background: var(--surface-2); }
  .chip .x { all: unset; cursor: pointer; padding: 0 5px; color: var(--faint); border-radius: 4px; }
  .chip .x:hover { color: var(--bad); }
  .form { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .form input { width: 64px; padding: 4px 8px; }
  .form select { padding: 4px 8px; }
  .avail { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; margin-top: 10px; }
  .tools { display: flex; gap: 12px; margin-top: 12px; flex-wrap: wrap; }
  .tool { display: flex; flex-direction: column; gap: 8px; padding: 12px 14px; border-radius: var(--radius); background: var(--surface); border: 1px solid var(--border); }
  .tool.grow { flex: 1; min-width: 320px; }
  .row { display: flex; align-items: center; gap: 8px; }
  .row.end { justify-content: flex-end; }
  .row.end .faint { margin-right: auto; }
  .row input { width: 220px; padding: 6px 10px; }
  .row select { padding: 6px 10px; }
  .ignore { color: var(--muted); word-spacing: 4px; flex: 1; }
  textarea { font: inherit; color: var(--text); background: var(--bg-2); border: 1px solid var(--border-strong); border-radius: var(--radius-sm); padding: 8px 11px; resize: vertical; }
  .hist { max-height: 260px; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
