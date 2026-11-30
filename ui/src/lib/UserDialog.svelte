<script lang="ts">
  /** Create a user, or edit one: details, groups, password, Samba, disable, delete. */
  import { ApiError, post } from './api';
  import { GROUP_NOTES, USEFUL_SYSTEM } from './groupInfo';
  import type { UserAccount, UsersOverview } from './types';

  let {
    ov,
    user,
    onclose,
    ondone,
  }: { ov: UsersOverview; user: UserAccount | null; onclose: () => void; ondone: (message: string, close: boolean) => void } = $props();

  // Form fields start from the user as opened; status (Samba, disabled) follows reloads.
  // svelte-ignore state_referenced_locally
  const u0 = user;
  let u = $derived(u0 ? (ov.users.find((x) => x.name === u0.name) ?? u0) : null);
  // svelte-ignore state_referenced_locally
  const isMe = u0?.name === ov.me;

  let name = $state('');
  let fullName = $state(u0?.full_name ?? '');
  let login = $state(u0 ? u0.login : false);
  let groups = $state<Record<string, boolean>>(Object.fromEntries((u0?.groups ?? []).map((g) => [g, true])));
  let password = $state('');
  let confirm2 = $state('');
  // svelte-ignore state_referenced_locally
  let samba = $state(ov.samba);
  let allGroups = $state(false);
  let err = $state('');
  let busy = $state<string | null>(null);

  // Password section (edit mode).
  let pwUnix = $state(true);
  let pwSamba = $state(u0?.samba !== null && u0?.samba !== undefined);
  let removeHome = $state(false);
  const homeRemovable = !!u0 && /^\/home\/[^/]+$/.test(u0.home);

  let shown = $derived(
    ov.groups
      .filter((g) => g.name !== u?.primary_group && (allGroups || !g.system || USEFUL_SYSTEM.has(g.name) || groups[g.name]))
      .filter((g) => !(g.primary_of.length === 1 && g.primary_of[0] === g.name && !g.members.length && !groups[g.name] && !allGroups))
      .sort((a, b) => Number(!(a.name in GROUP_NOTES)) - Number(!(b.name in GROUP_NOTES)) || a.name.localeCompare(b.name)),
  );
  let picked = $derived(Object.keys(groups).filter((g) => groups[g]));
  let pwBad = $derived(password !== confirm2 ? "The passwords don't match." : password && password.length < 8 ? 'Shorter than 8 characters: fine for a LAN share, weak for SSH.' : '');

  async function act(key: string, path: string, body: unknown, close: boolean, sure?: string) {
    if (sure && !confirm(sure)) return;
    err = '';
    busy = key;
    try {
      const r = await post<{ message: string }>(path, body);
      ondone(r.message, close);
      if (key === 'password') password = confirm2 = '';
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = null;
    }
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!u) {
      if (password !== confirm2) return (err = "The passwords don't match.");
      act('save', '/users/create', { name, full_name: fullName, password, login, groups: picked, samba: samba && ov.samba }, true);
    } else {
      act('save', `/users/${u.name}`, { full_name: fullName, login, groups: picked }, true);
    }
  }

  const sambaLabel = (s: boolean | null) => (s === null ? 'none' : s ? 'enabled' : 'disabled');
