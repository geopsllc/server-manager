<script lang="ts">
  /** A node tool's or node's version; with a newer one out, clicking it starts the update. */
  import type { IceVersion } from './types';
  import { ago } from './format';

  let { name, v, at, busy, update, blocked = '' }: {
    name: string;
    v: IceVersion;
    /** When it was checked, Unix seconds. */
    at: number;
    busy: boolean;
    update: () => void;
    /** Why the update can't run from here. */
    blocked?: string;
  } = $props();

  const checked = $derived(at ? `Checked ${ago(at * 1000)}` : '');
  const text = $derived(v.state === 'current' ? `${v.installed} · current` : v.note || [v.installed, v.state].filter(Boolean).join(' · ') || '—');
</script>

{#if v.state === 'update' && !blocked}
  <button class="pill warn" disabled={busy} title={checked} onclick={update}>Update {name} {v.installed} → {v.available}</button>
{:else if v.state === 'update'}
  <span class="pill warn" title={blocked}>{name} {v.installed} → {v.available}</span>
{:else}
  <span class="pill {v.state === 'current' ? 'ok' : ''}" title={checked}>{name} {text}</span>
{/if}

<style>
  button { border: none; cursor: pointer; font: inherit; font-size: 12px; font-weight: 500; }
  button:hover:not(:disabled) { filter: brightness(1.2); }
</style>
