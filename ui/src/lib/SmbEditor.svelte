<script lang="ts">
  /** Drawer to create or edit one SMB share. Parameters the form doesn't know stay as written. */
  import { ApiError, post } from './api';
  import FolderPicker from './FolderPicker.svelte';
  import Icon from './Icon.svelte';
  import type { SmbShare } from './types';

  let {
    share,
    etag,
    globalFruit,
    onclose,
    onsaved,
  }: {
    /** null: new share */
    share: SmbShare | null;
    etag: string;
    /** [global] loads vfs_fruit (Apple extensions) for every share. */
    globalFruit: boolean;
    onclose: () => void;
    onsaved: (message: string) => void;
  } = $props();

  const TM = 'fruit:time machine';
  const TM_SIZE = 'fruit:time machine max size';
  const norm = (k: string) => k.toLowerCase().replace(/[\s_]/g, '');
  const isKey = (k: string, want: string) => norm(k) === norm(want);

  // svelte-ignore state_referenced_locally
  const init = share;
  let name = $state(init?.name ?? '');
  let path = $state(init?.path ?? '');
  let comment = $state(init?.comment ?? '');
  let readOnly = $state(init ? init.read_only : false);
  let browseable = $state(init?.browseable ?? true);
  let guest = $state(init?.guest_ok ?? false);
  let validUsers = $state(init?.valid_users ?? '');
  let writeList = $state(init?.write_list ?? '');
  const extraInit = init?.extra ?? [];
  let timeMachine = $state(extraInit.some(([k, v]) => isKey(k, TM) && /^(yes|true|1)$/i.test(v)));
  let tmSize = $state(extraInit.find(([k]) => isKey(k, TM_SIZE))?.[1] ?? '');
  // Everything else, editable as key = value rows.
  let extra = $state<{ k: string; v: string }[]>(extraInit.filter(([k]) => !isKey(k, TM) && !isKey(k, TM_SIZE)).map(([k, v]) => ({ k, v })));

  let busy = $state(false);
  let error = $state('');

  let shareFruit = $derived(extra.some((e) => isKey(e.k, 'vfs objects') && /\bfruit\b/.test(e.v)));
  let macReady = $derived(globalFruit || shareFruit);

  async function save(e: Event) {
    e.preventDefault();
    busy = true;
    error = '';
    const kept: [string, string][] = extra.filter((x) => x.k.trim()).map((x) => [x.k.trim(), x.v.trim()]);
    // Time Machine settings go back where they were, or at the end.
    if (timeMachine) {
      kept.push([extraInit.find(([k]) => isKey(k, TM))?.[0] ?? TM, 'yes']);
      if (tmSize.trim()) kept.push([extraInit.find(([k]) => isKey(k, TM_SIZE))?.[0] ?? TM_SIZE, tmSize.trim()]);
      // Time Machine needs the fruit module; add it to this share if [global] doesn't load it.
      if (!macReady) {
        const i = kept.findIndex(([k]) => isKey(k, 'vfs objects'));
        if (i < 0) kept.unshift(['vfs objects', 'catia fruit streams_xattr']);
        else {
          const mods = kept[i][1].split(/\s+/).filter((m) => m && !['catia', 'fruit', 'streams_xattr'].includes(m));
          kept[i] = [kept[i][0], ['catia', 'fruit', 'streams_xattr', ...mods].join(' ')];
        }
      }
    }
    const body: SmbShare = {
      name: name.trim(),
      path: path.trim(),
      comment,
      read_only: readOnly,
      browseable,
      guest_ok: guest,
      valid_users: validUsers,
      write_list: readOnly ? writeList : '',
      extra: kept,
    };
    try {
      const r = await post<{ message: string }>('/shares/smb', { etag, original: share?.name ?? null, share: body });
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
<form class="drawer" onsubmit={save} aria-label={share ? `Edit ${share.name}` : 'New SMB share'}>
  <header>
    <div>
      <h2>{share ? share.name : 'New SMB share'}</h2>
      <p class="muted">Saved to /etc/samba/smb.conf in place; other lines are left as they are.</p>
    </div>
    <button type="button" class="ghost sm" onclick={onclose} aria-label="Close"><Icon name="x" size={16} /></button>
  </header>

  <div class="body">
    <div class="two">
      <label>Name<input bind:value={name} required placeholder="Media" /></label>
      <label>Comment<input bind:value={comment} placeholder="Shown in the network browser" /></label>
    </div>
    <label>Folder<FolderPicker bind:value={path} /></label>

    <fieldset>
      <legend>Access</legend>
      <div class="seg">
        <button type="button" class:on={!readOnly} onclick={() => (readOnly = false)}>Read &amp; write</button>
        <button type="button" class:on={readOnly} onclick={() => (readOnly = true)}>Read only</button>
      </div>
      <label>Allowed users <span class="faint">users and @groups, e.g. <code>alice @family</code>; empty: any Samba user</span>
        <input bind:value={validUsers} placeholder="@family" spellcheck="false" />
      </label>
      {#if readOnly}
        <label>Can still write <span class="faint">users and @groups allowed to write to this read-only share</span>
          <input bind:value={writeList} placeholder="alice" spellcheck="false" />
        </label>
      {/if}
      <label class="check"><input type="checkbox" bind:checked={guest} /> Guest access (no password)</label>
      <label class="check"><input type="checkbox" bind:checked={browseable} /> Visible when browsing the network</label>
    </fieldset>

    <fieldset>
      <legend>macOS</legend>
      <label class="check"><input type="checkbox" bind:checked={timeMachine} /> Time Machine backup destination</label>
      {#if timeMachine}
        <label>Maximum size <span class="faint">optional, e.g. 2T; Time Machine prunes old backups to stay under it</span>
          <input bind:value={tmSize} placeholder="2T" class="short" />
        </label>
      {/if}
      <p class="hint">
        {#if globalFruit}
          Apple extensions (vfs_fruit) are on for every share in [global].
        {:else if shareFruit}
          This share loads Apple extensions (vfs_fruit).
        {:else if timeMachine}
          Apple extensions aren't loaded in [global]; saving adds <code>vfs objects = catia fruit streams_xattr</code> to this share.
        {:else}
          Apple extensions (vfs_fruit) aren't loaded for this share.
        {/if}
      </p>
    </fieldset>

    <fieldset>
      <legend>Other parameters</legend>
      <p class="hint">Everything else in this share's section, exactly as written in smb.conf.</p>
      {#each extra as row, i}
        <div class="kv">
          <input class="mono" bind:value={row.k} placeholder="parameter" spellcheck="false" />
          <span class="eq">=</span>
          <input class="mono" bind:value={row.v} placeholder="value" spellcheck="false" />
          <button type="button" class="ghost sm" aria-label="Remove {row.k}" onclick={() => extra.splice(i, 1)}><Icon name="x" size={14} /></button>
        </div>
      {/each}
      <div><button type="button" class="sm" onclick={() => extra.push({ k: '', v: '' })}>Add parameter</button></div>
    </fieldset>
  </div>

  <footer>
    {#if error}<p class="err">{error}</p>{/if}
    <div class="actions">
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
      <button type="submit" class="primary" disabled={busy || !name.trim() || !path.trim()}>{busy ? 'Saving…' : share ? 'Save' : 'Create share'}</button>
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
  label span { font-size: 11.5px; }
  .two { display: grid; grid-template-columns: 1fr 1.4fr; gap: 12px; }
  fieldset { border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px 14px; margin: 0; display: flex; flex-direction: column; gap: 10px; }
  legend { font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; padding: 0 6px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13.5px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 8px; overflow: hidden; align-self: flex-start; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 6px 14px; font-size: 13px; color: var(--muted); }
  .seg button.on { background: var(--accent-dim); color: var(--accent); }
  .hint { margin: 0; font-size: 12px; color: var(--faint); }
  code { font-family: var(--mono); font-size: 11.5px; color: var(--muted); }
  .short { max-width: 120px; }
  .kv { display: grid; grid-template-columns: 1fr auto 1.3fr auto; gap: 6px; align-items: center; }
  .kv input { font-size: 12.5px; min-width: 0; }
  .eq { color: var(--faint); }
  footer { border-top: 1px solid var(--border); padding: 12px 20px 16px; display: flex; flex-direction: column; gap: 8px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .err { color: var(--bad); font-size: 13px; margin: 0; white-space: pre-wrap; }
  @keyframes slide { from { transform: translateX(30px); opacity: 0; } }
</style>
