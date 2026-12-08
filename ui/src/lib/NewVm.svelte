<script lang="ts">
  /** Create a VM from a cloud image on images.linuxcontainers.org; cloud-init makes the login. */
  import { onMount } from 'svelte';
  import { api, ApiError, post } from './api';
  import { bytes } from './format';
  import type { VmImage, VmOverview } from './types';

  let { ov, user, onclose, ondone }: { ov: VmOverview; user: string; onclose: () => void; ondone: (message: string) => void } = $props();

  let images = $state<VmImage[] | null>(null);
  let loadErr = $state('');
  let os = $state('');
  let alias = $state('');
  let name = $state('');
  let nameTouched = $state(false);
  // svelte-ignore state_referenced_locally
  let cpus = $state(Math.min(2, ov.host_cpus));
  let memory = $state(2);
  let disk = $state(20);
  // svelte-ignore state_referenced_locally
  let network = $state(ov.networks[0]?.id ?? '');
  // svelte-ignore state_referenced_locally
  let pool = $state(ov.pools[0]?.name ?? '');
  // svelte-ignore state_referenced_locally
  let login = $state(user === 'root' ? '' : user);
  let password = $state('');
  let password2 = $state('');
  let keys = $state('');
  let start = $state(true);
  let autostart = $state(false);
  let ipv4 = $state<'auto' | 'manual'>('auto');
  let ipv4Address = $state('');
  let ipv4Gateway = $state('');
  let ipv6 = $state<'auto' | 'manual' | 'off'>('auto');
  let ipv6Address = $state('');
  let ipv6Gateway = $state('');
  let dns = $state('');
  let err = $state('');
  let busy = $state(false);

  let maxMem = $derived(Math.max(1, Math.floor(ov.host_memory / 2 ** 30)));
  let oses = $derived([...new Set((images ?? []).map((i) => i.os))]);
  let releases = $derived((images ?? []).filter((i) => i.os === os));
  let img = $derived(images?.find((i) => i.alias === alias));
  let net = $derived(ov.networks.find((n) => n.id === network));

  async function fetchImages(refresh = false) {
    loadErr = '';
    try {
      const r = await api<{ images: VmImage[]; error: string | null }>(`/vms/images${refresh ? '?refresh=true' : ''}`);
      images = r.images;
      loadErr = r.error ?? '';
      if (!os && images.length) pickOs(images.some((i) => i.os === 'Ubuntu') ? 'Ubuntu' : images[0].os);
    } catch (e) {
      loadErr = e instanceof Error ? e.message : String(e);
      images = [];
    }
  }
  onMount(() => fetchImages());

  function pickOs(o: string) {
    os = o;
    const list = (images ?? []).filter((i) => i.os === o);
    // Ubuntu: the newest LTS (even year, .04) rather than an interim release.
    const lts = o === 'Ubuntu' ? list.find((i) => /^(\d\d)\.04/.test(i.release) && +i.release.slice(0, 2) % 2 === 0) : undefined;
    alias = (lts ?? list[0])?.alias ?? '';
    suggest();
  }

  function suggest() {
    if (nameTouched || !img) return;
    const base = (img.os + '-' + img.release.split(' ')[0]).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
    const taken = new Set([...ov.instances.map((v) => v.name), ...ov.creating.map((c) => c.name)]);
    let n = base;
    for (let i = 2; taken.has(n); i++) n = `${base}-${i}`;
    name = /^[a-z]/.test(n) ? n : `vm-${n}`;
  }

  async function create(e: SubmitEvent) {
    e.preventDefault();
    err = '';
    if (password !== password2) {
      err = "The passwords don't match.";
      return;
    }
    busy = true;
    try {
      const r = await post<{ message: string }>('/vms/create', {
        name: name.trim(),
        image: alias,
        cpus,
        memory_gib: memory,
        disk_gib: disk,
        network,
        pool,
        user: login.trim(),
        password: password || null,
        ssh_keys: keys,
        autostart,
        start,
        ipv4,
        ipv4_address: ipv4Address.trim(),
        ipv4_gateway: ipv4Gateway.trim(),
        ipv6,
        ipv6_address: ipv6Address.trim(),
        ipv6_gateway: ipv6Gateway.trim(),
        dns,
      });
      ondone(r.message);
    } catch (e) {
      err = e instanceof ApiError ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose()}>
  <form class="dialog" onsubmit={create}>
    <h2>New virtual machine</h2>
    <p class="muted small">From a ready-made cloud image on images.linuxcontainers.org. cloud-init creates your login on first boot; the download is cached for the next VM.</p>

    {#if images === null}
      <p class="muted">Loading the image list…</p>
    {:else}
      {#if loadErr || !images.length}<p class="err">{loadErr || 'No VM images were found.'} <button type="button" class="link" onclick={() => fetchImages(true)}>Retry</button></p>{/if}
      <div class="oses">
        {#each oses as o}
          <button type="button" class="os" class:on={o === os} onclick={() => pickOs(o)}>{o}</button>
        {/each}
      </div>
      <div class="row2">
        <label>
          Release
          <select bind:value={alias} onchange={suggest}>
            {#each releases as r}<option value={r.alias}>{r.release}</option>{/each}
          </select>
          {#if img}<span class="hint mono">{img.alias} · {bytes(img.size)} download</span>{/if}
        </label>
        <label>
          Name
          <input bind:value={name} oninput={() => (nameTouched = true)} required maxlength="63" pattern="[A-Za-z][A-Za-z0-9\-]*" spellcheck="false" />
          <span class="hint">Also the VM's hostname</span>
        </label>
      </div>
    {/if}

    <div class="row3">
      <label>CPUs <input type="number" min="1" max={ov.host_cpus} bind:value={cpus} required /><span class="hint">of {ov.host_cpus}</span></label>
      <label>Memory (GiB) <input type="number" min="1" max={maxMem} bind:value={memory} required /><span class="hint">of {maxMem} GiB</span></label>
      <label>Disk (GiB) <input type="number" min="4" max="16384" bind:value={disk} required /><span class="hint">grows on demand; can be enlarged later</span></label>
    </div>

    <div class="row2">
      <label>
        Network
        <select bind:value={network}>
          {#each ov.networks as n}<option value={n.id}>{n.label}</option>{/each}
        </select>
        {#if net}<span class="hint">{net.note}</span>{/if}
      </label>
      {#if ov.pools.length > 1}
        <label>
          Storage pool
          <select bind:value={pool}>
            {#each ov.pools as p}<option value={p.name}>{p.name} ({p.source})</option>{/each}
          </select>
        </label>
      {/if}
    </div>

    <fieldset>
      <legend>Addresses <span class="faint">(set inside the VM on its first boot)</span></legend>
      <div class="row3">
        <label>
          IPv4
          <select bind:value={ipv4}>
            <option value="auto">Automatic (DHCP)</option>
            <option value="manual">Manual</option>
          </select>
        </label>
        {#if ipv4 === 'manual'}
          <label>Address <input bind:value={ipv4Address} required placeholder="192.0.2.50/24" spellcheck="false" class="mono" /></label>
          <label>Gateway <input bind:value={ipv4Gateway} placeholder="192.0.2.1" spellcheck="false" class="mono" /></label>
        {/if}
      </div>
      <div class="row3">
        <label>
          IPv6
          <select bind:value={ipv6}>
            <option value="auto">Automatic (router adverts / DHCPv6)</option>
            <option value="manual">Manual</option>
            <option value="off">Off</option>
          </select>
        </label>
        {#if ipv6 === 'manual'}
          <label>Address <input bind:value={ipv6Address} required placeholder="2001:db8::50/64" spellcheck="false" class="mono" /></label>
          <label>Gateway <input bind:value={ipv6Gateway} placeholder="fe80::1" spellcheck="false" class="mono" /></label>
        {/if}
      </div>
      <label>
        DNS servers <span class="faint">({ipv4 === 'auto' || ipv6 === 'auto' ? 'optional; empty = from DHCP / the router' : 'needed: first boot downloads the SSH server'})</span>
        <input bind:value={dns} placeholder="1.1.1.1 9.9.9.9" spellcheck="false" class="mono" />
      </label>
    </fieldset>

    <div class="row3">
      <label>Login name <input bind:value={login} required autocomplete="off" spellcheck="false" /><span class="hint">sudo without a password</span></label>
      <label>Password <input type="password" bind:value={password} autocomplete="new-password" /></label>
      <label>Again <input type="password" bind:value={password2} autocomplete="new-password" /></label>
    </div>
    <label>
      SSH public keys <span class="faint">(optional with a password; one per line)</span>
      <textarea rows="2" bind:value={keys} spellcheck="false" placeholder="ssh-ed25519 AAAA… you@mac"></textarea>
    </label>

    <div class="checks">
      <label class="check"><input type="checkbox" bind:checked={start} /> Start it when it's created</label>
      <label class="check"><input type="checkbox" bind:checked={autostart} /> Start with the server</label>
    </div>

    {#if err}<div class="err">{err}</div>{/if}
    <div class="actions">
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
      <button type="submit" class="primary" disabled={busy || !alias || !network || (!password && !keys.trim())}>{busy ? 'Creating…' : 'Create VM'}</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(8, 9, 11, 0.6); backdrop-filter: blur(3px); display: grid; place-items: center; z-index: 50; overflow: auto; padding: 20px 0; }
  .dialog { width: min(680px, calc(100vw - 32px)); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 20px 22px; display: flex; flex-direction: column; gap: 12px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; font-size: 13px; }
  .small { font-size: 12.5px; }
  label { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; color: var(--muted); min-width: 0; }
  .hint { color: var(--faint); font-size: 11.5px; }
  textarea { resize: vertical; font-size: 12.5px; font-family: var(--mono); }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  .row3 { display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 12px; }
  .oses { display: flex; flex-wrap: wrap; gap: 6px; }
  .os { font-size: 12.5px; padding: 4px 11px; border-radius: 99px; background: transparent; border: 1px solid var(--border-strong); color: var(--muted); }
  .os.on { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); background: var(--accent-dim); }
  fieldset { border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px 12px; margin: 0; display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  legend { font-size: 12.5px; color: var(--text); padding: 0 4px; }
  .mono { font-family: var(--mono); }
  .checks { display: flex; gap: 20px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 13px; }
  .check input { width: 15px; height: 15px; accent-color: var(--accent); }
  .link { all: unset; cursor: pointer; color: var(--accent); }
  .err { color: var(--bad); white-space: pre-wrap; font-size: 13px; }
  .actions { display: flex; justify-content: flex-end; align-items: center; gap: 8px; }
</style>
