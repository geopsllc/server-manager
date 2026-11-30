<script lang="ts">
  /** A shell inside a container (docker exec with a TTY), or a VM's shell / serial
   * console (`path` = the WebSocket endpoint), over a WebSocket. */
  import { onDestroy, onMount } from 'svelte';
  import { Terminal } from '@xterm/xterm';
  import { FitAddon } from '@xterm/addon-fit';
  import '@xterm/xterm/css/xterm.css';
  import { ApiError, post } from './api';

  let { name, path = '', what = 'shell' }: { name: string; path?: string; what?: string } = $props();

  let el = $state<HTMLDivElement>();
  let status = $state<'connecting' | 'open' | 'ended' | 'error'>('connecting');
  let note = $state('');
  let term: Terminal | null = null;
  let fit: FitAddon | null = null;
  let ws: WebSocket | null = null;
  let ro: ResizeObserver | null = null;
  const enc = new TextEncoder();

  const css = (v: string, fb: string) => getComputedStyle(document.documentElement).getPropertyValue(v).trim() || fb;

  async function connect() {
    status = 'connecting';
    note = '';
    try {
      // Shows the password prompt if needed; the WebSocket itself can't.
      await post('/elevate');
    } catch (e) {
      status = 'error';
      note = e instanceof ApiError ? e.message : String(e);
      return;
    }
    fit?.fit();
    const t = term!;
    const proto = location.protocol === 'https:' ? 'wss' : 'ws';
    const base = path || `/api/docker/containers/${encodeURIComponent(name)}/terminal`;
    ws = new WebSocket(`${proto}://${location.host}${base}${base.includes('?') ? '&' : '?'}cols=${t.cols}&rows=${t.rows}`);
    ws.binaryType = 'arraybuffer';
    ws.onopen = () => {
      status = 'open';
      t.focus();
    };
    ws.onmessage = (ev) => {
      if (typeof ev.data !== 'string') {
        t.write(new Uint8Array(ev.data));
        return;
      }
      const m = JSON.parse(ev.data);
      if (m.error) {
        status = 'error';
        note = m.error;
      } else if (m.exit !== undefined) {
        status = 'ended';
        note = m.exit === '' ? `The ${what} ended.` : `The ${what} exited with code ${m.exit}.`;
      }
    };
    ws.onclose = () => {
      if (status === 'open' || status === 'connecting') {
        status = 'ended';
        note ||= 'Disconnected.';
      }
    };
  }

  function sendSize() {
    if (!term || !fit) return;
    fit.fit();
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ cols: term.cols, rows: term.rows }));
  }

  onMount(() => {
    term = new Terminal({
      fontFamily: css('--mono', 'ui-monospace, SFMono-Regular, Menlo, monospace'),
      fontSize: 12.5,
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 5000,
      theme: {
        background: css('--bg', '#121315'),
        foreground: css('--text', '#e6e8eb'),
        cursor: css('--accent', '#73BFFF'),
        cursorAccent: css('--bg', '#121315'),
        selectionBackground: 'rgba(115, 191, 255, 0.28)',
        blue: '#73BFFF',
        brightBlue: '#9ccfff',
      },
    });
    fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el!);
    term.onData((d) => ws?.readyState === WebSocket.OPEN && ws.send(enc.encode(d)));
    ro = new ResizeObserver(() => requestAnimationFrame(sendSize));
    ro.observe(el!);
    connect();
  });

  onDestroy(() => {
    ro?.disconnect();
    ws?.close();
    term?.dispose();
  });

  function reconnect() {
    ws?.close();
    term?.reset();
    connect();
  }
</script>

<div class="wrap">
  <div class="term" bind:this={el}></div>
  {#if status !== 'open'}
    <div class="status" class:bad={status === 'error'}>
      <span>{status === 'connecting' ? `Connecting to ${name}…` : note}</span>
      {#if status !== 'connecting'}<button class="sm" onclick={reconnect}>{status === 'error' ? 'Try again' : what === 'shell' ? 'New shell' : 'Reconnect'}</button>{/if}
    </div>
  {/if}
</div>

<style>
  .wrap { flex: 1; min-height: 0; display: flex; flex-direction: column; background: var(--bg); }
  .term { flex: 1; min-height: 0; padding: 8px 4px 8px 12px; }
  .term :global(.xterm) { height: 100%; }
  .term :global(.xterm-viewport) { background: transparent !important; }
  .status { flex: none; display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 20px; border-top: 1px solid var(--border); font-size: 13px; color: var(--muted); }
  .status.bad { color: var(--bad); }
</style>