</script>

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={submit}>
    <h2>{u ? u.name : 'New user'}{#if u?.disabled}<span class="pill bad">disabled</span>{/if}</h2>
    {#if u}<p class="faint small mono">UID {u.uid} · home {u.home} · {u.shell}</p>{/if}

    <div class="row2">
      {#if !u}
        <label>Username <input class="mono" bind:value={name} spellcheck="false" autocomplete="off" required placeholder="maria" /></label>
      {/if}
      <label>Full name <input bind:value={fullName} placeholder="optional" /></label>
    </div>

    {#if !u}
      <div class="row2">
        <label>Password <input type="password" bind:value={password} autocomplete="new-password" required /></label>
        <label>Confirm password <input type="password" bind:value={confirm2} autocomplete="new-password" required /></label>
      </div>
      {#if pwBad}<p class="hint warn">{pwBad}</p>{/if}
    {/if}

    <fieldset>
      <legend>Access</legend>
      <label class="radio"><input type="radio" bind:group={login} value={false} /> <span><b>File sharing only</b> <span class="faint">— no shell or SSH login (nologin)</span></span></label>
      <label class="radio"><input type="radio" bind:group={login} value={true} /> <span><b>Shell login</b> <span class="faint">— SSH and console with bash</span></span></label>
      {#if !u && ov.samba}
        <label class="check"><input type="checkbox" bind:checked={samba} /> Samba account with the same password (for Mac and Windows shares)</label>
      {/if}
    </fieldset>

    <fieldset>
      <legend>
        Groups
        <button type="button" class="link" onclick={() => (allGroups = !allGroups)}>{allGroups ? 'Fewer groups' : 'All groups'}</button>
      </legend>
      <div class="groups">
        {#each shown as g (g.name)}
          <label class="check g" title={g.members.length ? `Members: ${g.members.join(', ')}` : ''}>
            <input type="checkbox" bind:checked={groups[g.name]} />
            <span class="mono">{g.name}</span>
            {#if GROUP_NOTES[g.name]}<span class="faint note">{GROUP_NOTES[g.name]}</span>{/if}
          </label>
        {/each}
      </div>
      {#if u}<p class="hint">Primary group: <span class="mono">{u.primary_group}</span>. Group changes apply at the user's next login (Samba: next connection).</p>{/if}
    </fieldset>

    {#if err}<p class="err">{err}</p>{/if}
    <div class="actions">
      <button type="button" onclick={onclose} disabled={!!busy}>Cancel</button>
      <button type="submit" class="primary" disabled={!!busy || (!u && (!password || password !== confirm2))}>{busy === 'save' ? 'Saving…' : u ? 'Save' : 'Create user'}</button>
    </div>

    {#if u}
      <section>
        <h3>Password</h3>
        <div class="row2">
          <input type="password" bind:value={password} placeholder="New password" autocomplete="new-password" />
          <input type="password" bind:value={confirm2} placeholder="Confirm" autocomplete="new-password" />
        </div>
        {#if pwBad}<p class="hint warn">{pwBad}</p>{/if}
        <div class="line">
          <label class="check"><input type="checkbox" bind:checked={pwUnix} /> Login password</label>
          {#if ov.samba}<label class="check"><input type="checkbox" bind:checked={pwSamba} /> Samba password{u.samba === null ? ' (creates the account)' : ''}</label>{/if}
          <button type="button" class="sm" disabled={!!busy || !password || password !== confirm2 || (!pwUnix && !pwSamba)} onclick={() => act('password', `/users/${u.name}/password`, { password, unix: pwUnix, samba: pwSamba && ov.samba }, false)}>
            {busy === 'password' ? 'Setting…' : 'Set password'}
          </button>
        </div>
      </section>

      {#if ov.samba}
        <section>
          <h3>Samba</h3>
          <div class="line">
            <span class="muted small">Samba account: {sambaLabel(u.samba)}{u.samba === null ? ' — set a Samba password above to create it' : ''}</span>
            {#if u.samba === false}
              <button type="button" class="sm" disabled={!!busy} onclick={() => act('samba', `/users/${u.name}/samba`, { enabled: true }, false)}>Enable</button>
            {/if}
            {#if u.samba !== null}
              <button type="button" class="sm danger" disabled={!!busy} onclick={() => act('samba', `/users/${u.name}/samba`, { enabled: false }, false, `Remove ${u.name}'s Samba account?\n\nThey can no longer connect to shares until a Samba password is set again. Their login account and files are untouched.`)}>Remove Samba account</button>
            {/if}
          </div>
        </section>
      {/if}

      <section>
        <h3>Account</h3>
        <div class="line">
          {#if u.disabled}
            <span class="muted small">Disabled: no password, SSH key or Samba logins.</span>
            <button type="button" class="sm" disabled={!!busy} onclick={() => act('enable', `/users/${u.name}/enabled`, { enabled: true }, false)}>Enable</button>
          {:else}
            <span class="muted small">{isMe ? "You're signed in as this user." : 'Disabling blocks all logins (password, SSH keys, Samba) and keeps the files.'}</span>
            <button type="button" class="sm" disabled={!!busy || isMe} onclick={() => act('enable', `/users/${u.name}/enabled`, { enabled: false }, false, `Disable ${u.name}?\n\nAll their logins stop working (including SSH keys and Samba). Files and settings are kept; you can enable the account again.`)}>Disable</button>
          {/if}
        </div>
        <div class="line">
          {#if homeRemovable}
            <label class="check"><input type="checkbox" bind:checked={removeHome} /> Also delete <span class="mono">{u.home}</span></label>
          {:else}
            <span class="muted small">Home <span class="mono">{u.home}</span> is kept.</span>
          {/if}
          <button type="button" class="sm danger" disabled={!!busy || isMe} onclick={() => act('delete', `/users/${u.name}/delete`, { remove_home: removeHome }, true, `Delete user ${u.name}?${u.samba !== null ? '\n\nTheir Samba account is removed too.' : ''}${removeHome ? `\n\n${u.home} and everything in it is deleted. This can't be undone.` : `\n\nTheir files stay where they are (owned by UID ${u.uid}).`}`)}>
            {busy === 'delete' ? 'Deleting…' : 'Delete user'}
          </button>
        </div>
      </section>
    {/if}
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; overflow: auto; padding: 20px 0; }
  .dialog { width: min(640px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; }
  .dialog h2 { margin: 0; font-size: 16px; display: flex; align-items: center; gap: 10px; }
  .dialog p { margin: 0; }
  .small { font-size: 12.5px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  fieldset { border: 1px solid var(--border); border-radius: 10px; padding: 8px 12px 10px; margin: 0; display: flex; flex-direction: column; gap: 6px; }
  legend { font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; padding: 0 4px; display: flex; gap: 12px; align-items: center; }
  legend .link { text-transform: none; letter-spacing: 0; font-weight: 400; }
  .check, .radio { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input, .radio input { width: 15px; height: 15px; accent-color: var(--accent); flex: none; margin: 0; }
  .groups { display: flex; flex-direction: column; gap: 4px; max-height: 240px; overflow: auto; }
  .g .note { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hint { color: var(--faint); font-size: 12px; }
  .hint.warn { color: var(--warn); }
  .link { all: unset; cursor: pointer; color: var(--accent); font-size: 12.5px; }
  .err { color: var(--bad); white-space: pre-wrap; font-size: 13px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  section { border-top: 1px solid var(--border); padding-top: 12px; display: flex; flex-direction: column; gap: 8px; }
  h3 { margin: 0; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
  .line { display: flex; align-items: center; gap: 14px; flex-wrap: wrap; }
  .line > button:first-of-type { margin-left: auto; }
</style>
