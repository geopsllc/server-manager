<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import Icon from '../lib/Icon.svelte';
  import NfsEditor from '../lib/NfsEditor.svelte';
  import SmbEditor from '../lib/SmbEditor.svelte';
  import { ago, time } from '../lib/format';
  import type { ConfigBackup, Me, NfsExport, PathInfo, SharesInfo, SmbShare } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let info = $state<SharesInfo | null>(null);
  let error = $state('');
  let toast = $state<{ cls: string; text: string } | null>(null);
  let smbEdit = $state<{ share: SmbShare | null } | null>(null);
  let nfsEdit = $state<{ exp: NfsExport | null } | null>(null);
  let history = $state<{ file: 'smb' | 'nfs'; list: ConfigBackup[] | null } | null>(null);
  let showGlobal = $state(false);

  const load = () =>
    api<SharesInfo>('/shares')
      .then((i) => ((info = i), (error = '')))
      .catch((e) => (error = e.message));
  onMount(() => {
    load();
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), 4000);
  }
  const fail = (e: unknown) => flash('bad', e instanceof ApiError ? e.message : String(e));

  const norm = (k: string) => k.toLowerCase().replace(/[\s_]/g, '');
  const param = (list: [string, string][], key: string) => list.find(([k]) => norm(k) === norm(key))?.[1];
  const yes = (v?: string) => !!v && /^(yes|true|1|on)$/i.test(v);

  let globalFruit = $derived(/\bfruit\b/.test(param(info?.smb?.global ?? [], 'vfs objects') ?? ''));
  let macGlobals = $derived((info?.smb?.global ?? []).filter(([k, v]) => k.toLowerCase().startsWith('fruit:') || (norm(k) === 'vfsobjects' && /fruit/.test(v))).length);

  const mode = (p: PathInfo) => (p.mode & 0o7777).toString(8).padStart(4, '0');

  function tags(s: SmbShare) {
    const t: { text: string; cls?: string; title?: string }[] = [];
    t.push(s.read_only ? { text: s.write_list ? 'Read only*' : 'Read only', title: s.write_list ? `Writable by ${s.write_list}` : undefined } : { text: 'Read & write', cls: 'accent' });
    if (s.guest_ok) t.push({ text: 'Guest', cls: 'warn', title: 'Anyone on the network, no password' });
    if (!s.browseable) t.push({ text: 'Hidden', title: 'Not listed when browsing the network' });
    if (yes(param(s.extra, 'fruit:time machine'))) {
      const max = param(s.extra, 'fruit:time machine max size');
      t.push({ text: max ? `Time Machine · ${max}` : 'Time Machine', cls: 'violet' });
    }
    return t;
  }

  async function deleteSmb(s: SmbShare) {
    if (!confirm(`Remove the SMB share "${s.name}"?\n\nOnly the share definition is removed from smb.conf; the files in ${s.path} are not touched. A backup of smb.conf is kept.`)) return;
    try {
      const r = await post<{ message: string }>('/shares/smb/delete', { etag: info!.smb!.etag, name: s.name });
      flash('ok', r.message);
    } catch (e) {
      fail(e);
    }
    load();
  }

  async function deleteNfs(x: NfsExport) {
    if (!confirm(`Stop exporting ${x.path} over NFS?\n\nClients that have it mounted lose access. The files are not touched. A backup of /etc/exports is kept.`)) return;
    try {
      const r = await post<{ message: string }>('/shares/nfs/delete', { etag: info!.nfs!.etag, path: x.path });
      flash('ok', r.message);
    } catch (e) {
      fail(e);
    }
    load();
  }

  async function openHistory(file: 'smb' | 'nfs') {
    history = { file, list: null };
    try {
      history.list = await api<ConfigBackup[]>(`/shares/${file}/backups`);
    } catch (e) {
      fail(e);
      history = null;
    }
  }

  async function restore(b: ConfigBackup) {
    const name = history!.file === 'smb' ? '/etc/samba/smb.conf' : '/etc/exports';
    if (!confirm(`Restore ${name} to the version from ${time(b.time_ms)}?\n\nThe current version is backed up first, so this can be undone too.`)) return;
    try {
      const r = await post<{ message: string }>(`/shares/${history!.file}/backups/${b.id}/restore`);
      flash('ok', r.message);
      history = null;
    } catch (e) {
      fail(e);
    }
    load();
  }

  const saved = (m: string) => {
    smbEdit = null;
    nfsEdit = null;
    flash('ok', m);
    load();
  };
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Shares</h1>
      <p>SMB (Samba) and NFS shares. Changes are made in place in smb.conf and /etc/exports; comments and settings you don't touch stay exactly as written.</p>
    </div>
  </div>

  {#if error}
    <p class="err">{error}</p>
  {:else if !info}
    <p class="muted">Loading…</p>
  {:else}
    <div class="grid">
      <Card title="SMB shares" icon="shares" span={12}>
        {#snippet extra()}
          {#if info?.smb}
            <span class="pill {info.smb.running ? 'ok' : 'bad'}">smbd {info.smb.running ? 'running' : 'stopped'}</span>
            {#if admin}
              <button class="ghost sm" onclick={() => openHistory('smb')}>History</button>
              <button class="sm primary" onclick={() => (smbEdit = { share: null })}>New share</button>
            {/if}
          {/if}
        {/snippet}
        {#if !info.smb}
          <p class="muted">Samba isn't installed (no /etc/samba/smb.conf). Install it with <code>sudo apt install samba</code>.</p>
        {:else}
          <table>
            <thead><tr><th>Share</th><th>Folder</th><th>Users</th><th>Access</th><th></th></tr></thead>
            <tbody>
              {#each info.smb.shares as s}
                <tr>
                  <td>
                    <strong>{s.name}</strong>
                    {#if s.comment}<div class="sub muted">{s.comment}</div>{/if}
                  </td>
                  <td>
                    <span class="mono">{s.path || '—'}</span>
                    {#if s.path_info}
                      <div class="sub {s.path_info.exists ? 'faint' : 'bad-text'}">
                        {s.path_info.exists ? `${s.path_info.owner}:${s.path_info.group} · ${mode(s.path_info)}` : 'Folder missing'}
                      </div>
                    {/if}
                  </td>
                  <td class="mono muted">{s.valid_users || (s.special ? '' : 'any user')}</td>
                  <td>
                    <div class="tags">
                      {#each tags(s) as t}<span class="tag {t.cls ?? ''}" title={t.title}>{t.text}</span>{/each}
                    </div>
                  </td>
                  <td class="r">
                    {#if s.special}
                      <span class="faint small" title="[homes], [printers] and [print$] are special sections: edit them in smb.conf">edit by hand</span>
                    {:else if admin}
                      <span class="row-actions">
                        <button class="sm" onclick={() => (smbEdit = { share: s })}>Edit</button>
                        <button class="ghost sm danger" title="Remove share" aria-label="Remove {s.name}" onclick={() => deleteSmb(s)}><Icon name="x" size={14} /></button>
                      </span>
                    {/if}
                  </td>
                </tr>
              {:else}
                <tr><td colspan="5" class="muted">No shares defined.</td></tr>
              {/each}
            </tbody>
          </table>

          <button class="ghost sm global-toggle" onclick={() => (showGlobal = !showGlobal)}>
            <span class="chev" class:open={showGlobal}><Icon name="chevron" size={14} /></span>
            Global settings · {info.smb.global.length}{macGlobals ? ` · ${macGlobals} macOS` : ''}
          </button>
          {#if showGlobal}
            <div class="globals">
              {#each info.smb.global as [k, v]}
                <div class:mac={k.toLowerCase().startsWith('fruit:') || (norm(k) === 'vfsobjects' && /fruit/.test(v))}>
                  <span class="mono k">{k}</span><span class="mono v">{v}</span>
                </div>
              {/each}
              <p class="faint small">[global] is shown for reference; edit it in /etc/samba/smb.conf.</p>
            </div>
          {/if}
        {/if}
      </Card>

      <Card title="NFS exports" icon="network" span={12}>
        {#snippet extra()}
          {#if info?.nfs}
            <span class="pill {info.nfs.running ? 'ok' : 'bad'}">nfs-server {info.nfs.running ? 'running' : 'stopped'}</span>
            {#if admin}
              <button class="ghost sm" onclick={() => openHistory('nfs')}>History</button>
              <button class="sm primary" onclick={() => (nfsEdit = { exp: null })}>New export</button>
            {/if}
          {/if}
        {/snippet}
        {#if !info.nfs}
          <p class="muted">The NFS server isn't installed. Install it with <code>sudo apt install nfs-kernel-server</code>.</p>
        {:else}
          <table>
            <thead><tr><th>Folder</th><th>Clients</th><th></th></tr></thead>
            <tbody>
              {#each info.nfs.exports as x}
                <tr>
                  <td>
                    <span class="mono">{x.path}</span>
                    {#if x.path_info}
                      <div class="sub {x.path_info.exists ? 'faint' : 'bad-text'}">
                        {x.path_info.exists ? `${x.path_info.owner}:${x.path_info.group} · ${mode(x.path_info)}` : 'Folder missing'}
                      </div>
                    {/if}
                  </td>
                  <td>
                    <div class="clients">
                      {#each x.clients as c}
                        <span class="client">
                          <strong class="mono">{c.host || '*'}</strong>
                          <span class="tag {c.options.split(',').includes('rw') ? 'accent' : ''}">{c.options.split(',').includes('rw') ? 'rw' : 'ro'}</span>
                          {#if c.options.split(',').includes('no_root_squash')}<span class="tag warn" title="Client root has root access to these files">no_root_squash</span>{/if}
                          <span class="mono faint opts">{c.options.split(',').filter((o) => !['rw', 'ro', 'no_root_squash'].includes(o)).join(',')}</span>
                        </span>
                      {/each}
                    </div>
                  </td>
                  <td class="r">
                    {#if admin}
                      <span class="row-actions">
                        <button class="sm" onclick={() => (nfsEdit = { exp: x })}>Edit</button>
                        <button class="ghost sm danger" title="Stop exporting" aria-label="Remove {x.path}" onclick={() => deleteNfs(x)}><Icon name="x" size={14} /></button>
                      </span>
                    {/if}
                  </td>
                </tr>
              {:else}
                <tr><td colspan="3" class="muted">Nothing exported.</td></tr>
              {/each}
            </tbody>
          </table>
        {/if}
      </Card>
    </div>
  {/if}
</div>

{#if smbEdit && info?.smb}
  <SmbEditor share={smbEdit.share} etag={info.smb.etag} {globalFruit} onclose={() => (smbEdit = null)} onsaved={saved} />
{/if}
{#if nfsEdit && info?.nfs}
  <NfsEditor exp={nfsEdit.exp} etag={info.nfs.etag} onclose={() => (nfsEdit = null)} onsaved={saved} />
{/if}

{#if history}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && (history = null)}>
    <div class="dialog" role="dialog" aria-label="History">
      <header>
        <h2>{history.file === 'smb' ? 'smb.conf' : '/etc/exports'} history</h2>
        <button class="ghost sm" aria-label="Close" onclick={() => (history = null)}><Icon name="x" size={16} /></button>
      </header>
      <p class="muted small">A copy is saved before every change made here (the last 30).</p>
      {#if history.list === null}
        <p class="muted">Loading…</p>
      {:else if !history.list.length}
        <p class="muted">No changes made from Server Manager yet.</p>
      {:else}
        <ul>
          {#each history.list as b}
            <li>
              <div>
                <strong>{time(b.time_ms)}</strong> <span class="faint small">{ago(b.time_ms)}</span>
                <div class="muted small">{b.note}</div>
              </div>
              <button class="sm" onclick={() => restore(b)}>Restore</button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  </div>
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 16px; }
  .sub { font-size: 12px; margin-top: 2px; }
  .small { font-size: 12px; }
  .r { text-align: right; white-space: nowrap; }
  .row-actions { display: inline-flex; gap: 4px; }
  .danger { color: var(--bad); }
  .bad-text { color: var(--bad); }
  .tags, .clients { display: flex; flex-wrap: wrap; gap: 5px; }
  .clients { flex-direction: column; gap: 4px; }
  .client { display: flex; align-items: center; gap: 6px; font-size: 13px; }
  .opts { font-size: 11.5px; }
  .tag { font-size: 11.5px; padding: 2px 8px; border-radius: 999px; background: var(--surface-2); color: var(--muted); white-space: nowrap; }
  .tag.accent { background: var(--accent-dim); color: var(--accent); }
  .tag.warn { background: var(--warn-dim); color: var(--warn); }
  .tag.violet { background: color-mix(in srgb, var(--accent-2) 16%, transparent); color: var(--accent-2); }
  code { font-family: var(--mono); font-size: 12px; }
  .global-toggle { margin-top: 10px; display: inline-flex; align-items: center; gap: 6px; padding-left: 4px; }
  .chev { display: inline-flex; transition: transform 0.15s; }
  .chev.open { transform: rotate(90deg); }
  .globals { margin-top: 6px; display: grid; grid-template-columns: repeat(auto-fill, minmax(360px, 1fr)); gap: 2px 18px; padding: 10px 12px; background: var(--bg-2); border: 1px solid var(--border); border-radius: 9px; }
  .globals div { display: flex; gap: 10px; font-size: 12.5px; padding: 2px 0; min-width: 0; }
  .globals .k { color: var(--muted); flex: none; width: 46%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .globals .v { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .globals .mac .k, .globals .mac .v { color: var(--accent-2); }
  .globals p { grid-column: 1 / -1; margin: 6px 0 0; }
  .err { color: var(--bad); }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .dialog { width: min(520px, calc(100vw - 32px)); max-height: calc(100vh - 80px); overflow-y: auto; background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 18px 20px 20px; display: flex; flex-direction: column; gap: 10px; }
  .dialog header { display: flex; justify-content: space-between; align-items: center; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; }
  .dialog ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .dialog li { display: flex; justify-content: space-between; align-items: center; gap: 10px; padding: 9px 12px; background: var(--bg-2); border: 1px solid var(--border); border-radius: 9px; font-size: 13px; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
