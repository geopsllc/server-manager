<script lang="ts">
  /** Pick a disk to re-add, add, or replace a member with, then confirm. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import { capacity, healthCls, healthLabel, shortModel } from './format';
  import Icon from './Icon.svelte';
  import type { MdArray, MemberOp, RaidCandidate } from './types';

  let {
    array,
    replacing = null,
    onclose,
    ondone,
  }: { array: MdArray; replacing?: string | null; onclose: () => void; ondone: (message: string) => void } = $props();

  let cands = $state<RaidCandidate[] | null>(null);
  let error = $state('');
  let picked = $state<RaidCandidate | null>(null);
  let busy = $state(false);

  onMount(() => {
    api<RaidCandidate[]>(`/raid/${array.name}/candidates`)
      .then((c) => (cands = c))
      .catch((e) => (error = e.message));
  });

  let former = $derived(replacing ? [] : (cands ?? []).filter((c) => c.former_member && !c.blocked));
  let fresh = $derived((cands ?? []).filter((c) => !c.former_member && !c.blocked));
  let blocked = $derived((cands ?? []).filter((c) => c.blocked));

  let op = $derived<MemberOp>(replacing ? 'replace' : picked?.former_member ? 're-add' : 'add');
  let title = $derived(replacing ? `Replace ${replacing}` : array.degraded > 0 ? `Rebuild /dev/${array.name}` : `Add a disk to /dev/${array.name}`);

  /** What will happen, in plain words, for the confirm step. */
  let steps = $derived.by(() => {
    const c = picked;
    if (!c) return [];
    const out: string[] = [];
    if (c.partition_from) out.push(`Erase ${c.disk} and copy the partition table from ${c.partition_from}, creating ${c.device}.`);
    else if (!c.former_member) out.push(`Anything on ${c.device} is overwritten.`);
    if (op === 're-add') {
      out.push(`Re-add ${c.device}. With a write-intent bitmap only the blocks changed since it dropped out are resynced; otherwise md adds it back with a full rebuild.`);
    } else if (op === 'replace') {
      out.push(`Add ${c.device} and copy ${replacing} onto it while ${replacing} stays in the array, so redundancy is kept the whole time.`);
      out.push(`When the copy finishes, ${replacing} is marked faulty and can be removed.`);
    } else if (array.degraded > 0) {
      out.push(`Add ${c.device}: md starts rebuilding /dev/${array.name} onto it right away (takes hours on large disks).`);
    } else {
      out.push(`Add ${c.device} as a hot spare: md rebuilds onto it automatically if a member fails.`);
    }
    return out;
  });

  async function wipe(c: RaidCandidate) {
    const typed = prompt(`Erase everything on ${c.disk} (${shortModel(c.model) || 'disk'}, ${capacity(c.size_bytes)})?\n\n${c.blocked}\n\nThis removes its partition table and all signatures. Type ${c.disk} to confirm.`);
    if (typed === null) return;
    error = '';
    try {
      await post(`/disks/${c.disk}/wipe`, { confirm: typed.trim() });
      cands = await api<RaidCandidate[]>(`/raid/${array.name}/candidates`);
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
    }
  }

  async function go() {
    if (!picked) return;
    busy = true;
    error = '';
    const q = replacing ? `?with=${encodeURIComponent(picked.device)}` : '';
    const dev = replacing ?? picked.device;
    try {
      const r = await post<{ message: string }>(`/raid/${array.name}/members/${encodeURIComponent(dev)}/${op}${q}`);
      ondone(r.message);
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <div class="dialog" role="dialog" aria-label={title}>
    <header>
      <h2>{title}</h2>
      <button class="ghost sm" onclick={onclose} disabled={busy} aria-label="Close"><Icon name="x" size={16} /></button>
    </header>

    {#if picked}
      <div class="confirm">
        <div class="chosen">
          <strong class="mono">{picked.device}</strong>
          <span class="muted">{shortModel(picked.model) || picked.disk} · {capacity(picked.size_bytes)}</span>
        </div>
        <ol>
          {#each steps as s}<li>{s}</li>{/each}
        </ol>
        {#if picked.health && picked.health !== 'ok'}
          <p class="warn-text">SMART says this disk is {healthLabel(picked.health).toLowerCase()}. Check the Disks page before trusting it with the array.</p>
        {/if}
        {#if error}<p class="err">{error}</p>{/if}
        <div class="actions">
          <button onclick={() => ((picked = null), (error = ''))} disabled={busy}>Back</button>
          <button class={picked.former_member ? 'primary' : 'primary danger-fill'} onclick={go} disabled={busy}>
            {busy ? 'Working…' : op === 're-add' ? 'Re-add' : op === 'replace' ? 'Erase and replace' : 'Erase and add'}
          </button>
        </div>
      </div>
    {:else if error}
      <p class="err">{error}</p>
    {:else if cands === null}
      <p class="muted">Looking for disks…</p>
    {:else}
      {#if former.length}
        <h3>Former members</h3>
        <p class="hint">These dropped out of or were removed from /dev/{array.name} and still carry its RAID superblock.</p>
        <ul>
          {#each former as c}
            <li>
              <div class="what"><strong class="mono">{c.device}</strong><span class="muted">{shortModel(c.model) || c.disk} · {capacity(c.size_bytes)}</span></div>
              {#if c.health}<span class="pill {healthCls(c.health)}">{healthLabel(c.health)}</span>{/if}
              <button class="sm primary" onclick={() => (picked = c)}>Re-add…</button>
            </li>
          {/each}
        </ul>
      {/if}

      <h3>{former.length ? 'Other unused disks' : 'Unused disks'}</h3>
      {#if fresh.length}
        <ul>
          {#each fresh as c}
            <li>
              <div class="what">
                <strong class="mono">{c.device}</strong>
                <span class="muted">{shortModel(c.model) || c.disk} · {capacity(c.size_bytes)}{c.partition_from ? ` · partitioned like ${c.partition_from}` : c.device !== c.disk ? ' · empty partition, used as is' : ''}</span>
              </div>
              {#if c.health}<span class="pill {healthCls(c.health)}">{healthLabel(c.health)}</span>{/if}
              <button class="sm" onclick={() => (picked = c)}>{replacing ? 'Use…' : 'Add…'}</button>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="hint">No blank disk large enough. Disks that are mounted or part of an array aren't listed.</p>
      {/if}

      {#if blocked.length}
        <h3>Can't be used</h3>
        <ul class="blocked">
          {#each blocked as c}
            <li>
              <div class="what"><strong class="mono">{c.device}</strong><span class="muted">{shortModel(c.model) || c.disk} · {capacity(c.size_bytes)}</span></div>
              <span class="why">{c.blocked}</span>
              {#if !c.blocked?.startsWith('Too small')}<button class="sm wipe" onclick={() => wipe(c)}>Wipe {c.disk}…</button>{/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; animation: fade 0.15s; }
  .dialog { width: min(560px, calc(100vw - 32px)); max-height: calc(100vh - 64px); overflow-y: auto; background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px 22px; display: flex; flex-direction: column; gap: 10px; box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5); animation: rise 0.18s ease; }
  header { display: flex; align-items: center; justify-content: space-between; }
  h2 { margin: 0; font-size: 17px; }
  h3 { margin: 8px 0 0; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
  p { margin: 0; }
  .hint { color: var(--faint); font-size: 12.5px; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  li { display: flex; align-items: center; gap: 10px; padding: 9px 12px; background: var(--bg-2); border: 1px solid var(--border); border-radius: 9px; }
  .what { flex: 1; display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .what span { font-size: 12.5px; }
  .blocked li { opacity: 0.75; flex-wrap: wrap; }
  .why { flex-basis: 100%; font-size: 12.5px; color: var(--faint); }
  .wipe { align-self: flex-start; }
  .confirm { display: flex; flex-direction: column; gap: 12px; }
  .chosen { display: flex; align-items: baseline; gap: 10px; }
  ol { margin: 0; padding-left: 20px; display: flex; flex-direction: column; gap: 6px; color: var(--muted); font-size: 13.5px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .err { color: var(--bad); font-size: 13px; }
  .warn-text { color: var(--warn); font-size: 13px; }
  :global(button.danger-fill) { background: var(--bad) !important; border-color: var(--bad) !important; color: #1a0d0d !important; }
  @keyframes fade { from { opacity: 0; } }
  @keyframes rise { from { opacity: 0; transform: translateY(8px) scale(0.98); } }
</style>
