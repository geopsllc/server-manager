<script lang="ts">
  import Icon from '../lib/Icon.svelte';
  let { title, icon, what }: { title: string; icon: string; what: string } = $props();
</script>

<div class="page">
  <div class="page-head"><div><h1>{title}</h1></div></div>
  <div class="empty">
    <div class="icon"><Icon name={icon} size={28} /></div>
    <h2>{what}</h2>
    <p>Coming in a later phase. The API for it is reserved in the agent protocol.</p>
  </div>
</div>

<style>
  .empty { border: 1px dashed var(--border-strong); border-radius: var(--radius); padding: 64px 24px; display: flex; flex-direction: column; align-items: center; gap: 10px; text-align: center; }
  .icon { width: 56px; height: 56px; border-radius: 14px; background: var(--accent-dim); color: var(--accent); display: grid; place-items: center; margin-bottom: 6px; }
  p { margin: 0; color: var(--muted); }
</style>
