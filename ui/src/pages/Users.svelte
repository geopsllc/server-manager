<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import { GROUP_NOTES } from '../lib/groupInfo';
  import UserDialog from '../lib/UserDialog.svelte';
  import type { GroupInfo, Me, UserAccount, UsersOverview } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let ov = $state<UsersOverview | null>(null);
  let error = $state('');
  let tab = $state<'users' | 'groups'>('users');
  let showSystem = $state(false);
  let editing = $state<UserAccount | null | undefined>(undefined); // null = new user
  let group = $state<GroupInfo | null>(null);
  let members = $state<Record<string, boolean>>({});
  let newGroup = $state('');
  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);

  const load = () =>
    api<UsersOverview>('/users')
      .then((o) => {
        ov = o;
        error = '';
        if (group) group = o.groups.find((g) => g.name === group!.name) ?? null;
      })
      .catch((e) => (error = e.message));

  onMount(() => {
    if (admin) load();
  });

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), cls === 'bad' ? 7000 : 4000);
  }

  function done(message: string, close: boolean) {
    flash('ok', message);
    if (close) editing = undefined;
    load();
  }

  async function run(key: string, path: string, body: unknown, after?: () => void, sure?: string) {
    if (sure && !confirm(sure)) return;
    busy = key;
    try {
      const r = await post<{ message: string }>(path, body);
      flash('ok', r.message);
      after?.();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
      load();
    }
  }

  function openGroup(g: GroupInfo) {
    group = g;
    members = Object.fromEntries(g.members.map((m) => [m, true]));
  }

  let users = $derived((ov?.users ?? []).filter((u) => showSystem || !u.system));
  let groups = $derived((ov?.groups ?? []).filter((g) => showSystem || !g.system || g.name in GROUP_NOTES || g.members.length));
  let humans = $derived((ov?.users ?? []).filter((u) => !u.system || (group?.members.includes(u.name) ?? false)));
  let hiddenUsers = $derived((ov?.users ?? []).length - users.length);
  // A user's own group (same name, nobody else in it) is noise in the groups list.
  const ownGroup = (g: GroupInfo) => !g.system && g.members.length === 0 && g.primary_of.length === 1 && g.primary_of[0] === g.name;
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Users and groups</h1>
      <p class="muted">Local accounts on this server, their Samba (file sharing) accounts, and who can manage it.</p>
    </div>
    {#if admin && ov}
      <div class="head-acts">
        <label class="check"><input type="checkbox" bind:checked={showSystem} /> Show system accounts</label>
        {#if tab === 'users'}<button class="primary" onclick={() => (editing = null)}>New user…</button>{/if}
      </div>
    {/if}
  </div>

  {#if !admin}
    <p class="muted">Users and groups are visible to administrators only.</p>
  {:else if error}
    <p class="err">{error}</p>
  {:else if !ov}
    <p class="muted">Loading…</p>
  {:else}
    <div class="seg">
      <button class:on={tab === 'users'} onclick={() => (tab = 'users')}>Users <span class="faint">{ov.users.filter((u) => !u.system).length}</span></button>
      <button class:on={tab === 'groups'} onclick={() => (tab = 'groups')}>Groups <span class="faint">{ov.groups.filter((g) => !g.system && !ownGroup(g)).length}</span></button>
    </div>

    {#if tab === 'users'}
      <div class="panel">
        <table>
          <thead>
            <tr><th>User</th><th>Access</th>{#if ov.samba}<th>Samba</th>{/if}<th>Groups</th><th class="r">UID</th></tr>
          </thead>
          <tbody>
            {#each users as u (u.name)}
              <tr class="click" class:dim={u.disabled || u.system} onclick={() => !u.system && (editing = u)} title={u.system ? 'System accounts are managed by their packages' : 'Edit'}>
                <td>
                  <div class="who">
                    <span class="mono name">{u.name}</span>
                    {#if u.name === ov.me}<span class="pill accent">you</span>{/if}
                    {#if u.disabled}<span class="pill bad">disabled</span>{/if}
                  </div>
                  {#if u.full_name}<div class="faint small">{u.full_name}</div>{/if}
                </td>
                <td class="small">
                  <div class="tags">
                    {#if u.sm_role === 'admin'}<span class="pill accent" title="Can manage this server here">admin</span>{:else if u.sm_role === 'viewer'}<span class="pill" title="Can view this dashboard">viewer</span>{/if}
                    <span class={u.login ? '' : 'faint'}>{u.login ? 'shell login' : 'files only'}</span>
                    {#if !u.has_password && !u.system}<span class="warn-text">no password</span>{/if}
                  </div>
                </td>
                {#if ov.samba}
                  <td class="small nowrap">
                    {#if u.samba === true}<span class="ok-text">enabled</span>{:else if u.samba === false}<span class="warn-text">disabled</span>{:else}<span class="faint">—</span>{/if}
                  </td>
                {/if}
                <td class="small"><div class="chips">{#each u.groups as g}<span class="chip mono">{g}</span>{/each}</div></td>
                <td class="r mono faint small">{u.uid}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if !showSystem && hiddenUsers}<p class="faint small foot">{hiddenUsers} system accounts hidden.</p>{/if}
    {:else}
      <div class="newgroup">
        <input class="mono" bind:value={newGroup} placeholder="new group name" spellcheck="false" onkeydown={(e) => e.key === 'Enter' && newGroup.trim() && run('group', '/groups/create', { name: newGroup.trim() }, () => (newGroup = ''))} />
        <button class="sm" disabled={!newGroup.trim() || !!busy} onclick={() => run('group', '/groups/create', { name: newGroup.trim() }, () => (newGroup = ''))}>Create group</button>
        <span class="faint small">Shared groups (like "family" or "media") make it easy to give several people the same folder access.</span>
      </div>
      <div class="panel">
        <table>
          <thead><tr><th>Group</th><th>Members</th><th class="r">GID</th></tr></thead>
          <tbody>
            {#each groups.filter((g) => showSystem || !ownGroup(g)) as g (g.name)}
              <tr class="click" class:dim={g.system} onclick={() => openGroup(g)}>
                <td>
                  <span class="mono name">{g.name}</span>
                  {#if GROUP_NOTES[g.name]}<div class="faint small">{GROUP_NOTES[g.name]}</div>{/if}
                </td>
                <td class="small">
                  <div class="chips">
                    {#each g.members as m}<span class="chip mono">{m}</span>{/each}
                    {#each g.primary_of.filter((p) => !g.members.includes(p)) as p}<span class="chip mono faint" title="Primary group of {p}">{p}</span>{/each}
                    {#if !g.members.length && !g.primary_of.length}<span class="faint">no members</span>{/if}
                  </div>
                </td>
                <td class="r mono faint small">{g.gid}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if !showSystem}<p class="faint small foot">System groups without members and each user's own group are hidden.</p>{/if}
    {/if}
  {/if}
</div>

{#if editing !== undefined && ov}
  <UserDialog {ov} user={editing} onclose={() => (editing = undefined)} ondone={done} />
{/if}

{#if group && ov}
  {@const g = group}
  {@const why = g.system ? 'System group: used by the OS or a package, so it can’t be deleted here.' : g.primary_of.length ? `It’s the primary group of ${g.primary_of.join(', ')}; delete that user first.` : ''}
  <div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && (group = null)}>
    <div class="dialog">
      <h2 class="mono">{g.name}</h2>
      <p class="faint small">GID {g.gid}{GROUP_NOTES[g.name] ? ` · ${GROUP_NOTES[g.name]}` : ''}</p>
      <h3 class="mhead">Members</h3>
      <p class="faint small">Ticked users are members of this group and get the access it gives (to files, shares or devices it owns). Ticking or unticking only changes who's in it; nothing happens until you press Save members. A user is always in their own primary group. To remove the group itself, use Delete group.</p>
      <div class="members">
        {#each humans as u (u.name)}
          {@const primary = u.gid === g.gid}
          <label class="check" class:faint={primary}>
            <input type="checkbox" checked={primary || !!members[u.name]} disabled={primary} onchange={(e) => (members[u.name] = e.currentTarget.checked)} />
            <span class="mono">{u.name}</span>
            {#if u.full_name}<span class="faint">{u.full_name}</span>{/if}
            {#if primary}<span class="faint small">(their primary group, always a member)</span>{/if}
          </label>
        {/each}
      </div>
      <p class="faint small">Changes apply at each user's next login (Samba: next connection).</p>
      {#if why}<p class="faint small">Can't delete this group. {why}</p>{/if}
      <div class="actions">
        <button class="danger grow-right" disabled={!!busy || !!why} title={why || `Delete the group ${g.name} (members are just taken out of it; their accounts stay)`} onclick={() => run('gdel', `/groups/${g.name}/delete`, {}, () => (group = null), `Delete group ${g.name}?\n\nIts members stay as users; they just lose this group. Files owned by it keep GID ${g.gid}.`)}>Delete group…</button>
        <button onclick={() => (group = null)} disabled={!!busy}>Cancel</button>
        <button class="primary" disabled={!!busy} onclick={() => run('members', `/groups/${g.name}/members`, { members: Object.keys(members).filter((m) => members[m]) }, () => (group = null))}>{busy === 'members' ? 'Saving…' : 'Save members'}</button>
      </div>
    </div>
  </div>
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .page-head { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; margin-bottom: 18px; }
  .head-acts { display: flex; align-items: center; gap: 16px; }
  .err { color: var(--bad); }
  .small { font-size: 12.5px; }
  .nowrap { white-space: nowrap; }
  .warn-text { color: var(--warn); }
  .ok-text { color: var(--ok); }
  .seg { display: inline-flex; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 2px; margin-bottom: 14px; }
  .seg button { border: none; background: transparent; color: var(--muted); padding: 5px 14px; border-radius: 6px; font-size: 13px; }
  .seg button.on { background: var(--surface-2); color: var(--text); }
  .panel { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .panel td { padding: 8px 12px; font-size: 13px; vertical-align: top; }
  .panel th { padding-left: 12px; padding-right: 12px; white-space: nowrap; }
  tr.click { cursor: pointer; }
  tr.click:hover td { background: var(--surface-2); }
  tr.dim td { color: var(--muted); }
  .who { display: flex; align-items: center; gap: 8px; }
  .name { font-weight: 600; }
  .tags { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .chips { display: flex; flex-wrap: wrap; gap: 4px; }
  .chip { font-size: 11.5px; padding: 1px 7px; border-radius: 6px; background: var(--bg-2); border: 1px solid var(--border); }
  .pill.accent { color: var(--accent); background: var(--accent-dim); }
  .r { text-align: right; width: 1%; white-space: nowrap; }
  .foot { margin: 8px 2px 0; }
  .check { display: flex; flex-direction: row; align-items: center; gap: 8px; font-size: 13px; color: var(--muted); }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); margin: 0; }
  .newgroup { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; }
  .newgroup input { width: 200px; padding: 5px 9px; font-size: 13px; }
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; }
  .dialog { width: min(480px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 10px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; }
  .members { display: flex; flex-direction: column; gap: 6px; max-height: 320px; overflow: auto; padding: 4px 0; }
  .members .check { color: var(--text); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  .grow-right { margin-right: auto; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); max-width: min(720px, 90vw); white-space: pre-wrap; }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
  .mhead { margin: 8px 0 0; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 600; }
</style>
