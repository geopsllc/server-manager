<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, post } from '../lib/api';
  import Card from '../lib/Card.svelte';
  import RaidArray, { type ScrubAction } from '../lib/RaidArray.svelte';
  import MemberDialog from '../lib/MemberDialog.svelte';
  import CreateArrayDialog from '../lib/CreateArrayDialog.svelte';
  import VolumesCard from '../lib/VolumesCard.svelte';
  import { ago, capacity, shortModel } from '../lib/format';
  import type { DiskStability, MdArray, Me } from '../lib/types';

  let { me }: { me: Me } = $props();
  let admin = $derived(me.role === 'admin');

  let arrays = $state<MdArray[] | null>(null);
  let error = $state('');

  let busy = $state<string | null>(null);
  let toast = $state<{ cls: string; text: string } | null>(null);

  const load = () =>
    api<MdArray[]>('/raid')
      .then((a) => ((arrays = a), (error = '')))
      .catch((e) => (error = e.message));

  async function act(a: MdArray, action: ScrubAction) {
    if (action === 'repair' && !confirm(`Repair /dev/${a.name}?\n\nmd rewrites mismatched stripes from the data disks (parity / first mirror wins). It can't tell which copy was right, so make sure your disks are healthy first.`)) return;
    busy = a.name;
    try {
      await post(`/raid/${a.name}/${action}`);
      flash('ok', action === 'stop' ? `Stopped on /dev/${a.name}` : `Started ${action} on /dev/${a.name}`);
      await load();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
  }

  let dialog = $state<{ array: MdArray; replacing: string | null } | null>(null);

  async function member(a: MdArray, device: string, op: 'fail' | 'remove' | 'replace') {
    if (op === 'replace') {
      dialog = { array: a, replacing: device };
      return;
    }
    const sure =
      op === 'fail'
        ? `Mark ${device} faulty in /dev/${a.name}?\n\nmd stops using it immediately and the array runs without that redundancy until you add a disk.`
        : `Remove ${device} from /dev/${a.name}?\n\nIts data stays on the disk, so it can be re-added later.`;
    if (!confirm(sure)) return;
    busy = a.name;
    try {
      const r = await post<{ message: string }>(`/raid/${a.name}/members/${encodeURIComponent(device)}/${op}`);
      flash('ok', r.message);
      await load();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
  }

  let creating = $state(false);
  let volumes = $state<ReturnType<typeof VolumesCard>>();

  async function run(a: MdArray, path: string, sure: string) {
    if (!confirm(sure)) return;
    busy = a.name;
    try {
      const r = await post<{ message: string }>(path);
      flash('ok', r.message);
      await load();
      volumes?.load();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    } finally {
      busy = null;
    }
  }

  const grow = (a: MdArray, kind: 'spares' | 'size') =>
    run(
      a,
      `/raid/${a.name}/grow/${kind}`,
      kind === 'spares'
        ? `Grow /dev/${a.name} onto its spare disks?\n\nmd reshapes the array to use them as active members. This takes many hours on large disks; the array stays usable but slower, and the spares stop being spares. Expand the filesystem afterwards to use the new space.`
        : `Grow /dev/${a.name} to use the full size of its members?\n\nmd syncs the new space in the background. Expand the filesystem afterwards to use it.`,
    );
  const stopArray = (a: MdArray) =>
    run(a, `/raid/${a.name}/stop-array`, `Stop /dev/${a.name}?\n\nIts members are released and can be re-added elsewhere or wiped. The data on them is left as it is.`);

  // ---- why disks drop out ----
  let stability = $state<DiskStability[] | null>(null);
  let showAll = $state(false);
  const loadStability = () =>
    api<DiskStability[]>('/raid/stability')
      .then((s) => (stability = s))
      .catch(() => (stability = []));
  let troubled = $derived((stability ?? []).filter((d) => d.issues.length));
  let shown = $derived(showAll ? (stability ?? []) : troubled);

  async function fix(d: DiskStability) {
    if (!confirm(`${d.fix}?\n\nThis writes a udev rule for ${d.disk} (by serial number) in /etc/udev/rules.d so it applies at every boot.`)) return;
    try {
      const r = await post<{ message: string }>(`/disks/${d.disk}/fix-timeouts`);
      flash('ok', r.message);
      await loadStability();
    } catch (e) {
      flash('bad', e instanceof ApiError ? e.message : String(e));
    }
  }

  const ercText = (d: DiskStability) =>
    d.erc === 'enabled' ? `${((d.erc_read_ds ?? 0) / 10).toFixed(1)} s` : d.erc === 'unknown' ? 'asleep' : d.erc;
  const ercCls = (d: DiskStability) => (d.erc === 'enabled' ? 'ok' : d.erc === 'disabled' || d.erc === 'unsupported' ? 'warn' : '');

  function flash(cls: string, text: string) {
    toast = { cls, text };
    setTimeout(() => (toast = null), 3500);
  }

  onMount(() => {
    load();
    loadStability();
    const t = setInterval(load, 5000);
    return () => clearInterval(t);
  });
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h1>Storage</h1>
      <p>Software RAID (mdadm) arrays and mounted filesystems.</p>
    </div>
  </div>

  <div class="grid">
    <Card title="RAID arrays" icon="storage" span={12}>
      {#snippet extra()}
        {#if admin}<button class="sm primary" onclick={() => (creating = true)}>Create array…</button>{/if}
      {/snippet}
      {#if error}
        <p class="err">{error}</p>
      {:else if arrays === null}
        <p class="muted">Loading…</p>
      {:else if arrays.length === 0}
        <p class="muted">No software RAID arrays found.</p>
      {:else}
        <div class="arrays">
          {#each arrays as a}
            <RaidArray
              array={a}
              busy={busy === a.name}
              onaction={admin ? (x) => act(a, x) : undefined}
              onmember={admin ? (d, op) => member(a, d, op) : undefined}
              onadd={admin ? () => (dialog = { array: a, replacing: null }) : undefined}
              ongrow={admin ? (k) => grow(a, k) : undefined}
              onstop={admin ? () => stopArray(a) : undefined}
            />
          {/each}
        </div>
      {/if}
    </Card>

    <VolumesCard bind:this={volumes} {admin} {flash} />

    <Card title="Disk issues" icon="alert" span={12}>
      {#snippet extra()}
        {#if stability?.length}
          <button class="ghost sm" onclick={() => (showAll = !showAll)}>{showAll ? 'Only problems' : `Show all ${stability.length}`}</button>
        {/if}
      {/snippet}
      {#if stability === null}
        <p class="muted">Reading kernel log and drive settings…</p>
      {:else if stability.length === 0}
        <p class="muted">No disks in RAID arrays.</p>
      {:else}
        {#if !troubled.length && !showAll}
          <p class="muted">No drop-outs, link resets or risky timeouts on the {stability.length} array disks.</p>
        {/if}
        {#if shown.length}
          <table class="stab">
            <thead>
              <tr>
                <th>Disk</th><th>Arrays</th><th class="r">Drop-outs</th><th class="r">Link resets</th><th class="r">CRC errors</th>
                <th title="SCT error recovery control: how long the drive retries a bad sector before reporting it">ERC</th>
                <th class="r" title="Kernel command timeout">Timeout</th><th></th>
              </tr>
            </thead>
            <tbody>
              {#each shown as d}
                <tr class:quiet={!d.issues.length}>
                  <td><strong class="mono">{d.disk}</strong> <span class="muted">{shortModel(d.model)}</span></td>
                  <td class="mono muted">{d.arrays.join(', ')}</td>
                  <td class="r num" class:warn-text={d.md_failures > 0}>{d.md_failures}</td>
                  <td class="r num" class:warn-text={d.link_resets > 0}>{d.link_resets}</td>
                  <td class="r num" class:warn-text={(d.crc_errors ?? 0) > 0}>{d.crc_errors ?? '—'}</td>
                  <td><span class="pill plain {ercCls(d)}">{ercText(d)}</span></td>
                  <td class="r num">{d.timeout_s != null ? `${d.timeout_s} s` : '—'}</td>
                  <td class="r">{#if d.fix && admin}<button class="sm" title={d.fix} onclick={() => fix(d)}>Fix</button>{/if}</td>
                </tr>
                {#if d.issues.length}
                  <tr class="issues">
                    <td colspan="8">
                      {#each d.issues as i}<div class="warn-text">{i.text}</div>{/each}
                      {#if d.last_event_ms}<div class="faint">Last event {ago(d.last_event_ms)}</div>{/if}
                      {#if d.fix}<div class="muted">Suggested: {d.fix}.</div>{/if}
                    </td>
                  </tr>
                {/if}
              {/each}
            </tbody>
          </table>
          <p class="foot faint">Drop-outs and link resets come from the kernel log (as far back as the journal goes, up to 90 days). Device names can change between boots, so older events may belong to a different disk.</p>
        {/if}
      {/if}
    </Card>
  </div>
</div>

{#if dialog}
  <MemberDialog
    array={dialog.array}
    replacing={dialog.replacing}
    onclose={() => (dialog = null)}
    ondone={(m) => {
      dialog = null;
      flash('ok', m);
      load();
    }}
  />
{/if}

{#if creating}
  <CreateArrayDialog
    onclose={() => (creating = false)}
    ondone={(m) => {
      creating = false;
      flash('ok', m);
      load();
      volumes?.load();
    }}
  />
{/if}

{#if toast}<div class="toast {toast.cls}">{toast.text}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(12, 1fr); gap: 16px; }
  .arrays { display: grid; grid-template-columns: repeat(auto-fill, minmax(420px, 1fr)); gap: 12px; }
  .err { color: var(--bad); margin: 0; }
  p { margin: 0; }
  .stab .r { text-align: right; }
  .stab tr.quiet td { color: var(--muted); }
  .stab tr.issues td { padding-top: 0; font-size: 12.5px; border-top: 0; }
  .stab tr:has(+ tr.issues) td { border-bottom: 0; }
  .warn-text { color: var(--warn); }
  .foot { font-size: 12px; margin-top: 10px; }
  .toast { position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%); padding: 10px 16px; border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border-strong); z-index: 60; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.4); }
  .toast.ok { color: var(--ok); }
  .toast.bad { color: var(--bad); }
</style>
