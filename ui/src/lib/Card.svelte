<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';

  let {
    title,
    icon,
    href,
    span = 4,
    updating = false,
    children,
    extra,
  }: {
    title: string;
    icon?: string;
    /** Makes the title a link to a detail page. */
    href?: string;
    /** Columns out of 12. */
    span?: number;
    /** The values are old and new ones on their way: says so, and shows no alarm colors. */
    updating?: boolean;
    children: Snippet;
    extra?: Snippet;
  } = $props();
</script>

<section class="card" style:--span={span}>
  <header>
    {#if href}
      <a class="title" {href}>
        {#if icon}<Icon name={icon} size={16} />{/if}
        <h2>{title}</h2>
        <Icon name="chevron" size={14} />
      </a>
    {:else}
      <div class="title">
        {#if icon}<Icon name={icon} size={16} />{/if}
        <h2>{title}</h2>
      </div>
    {/if}
    {#if extra || updating}<div class="extra">{#if updating}<span class="upd">updating…</span>{/if}{@render extra?.()}</div>{/if}
  </header>
  <div class="body" class:updating>{@render children()}</div>
</section>

<style>
  .card {
    grid-column: span var(--span);
    background: linear-gradient(180deg, #1d1e22 0%, var(--surface) 100%);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 12px 16px 14px;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  header { display: flex; align-items: center; justify-content: space-between; gap: 10px; margin-bottom: 10px; min-height: 24px; }
  .title { display: flex; align-items: center; gap: 8px; color: var(--muted); }
  .title h2 { color: var(--text); }
  .title > :global(svg:first-child) { color: var(--accent); }
  a.title :global(svg:last-child) { opacity: 0; transition: opacity 0.15s, transform 0.15s; }
  a.title:hover :global(svg:last-child) { opacity: 1; transform: translateX(2px); }
  a.title:hover h2 { color: var(--accent); }
  .extra { display: flex; align-items: center; gap: 10px; }
  .body { flex: 1; min-height: 0; }
  .upd { font-size: 12px; color: var(--accent); white-space: nowrap; }
  .body.updating :global(:is(.warn-text, .bad-text)) { color: var(--muted); }
  .body.updating :global(:is(.pill.warn, .pill.bad)) { background: var(--surface-2); color: var(--muted); }
  @media (max-width: 1280px) { .card { grid-column: span max(6, var(--span)); } }
  @media (max-width: 820px) { .card { grid-column: span 12; } }
</style>
