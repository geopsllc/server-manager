<script lang="ts">
  /** Drawer to create or edit one NFS export. */
  import { ApiError, post } from './api';
  import FolderPicker from './FolderPicker.svelte';
  import Icon from './Icon.svelte';
  import type { NfsExport } from './types';

  let {
    exp,
    etag,
    onclose,
    onsaved,
  }: { exp: NfsExport | null; etag: string; onclose: () => void; onsaved: (message: string) => void } = $props();

  interface Row {
    host: string;
    rw: boolean;
    sync: boolean;
    squash: boolean;
    /** Options not covered by the toggles, in their original order. */
    other: string;
  }

  const KNOWN = ['rw', 'ro', 'sync', 'async', 'root_squash', 'no_root_squash'];
  function toRow(host: string, options: string): Row {
    const o = options.split(',').map((x) => x.trim()).filter(Boolean);
    return {
      host,
      rw: o.includes('rw'),
      sync: !o.includes('async'),
      squash: !o.includes('no_root_squash'),
      other: o.filter((x) => !KNOWN.includes(x)).join(','),
    };
  }
  function toOptions(r: Row): string {
    const o = [r.rw ? 'rw' : 'ro', r.sync ? 'sync' : 'async'];
    if (!r.squash) o.push('no_root_squash');
    return [...o, ...r.other.split(',').map((x) => x.trim()).filter(Boolean)].join(',');
  }

  // svelte-ignore state_referenced_locally
  const init = exp;
  let path = $state(init?.path ?? '');
  let rows = $state<Row[]>(init?.clients.map((c) => toRow(c.host, c.options)) ?? [{ host: '10.0.0.0/24', rw: true, sync: true, squash: true, other: 'no_subtree_check' }]);
  let busy = $state(false);
  let error = $state('');

  async function save(e: Event) {
    e.preventDefault();
    busy = true;
    error = '';
    const body: NfsExport = { path: path.trim(), clients: rows.filter((r) => r.host.trim()).map((r) => ({ host: r.host.trim(), options: toOptions(r) })) };
    // Untouched clients keep their exact option strings (order and all).
    body.clients = body.clients.map((c, i) => {
      const orig = init?.clients[i];
      return orig && orig.host === c.host && toOptions(toRow(orig.host, orig.options)) === c.options ? orig : c;
    });
    try {
      const r = await post<{ message: string }>('/shares/nfs', { etag, original: exp?.path ?? null, export: body });
      onsaved(r.message);
    } catch (err) {
      error = err instanceof ApiError ? err.message : String(err);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="scrim" role="presentation" onclick={() => !busy && onclose()}></div>
<form class="drawer" onsubmit={save} aria-label={exp ? `Edit ${exp.path}` : 'New NFS export'}>
  <header>
    <div>
      <h2 class:mono={!!exp}>{exp ? exp.path : 'New NFS export'}</h2>
      <p class="muted">Saved to /etc/exports in place, then applied with <code>exportfs -ra</code>.</p>
    </div>
    <button type="button" class="ghost sm" onclick={onclose} aria-label="Close"><Icon name="x" size={16} /></button>
  </header>

  <div class="body">
    <label>Folder<FolderPicker bind:value={path} /></label>

    <fieldset>
      <legend>Clients</legend>
      <p class="hint">A host, IP, network (<code>10.0.0.0/24</code>), wildcard (<code>*.lan</code>) or <code>*</code> for everyone.</p>
      {#each rows as r, i}
        <div class="client">
          <div class="line">
            <input class="mono host" bind:value={r.host} placeholder="10.0.0.0/24" spellcheck="false" />
            <div class="seg">
              <button type="button" class:on={r.rw} onclick={() => (r.rw = true)}>Read &amp; write</button>
              <button type="button" class:on={!r.rw} onclick={() => (r.rw = false)}>Read only</button>
            </div>
            <button type="button" class="ghost sm" aria-label="Remove {r.host}" disabled={rows.length === 1} onclick={() => rows.splice(i, 1)}><Icon name="x" size={14} /></button>
          </div>
          <div class="line opts">
            <label class="check" title="Write to disk before replying (safer; async is faster but can lose data on power loss)"><input type="checkbox" bind:checked={r.sync} /> sync</label>
            <label class="check" title="Map the client's root user to nobody (recommended unless the client needs root, e.g. VM images or backups)"><input type="checkbox" bind:checked={r.squash} /> squash root</label>
            <input class="mono other" bind:value={r.other} placeholder="other options, e.g. no_subtree_check" spellcheck="false" />
          </div>
        </div>
      {/each}
      <div><button type="button" class="sm" onclick={() => rows.push({ host: '', rw: false, sync: true, squash: true, other: 'no_subtree_check' })}>Add client</button></div>
    </fieldset>
  </div>

  <footer>
    {#if error}<p class="err">{error}</p>{/if}
    <div class="actions">
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
      <button type="submit" class="primary" disabled={busy || !path.trim() || !rows.some((r) => r.host.trim())}>{busy ? 'Saving…' : exp ? 'Save' : 'Create export'}</button>
    </div>
  </footer>
</form>

<style>
  .scrim { position: fixed; inset: 0; z-index: 19; background: rgba(8, 9, 11, 0.35); }
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(600px, 94vw); background: var(--bg-2); border-left: 1px solid var(--border-strong); box-shadow: -20px 0 60px rgba(0, 0, 0, 0.45); display: flex; flex-direction: column; z-index: 20; animation: slide 0.18s ease; }
  header { display: flex; justify-content: space-between; gap: 12px; padding: 18px 20px 14px; border-bottom: 1px solid var(--border); }
  h2 { margin: 0; font-size: 17px; }
  header p { margin: 4px 0 0; font-size: 12.5px; }
  .body { flex: 1; overflow-y: auto; padding: 16px 20px 24px; display: flex; flex-direction: column; gap: 16px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); }
  fieldset { border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px 14px; margin: 0; display: flex; flex-direction: column; gap: 10px; }
  legend { font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; padding: 0 6px; }
  .hint { margin: 0; font-size: 12px; color: var(--faint); }
  code { font-family: var(--mono); font-size: 11.5px; color: var(--muted); }
  .client { display: flex; flex-direction: column; gap: 7px; padding: 10px; border-radius: 9px; background: var(--surface); border: 1px solid var(--border); }
  .line { display: flex; align-items: center; gap: 8px; }
  .host { flex: 1; min-width: 0; }
  .opts { gap: 14px; }
  .other { flex: 1; min-width: 0; font-size: 12.5px; }
  .check { flex-direction: row; align-items: center; gap: 6px; color: var(--text); font-size: 13px; white-space: nowrap; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 8px; overflow: hidden; flex: none; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 6px 12px; font-size: 12.5px; color: var(--muted); }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }
  footer { border-top: 1px solid var(--border); padding: 12px 20px 16px; display: flex; flex-direction: column; gap: 8px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .err { color: var(--bad); font-size: 13px; margin: 0; white-space: pre-wrap; }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
