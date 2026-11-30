<script lang="ts">
  /** One terminal session (the Terminal page keeps one per tab): a login shell on
   * the host, or with `path` another terminal WebSocket such as a VM's shell. */
  import { onDestroy, onMount } from 'svelte';
  import { Terminal } from '@xterm/xterm';
  import { FitAddon } from '@xterm/addon-fit';
  import { WebLinksAddon } from '@xterm/addon-web-links';
  import '@xterm/xterm/css/xterm.css';
  import { ApiError, post } from './api';

  let {
    active,
    ontitle,
    onclose,
    path = '/api/terminal',
  }: { active: boolean; ontitle: (t: string) => void; onclose: () => void; path?: string } = $props();

  let el = $state<HTMLDivElement>();
  let status = $state<'connecting' | 'open' | 'ended' | 'error'>('connecting');
  let note = $state('');
  let term: Terminal | null = null;
  let fit: FitAddon | null = null;
  let ws: WebSocket | null = null;
  let ro: ResizeObserver | null = null;
  const enc = new TextEncoder();
  const mac = /Mac|iPhone|iPad/.test(navigator.platform);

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
    ws = new WebSocket(`${proto}://${location.host}${path}${path.includes('?') ? '&' : '?'}cols=${t.cols}&rows=${t.rows}`);
    ws.binaryType = 'arraybuffer';
    ws.onopen = () => {
      status = 'open';
      if (active) t.focus();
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
        // `exit` / logout: the tab goes away, like closing a terminal window.
        status = 'ended';
        note = 'The session ended.';
        ws?.close();
        onclose();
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
    if (!term || !fit || !el?.offsetWidth) return;
    fit.fit();
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ cols: term.cols, rows: term.rows }));
  }

  export function focus() {
    term?.focus();
  }

  $effect(() => {
    if (active)
      requestAnimationFrame(() => {
        sendSize();
        term?.focus();
      });
  });

  onMount(() => {
    term = new Terminal({
      fontFamily: css('--mono', 'ui-monospace, SFMono-Regular, Menlo, monospace'),
      fontSize: 13,
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 10000,
      allowProposedApi: true,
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
    term.loadAddon(new WebLinksAddon());
    // Off a Mac, Ctrl+C is the interrupt key, so copy/paste are Ctrl+Shift+C / V
    // (as in most Linux terminals). On a Mac ⌘C / ⌘V work as usual.
    term.attachCustomKeyEventHandler((e) => {
      if (mac || e.type !== 'keydown' || !e.ctrlKey || !e.shiftKey) return true;
      if (e.code === 'KeyC') {
        const s = term!.getSelection();
        if (s) navigator.clipboard?.writeText(s);
        e.preventDefault();
        return false;
      }
      if (e.code === 'KeyV') return false; // the browser's own paste event does it
      return true;
    });
    term.onTitleChange((t) => ontitle(t));
    term.open(el!);
    term.onData((d) => ws?.readyState === WebSocket.OPEN && ws.send(enc.encode(d)));
    term.onBinary((d) => ws?.readyState === WebSocket.OPEN && ws.send(Uint8Array.from(d, (c) => c.charCodeAt(0))));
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

<div class="wrap" class:hidden={!active}>
  <div class="term" bind:this={el}></div>
  {#if status !== 'open'}
    <div class="status" class:bad={status === 'error'}>
      <span>{status === 'connecting' ? 'Starting a session…' : note}</span>
      {#if status !== 'connecting'}
        <span class="btns">
          <button class="sm" onclick={reconnect}>{status === 'error' ? 'Try again' : 'New session'}</button>
          <button class="sm ghost" onclick={onclose}>Close tab</button>
        </span>
      {/if}
    </div>
  {/if}
</div>

<style>
  .wrap { position: absolute; inset: 0; display: flex; flex-direction: column; background: var(--bg); }
  .wrap.hidden { visibility: hidden; pointer-events: none; }
  .term { flex: 1; min-height: 0; padding: 8px 4px 6px 12px; }
  .term :global(.xterm) { height: 100%; }
  .term :global(.xterm-viewport) { background: transparent !important; }
  .status { flex: none; display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 16px; border-top: 1px solid var(--border); font-size: 13px; color: var(--muted); }
  .status.bad { color: var(--bad); }
  .btns { display: flex; gap: 6px; }
</style>
