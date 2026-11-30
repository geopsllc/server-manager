<script lang="ts">
  /** Filesystems on arrays and disks: create, mount (fstab), unmount, expand. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import Card from './Card.svelte';
  import { ago, capacity, level, time } from './format';
  import type { ConfigBackup, Volume } from './types';

  let { admin, flash }: { admin: boolean; flash: (cls: string, text: string) => void } = $props();

  let vols = $state<Volume[] | null>(null);
  let etag = $state('');
  let error = $state('');
  let busy = $state<string | null>(null);
  let dlg = $state<
    | { mode: 'mkfs'; v: Volume; fstype: string; label: string }
    | { mode: 'mount'; v: Volume; mountpoint: string; options: string }
    | { mode: 'unmount'; v: Volume; remove: boolean }
    | { mode: 'history'; list: ConfigBackup[] | null }
    | null
  >(null);
  let err = $state('');

  export const load = () =>
    api<{ volumes: Volume[]; fstab_etag: string }>('/volumes')
      .then((r) => ((vols = r.volumes), (etag = r.fstab_etag), (error = '')))
      .catch((e) => (error = e.message));
  onMount(() => {
    load();
    const t = setInterval(load, 15000);
    return () => clearInterval(t);
  });

  const isMd = (v: Volume) => v.kind.startsWith('raid');
  const kindLabel = (v: Volume) => (isMd(v) ? v.kind.replace('raid', 'RAID ') : v.kind === 'part' ? 'partition' : v.kind);
  const opts = (s: string) => s.split(',').filter(Boolean);
  const has = (s: string, o: string) => opts(s).includes(o);
  function toggle(o: string) {
    if (dlg?.mode !== 'mount') return;
    const list = opts(dlg.options);
    dlg.options = (has(dlg.options, o) ? list.filter((x) => x !== o) : [...list, o]).join(',') || 'defaults';
  }

  async function act(key: string, path: string, body: unknown) {
    busy = key;
    err = '';
    try {
      const r = await post<{ message: string }>(path, body);
      flash('ok', r.message);
      dlg = null;
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
      if (!dlg) flash('bad', err);
    } finally {
      busy = null;
      load();
    }
  }

  function submit(e: Event) {
    e.preventDefault();
    if (!dlg) return;
    if (dlg.mode === 'mkfs') act(dlg.v.device, `/volumes/${dlg.v.device}/mkfs`, { fstype: dlg.fstype, label: dlg.label });
    if (dlg.mode === 'mount') act(dlg.v.device, `/volumes/${dlg.v.device}/mount`, { etag, mountpoint: dlg.mountpoint.trim(), options: dlg.options.trim() });
    if (dlg.mode === 'unmount') act(dlg.v.device, '/unmount', { etag, mountpoint: dlg.v.mountpoint ?? dlg.v.fstab?.mountpoint, remove_entry: dlg.remove });
  }

  function expand(v: Volume) {
    if (!confirm(`Grow the ${v.fstype} filesystem at ${v.mountpoint} to fill /dev/${v.device} (${capacity(v.size_bytes)})?\n\nThis works while it's mounted and in use.`)) return;
    act(v.device, `/volumes/${v.device}/expand`, {});
  }

  async function history() {
    dlg = { mode: 'history', list: null };
    try {
      const list = await api<ConfigBackup[]>('/shares/fstab/backups');
      if (dlg?.mode === 'history') dlg.list = list;
    } catch (e) {
      flash('bad', e instanceof Error ? e.message : String(e));
      dlg = null;
    }
  }

  async function restore(b: ConfigBackup) {
    if (!confirm(`Restore /etc/fstab to the version from ${time(b.time_ms)}?\n\nIt takes effect at the next mount or boot; the current version is backed up first.`)) return;
    try {
      const r = await post<{ message: string }>(`/shares/fstab/backups/${b.id}/restore`);
      flash('ok', r.message);
      dlg = null;
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
    load();
  }
</script>

<Card title="Volumes and mounts" icon="disk" span={12}>
  {#snippet extra()}
    {#if admin}<button class="ghost sm" onclick={history}>fstab history</button>{/if}
  {/snippet}
  {#if error}
    <p class="err">{error}</p>
  {:else if !vols}
    <p class="muted">Loading…</p>
  {:else}
    <table class="vols">
      <thead><tr><th>Device</th><th>Filesystem</th><th>Mounted at</th><th style="width: 30%">Usage</th><th></th></tr></thead>
      <tbody>
        {#each vols as v}
          {@const used = v.fs_size && v.fs_used != null ? (v.fs_used / v.fs_size) * 100 : null}
          {@const where = v.mountpoint ?? v.fstab?.mountpoint}
          <tr class:sys={v.system}>
            <td class="nowrap">
              {#if v.device}
                <strong class="mono">/dev/{v.device}</strong><span class="faint small">{kindLabel(v)} · {capacity(v.size_bytes)}</span>
              {:else}
                <span class="bad-text mono">{v.fstab?.spec}</span><span class="bad-text small">device not found</span>
              {/if}
            </td>
            <td class="nowrap">
              {#if v.fstype}
                {v.fstype}{#if v.label}<span class="muted small">{v.label}</span>{/if}
              {:else if v.device}
                <span class="faint">none</span>
              {:else}
                <span class="muted">{v.fstab?.fstype}</span>
              {/if}
            </td>
            <td class="nowrap" title={v.fstab ? `fstab: ${v.fstab.spec} ${v.fstab.mountpoint} ${v.fstab.fstype} ${v.fstab.options}` : undefined}>
              {#if where}<span class="mono" class:muted={!v.mountpoint}>{where}</span>{:else}<span class="faint">—</span>{/if}
              {#if v.system}
                <span class="faint small">system</span>
              {:else if v.fstab && !v.mountpoint}
                <span class="warn-text small">not mounted</span>
              {:else if v.mountpoint && !v.fstab}
                <span class="warn-text small" title="Not in /etc/fstab, so it won't mount at boot">not in fstab</span>
              {:else if v.fstab && v.fstab.options !== 'defaults'}
                <span class="faint small">{v.fstab.options.replace(/^defaults,/, '')}</span>
              {/if}
            </td>
            <td>
              {#if used != null}
                <div class="usage">
                  <div class="bar"><span class="heat-x" style:width="{used}%" style:--p={Math.max(used, 1)}></span></div>
                  <span class="num muted">{capacity(v.fs_used ?? 0)} / {capacity(v.fs_size ?? 0)}</span>
                </div>
              {/if}
            </td>
            <td class="r">
              {#if admin && !v.system}
                <span class="row-actions">
                  {#if v.device && !v.fstype && isMd(v)}
                    <button class="sm primary" disabled={!!busy} onclick={() => ((err = ''), (dlg = { mode: 'mkfs', v, fstype: 'ext4', label: '' }))}>Create filesystem…</button>
                  {/if}
                  {#if v.can_expand}
                    <button class="sm primary" disabled={!!busy} onclick={() => expand(v)} title="{capacity(v.size_bytes - (v.fs_size ?? 0))} more available on the device">{busy === v.device ? 'Expanding…' : `Expand +${capacity(v.size_bytes - (v.fs_size ?? 0))}`}</button>
                  {/if}
                  {#if v.device && v.fstype && !v.mountpoint}
                    <button class="sm primary" disabled={!!busy} onclick={() => ((err = ''), (dlg = { mode: 'mount', v, mountpoint: v.fstab?.mountpoint ?? `/${v.label || v.device}`, options: v.fstab?.options ?? 'defaults,nofail' }))}>Mount…</button>
                  {/if}
                  {#if v.device && v.mountpoint}
                    <button class="sm" disabled={!!busy} onclick={() => ((err = ''), (dlg = { mode: 'mount', v, mountpoint: v.mountpoint!, options: v.fstab?.options ?? 'defaults,nofail' }))}>{v.fstab ? 'Options…' : 'Add to fstab…'}</button>
                  {/if}
                  {#if v.mountpoint || v.fstab}
                    <button class="sm" disabled={!!busy} onclick={() => ((err = ''), (dlg = { mode: 'unmount', v, remove: !v.device }))}>{v.mountpoint ? 'Unmount…' : 'Remove…'}</button>
                  {/if}
                </span>
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</Card>

{#if dlg}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && (dlg = null)}>
    <form class="dialog" onsubmit={submit}>
      {#if dlg.mode === 'mkfs'}
        <h2>Create a filesystem on /dev/{dlg.v.device}</h2>
        <p class="muted">{capacity(dlg.v.size_bytes)} {kindLabel(dlg.v)}. Anything on it is overwritten.</p>
        <div class="seg">
          <button type="button" class:on={dlg.fstype === 'ext4'} onclick={() => dlg?.mode === 'mkfs' && (dlg.fstype = 'ext4')}>ext4</button>
          <button type="button" class:on={dlg.fstype === 'xfs'} onclick={() => dlg?.mode === 'mkfs' && (dlg.fstype = 'xfs')}>xfs</button>
        </div>
        <p class="hint">{dlg.fstype === 'ext4' ? 'ext4: the safe default; can grow and shrink. 1% is reserved for root.' : 'xfs: good with very large files and arrays; can grow but never shrink.'}</p>
        <label>Label <input bind:value={dlg.label} maxlength={dlg.fstype === 'xfs' ? 12 : 16} placeholder="tank" spellcheck="false" required /></label>
      {:else if dlg.mode === 'mount'}
        <h2>{dlg.v.mountpoint ? `Mount options for ${dlg.v.mountpoint}` : `Mount /dev/${dlg.v.device}`}</h2>
        <p class="muted">Written to /etc/fstab (validated and backed up), so it mounts at every boot.</p>
        <label>Mount point
          <input class="mono" bind:value={dlg.mountpoint} disabled={!!dlg.v.mountpoint} placeholder="/tank" spellcheck="false" required />
        </label>
        <label>Options <input class="mono" bind:value={dlg.options} spellcheck="false" required /></label>
        <div class="toggles">
          <label class="check" title="Boot carries on if this volume is missing or broken, instead of dropping to an emergency shell"><input type="checkbox" checked={has(dlg.options, 'nofail')} onchange={() => toggle('nofail')} /> nofail (recommended)</label>
          <label class="check" title="Don't write access times on every read: fewer writes, faster"><input type="checkbox" checked={has(dlg.options, 'noatime')} onchange={() => toggle('noatime')} /> noatime</label>
        </div>
      {:else if dlg.mode === 'unmount'}
        <h2>{dlg.v.mountpoint ? `Unmount ${dlg.v.mountpoint}` : `Remove ${dlg.v.fstab?.mountpoint}`}</h2>
        {#if dlg.v.mountpoint}<p class="muted">Shares and containers using it lose access until it's mounted again. Nothing on the disk is deleted.</p>{/if}
        {#if dlg.v.fstab}
          <label class="check"><input type="checkbox" bind:checked={dlg.remove} disabled={!dlg.v.device} /> Also remove it from /etc/fstab (otherwise it mounts again at boot)</label>
        {/if}
      {:else if dlg.mode === 'history'}
        <h2>/etc/fstab history</h2>
        <p class="muted">A copy is saved before every change made here (the last 30).</p>
        {#if dlg.list === null}
          <p class="muted">Loading…</p>
        {:else if !dlg.list.length}
          <p class="muted">No changes made from Server Manager yet.</p>
        {:else}
          <ul>
            {#each dlg.list as b}
              <li>
                <div><strong>{time(b.time_ms)}</strong> <span class="faint">{ago(b.time_ms)}</span><div class="muted note">{b.note}</div></div>
                <button type="button" class="sm" onclick={() => restore(b)}>Restore</button>
              </li>
            {/each}
          </ul>
        {/if}
      {/if}
      {#if err}<p class="err">{err}</p>{/if}
      <div class="actions">
        <button type="button" onclick={() => (dlg = null)} disabled={!!busy}>{dlg.mode === 'history' ? 'Close' : 'Cancel'}</button>
        {#if dlg.mode === 'mkfs'}
          <button type="submit" class="primary danger-fill" disabled={!!busy || !dlg.label}>{busy ? 'Creating…' : 'Create filesystem'}</button>
        {:else if dlg.mode === 'mount'}
          <button type="submit" class="primary" disabled={!!busy}>{busy ? 'Saving…' : dlg.v.mountpoint ? 'Save' : 'Mount'}</button>
        {:else if dlg.mode === 'unmount'}
          <button type="submit" class="primary" disabled={!!busy}>{busy ? 'Working…' : dlg.v.mountpoint ? 'Unmount' : 'Remove'}</button>
        {/if}
      </div>
    </form>
  </div>
{/if}

<style>
  .small { font-size: 12px; margin-left: 8px; }
  .nowrap { white-space: nowrap; }
  .note { font-size: 12px; }
  .vols td { padding-top: 6px; padding-bottom: 6px; }
  .r { text-align: right; white-space: nowrap; }
  .row-actions { display: inline-flex; gap: 6px; }
  tr.sys td { color: var(--muted); }
  .usage { display: flex; align-items: center; gap: 10px; }
  .usage .bar { flex: 1; }
  .usage span { font-size: 12px; white-space: nowrap; }
  .bad-text { color: var(--bad); }
  .warn-text { color: var(--warn); }
  .err { color: var(--bad); font-size: 13px; margin: 0; white-space: pre-wrap; }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .dialog { width: min(480px, calc(100vw - 32px)); max-height: calc(100vh - 80px); overflow-y: auto; background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; font-size: 13px; }
  .hint { color: var(--faint); font-size: 12.5px !important; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .toggles { display: flex; gap: 18px; }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 8px; overflow: hidden; align-self: flex-start; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 6px 16px; font-size: 13px; color: var(--muted); }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  li { display: flex; justify-content: space-between; align-items: center; gap: 10px; padding: 9px 12px; background: var(--bg-2); border: 1px solid var(--border); border-radius: 9px; font-size: 13px; }
</style>
