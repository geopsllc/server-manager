<script lang="ts">
  /** Build a new md array from blank disks and/or empty partitions. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import { capacity, healthCls, healthLabel, shortModel } from './format';
  import Icon from './Icon.svelte';
  import type { RaidCandidate } from './types';

  let { onclose, ondone }: { onclose: () => void; ondone: (message: string) => void } = $props();

  const LEVELS = [
    { id: 'raid1', label: 'RAID 1', min: 2, what: 'Mirror: every disk holds a full copy. Survives all but one disk failing.' },
    { id: 'raid5', label: 'RAID 5', min: 3, what: 'One disk of parity. Survives one disk failing.' },
    { id: 'raid6', label: 'RAID 6', min: 4, what: 'Two disks of parity. Survives any two disks failing.' },
    { id: 'raid10', label: 'RAID 10', min: 4, what: 'Striped mirrors: fast, half the space. Survives one failure per mirror.' },
  ];

  let cands = $state<RaidCandidate[] | null>(null);
  let error = $state('');
  let level = $state('raid5');
  let name = $state('');
  let chosen = $state<string[]>([]);
  let confirming = $state(false);
  let busy = $state(false);

  const load = () =>
    api<RaidCandidate[]>('/raid/new/candidates')
      .then((c) => (cands = c))
      .catch((e) => (error = e.message));
  onMount(() => {
    load();
  });

  let usable = $derived((cands ?? []).filter((c) => !c.blocked));
  let blocked = $derived((cands ?? []).filter((c) => c.blocked));
  let lv = $derived(LEVELS.find((l) => l.id === level)!);
  let picked = $derived(usable.filter((c) => chosen.includes(c.device)));
  let sameDisk = $derived(new Set(picked.map((c) => c.disk)).size !== picked.length);
  // New partitions are sized to the smallest member (minus 100 MiB of slack).
  let member = $derived(picked.length ? Math.min(...picked.map((c) => c.size_bytes)) : 0);
  let usableBytes = $derived.by(() => {
    const n = picked.length;
    if (!n) return 0;
    return level === 'raid1' ? member : level === 'raid5' ? member * (n - 1) : level === 'raid6' ? member * (n - 2) : (member * n) / 2;
  });
  let wasted = $derived(picked.reduce((s, c) => s + c.size_bytes - member, 0));
  let problem = $derived(
    picked.length < lv.min
      ? `${lv.label} needs at least ${lv.min} members`
      : sameDisk
        ? 'Two members are on the same disk: a single disk failure would take out both'
        : !/^[A-Za-z0-9_-]{1,16}$/.test(name)
          ? 'Give the array a name (letters, digits, - and _)'
          : '',
  );

  const isDisk = (c: RaidCandidate) => c.device === c.disk;

  async function wipe(c: RaidCandidate) {
    const typed = prompt(`Erase everything on ${c.disk} (${shortModel(c.model) || 'disk'}, ${capacity(c.size_bytes)})?\n\n${c.blocked}\n\nThis removes its partition table and all signatures. Type ${c.disk} to confirm.`);
    if (typed === null) return;
    try {
      await post(`/disks/${c.disk}/wipe`, { confirm: typed.trim() });
      await load();
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
    }
  }

  async function create() {
    busy = true;
    error = '';
    try {
      const r = await post<{ message: string }>('/raid/create', { level, disks: chosen, name });
      ondone(r.message);
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
      confirming = false;
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <div class="dialog" role="dialog" aria-label="Create array">
    <header>
      <h2>Create RAID array</h2>
      <button class="ghost sm" onclick={onclose} disabled={busy} aria-label="Close"><Icon name="x" size={16} /></button>
    </header>

    {#if confirming}
      <ol>
        {#each picked as c}
          <li>
            {#if isDisk(c)}
              Erase <strong class="mono">{c.disk}</strong> and create one Linux RAID partition on it
            {:else}
              Use the existing partition <strong class="mono">{c.device}</strong> as it is
            {/if}
          </li>
        {/each}
        <li>Create a {lv.label} array named <strong>{name}</strong> from {picked.length} members, about {capacity(usableBytes)} usable</li>
        <li>Record it in mdadm.conf so it's assembled at boot. The initial sync runs in the background; the array is usable right away</li>
      </ol>
      {#if error}<p class="err">{error}</p>{/if}
      <div class="actions">
        <button onclick={() => (confirming = false)} disabled={busy}>Back</button>
        <button class="primary danger-fill" onclick={create} disabled={busy}>{busy ? 'Creating…' : 'Erase and create'}</button>
      </div>
    {:else}
      <div class="levels">
        {#each LEVELS as l}
          <button class="level" class:on={level === l.id} onclick={() => (level = l.id)}>
            <strong>{l.label}</strong>
            <span>{l.what}</span>
          </button>
        {/each}
      </div>

      <label class="name">Name <input bind:value={name} placeholder="tank" maxlength="16" spellcheck="false" /></label>

      <h3>Members</h3>
      {#if error}
        <p class="err">{error}</p>
      {:else if cands === null}
        <p class="muted">Looking for disks…</p>
      {:else if !usable.length}
        <p class="hint">No blank disks or empty partitions. Disks in use aren't listed; ones with old data are below.</p>
      {:else}
        <ul>
          {#each usable as c}
            <li>
              <label class="pick">
                <input type="checkbox" value={c.device} bind:group={chosen} />
                <div class="what">
                  <strong class="mono">{c.device}</strong>
                  <span class="muted">{shortModel(c.model) || c.disk} · {capacity(c.size_bytes)} · {isDisk(c) ? 'blank disk: gets one RAID partition' : 'empty partition: used as is'}</span>
                </div>
                {#if c.health}<span class="pill {healthCls(c.health)}">{healthLabel(c.health)}</span>{/if}
              </label>
            </li>
          {/each}
        </ul>
      {/if}

      {#if blocked.length}
        <h3>Not usable yet</h3>
        <ul class="blocked">
          {#each blocked as c}
            <li>
              <div class="what"><strong class="mono">{c.device}</strong><span class="muted">{shortModel(c.model) || c.disk} · {capacity(c.size_bytes)}</span><span class="why">{c.blocked}</span></div>
              <button class="sm" onclick={() => wipe(c)}>Wipe {c.disk}…</button>
            </li>
          {/each}
        </ul>
      {/if}

      <div class="summary">
        {#if picked.length}
          <span>{picked.length} × {capacity(member)} → <strong>{capacity(usableBytes)}</strong> usable</span>
          {#if wasted > 1e9}<span class="warn-text">{capacity(wasted)} unused on larger members</span>{/if}
        {/if}
        {#if problem}<span class="faint">{problem}</span>{/if}
      </div>
      <div class="actions">
        <button onclick={onclose}>Cancel</button>
        <button class="primary" disabled={!!problem} onclick={() => (confirming = true)}>Review…</button>
      </div>
    {/if}
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; animation: fade 0.15s; }
  .dialog { width: min(620px, calc(100vw - 32px)); max-height: calc(100vh - 64px); overflow-y: auto; background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px 22px; display: flex; flex-direction: column; gap: 10px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); }
  header { display: flex; align-items: center; justify-content: space-between; }
  h2 { margin: 0; font-size: 17px; }
  h3 { margin: 6px 0 0; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
  .levels { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .level { text-align: left; display: flex; flex-direction: column; gap: 3px; padding: 10px 12px; background: var(--bg-2); border: 1px solid var(--border); border-radius: 10px; }
  .level span { font-size: 12px; color: var(--muted); line-height: 1.35; }
  .level.on { border-color: var(--accent); background: var(--accent-dim); }
  .name { display: flex; align-items: center; gap: 10px; font-size: 13px; color: var(--muted); }
  .name input { width: 200px; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  ul li { background: var(--bg-2); border: 1px solid var(--border); border-radius: 9px; }
  .pick { display: flex; align-items: center; gap: 10px; padding: 9px 12px; cursor: pointer; }
  .pick input { width: 15px; height: 15px; accent-color: var(--accent); }
  .blocked li { display: flex; align-items: center; gap: 10px; padding: 9px 12px; }
  .what { flex: 1; display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .what span { font-size: 12.5px; }
  .why { color: var(--faint); }
  .hint { color: var(--faint); font-size: 12.5px; margin: 0; }
  .summary { display: flex; flex-direction: column; gap: 3px; font-size: 13px; min-height: 20px; margin-top: 4px; }
  .warn-text { color: var(--warn); font-size: 12.5px; }
  ol { margin: 0; padding-left: 20px; display: flex; flex-direction: column; gap: 7px; color: var(--muted); font-size: 13.5px; }
  ol strong { color: var(--text); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  .err { color: var(--bad); font-size: 13px; margin: 0; white-space: pre-wrap; }
  @keyframes fade { from { opacity: 0; } }
</style>
