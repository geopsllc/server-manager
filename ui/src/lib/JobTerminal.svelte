<script lang="ts">
  /** A background job's output in a view-only terminal: all of it so far, then live. It has
   * the size of the terminal the job runs in, so progress bars redraw as they did there. */
  import { onDestroy, onMount } from 'svelte';
  import { Terminal } from '@xterm/xterm';
  import '@xterm/xterm/css/xterm.css';

  let { job }: {
    /** Whose output: "software", or a page's own job. */
    job: { kind: string; user?: string; network?: string };
  } = $props();

  /** As in joblog.rs. */
  const COLS = 110;
  const ROWS = 34;
  /** Text size, px. */
  const MAX = 13;
  const MIN = 9;

  let box = $state<HTMLDivElement>();
  let el = $state<HTMLDivElement>();
  let note = $state('');
  let term: Terminal | null = null;
  let ws: WebSocket | null = null;
  let ro: ResizeObserver | null = null;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let closed = false;

  const css = (v: string, fb: string) => getComputedStyle(document.documentElement).getPropertyValue(v).trim() || fb;

  function connect() {
    const proto = location.protocol === 'https:' ? 'wss' : 'ws';
    const q = new URLSearchParams({ kind: job.kind, user: job.user ?? '', network: job.network ?? '' });
    let fresh = true;
    let ended = false;
    ws = new WebSocket(`${proto}://${location.host}/api/jobs/output?${q}`);
    ws.binaryType = 'arraybuffer';
    ws.onmessage = (ev) => {
      if (typeof ev.data !== 'string') {
        // It starts over on a new connection.
        if (fresh) term?.reset();
        fresh = false;
        note = '';
        term?.write(new Uint8Array(ev.data));
        return;
      }
      const m = JSON.parse(ev.data);
      ended = true;
      note = m.error ?? '';
    };
    ws.onclose = () => {
      if (closed || ended) return;
      // The job runs on (this may be Server Manager restarting, for its own update).
      note = 'Reconnecting…';
      retry = setTimeout(connect, 1500);
    };
  }

  /** The largest text at which every column and row fits; on a small screen it scrolls. */
  function fit() {
    const screen = el?.querySelector<HTMLElement>('.xterm-screen');
    if (!term || !box?.clientWidth || !screen) return;
    for (let size = MAX; size >= MIN; size -= 0.5) {
      term.options.fontSize = size;
      const wide = screen.offsetWidth > box.clientWidth - 32;
      const tall = screen.offsetHeight > box.clientHeight - 16;
      // On a phone the width can't fit anyway: stay readable and scroll sideways.
      if (!tall && (!wide || size === MIN)) break;
    }
  }

  onMount(() => {
    const bg = css('--bg-2', '#16171a');
    term = new Terminal({
      cols: COLS,
      rows: ROWS,
      fontFamily: css('--mono', 'ui-monospace, SFMono-Regular, Menlo, monospace'),
      fontSize: MAX,
      lineHeight: 1.2,
      scrollback: 20000,
      disableStdin: true,
      cursorInactiveStyle: 'none',
      convertEol: true,
      theme: { background: bg, foreground: css('--text', '#e6e8eb'), cursor: bg, cursorAccent: bg, selectionBackground: 'rgba(115, 191, 255, 0.28)', blue: '#73BFFF', brightBlue: '#9ccfff' },
    });
    // Keys are the page's (Escape closes the pop-up), and the browser's own copy works.
    term.attachCustomKeyEventHandler(() => false);
    term.open(el!);
    ro = new ResizeObserver(() => requestAnimationFrame(fit));
    ro.observe(box!);
    connect();
  });

  onDestroy(() => {
    closed = true;
    clearTimeout(retry);
    ro?.disconnect();
    ws?.close();
    term?.dispose();
  });
</script>

<div class="box" bind:this={box}>
  <div class="term" bind:this={el}></div>
  {#if note}<span class="note">{note}</span>{/if}
</div>

<style>
  .box { flex: 1; min-width: 0; min-height: 0; overflow: auto; position: relative; background: var(--bg-2); padding: 8px 6px 8px 12px; }
  .box::-webkit-scrollbar-corner { background: transparent; }
  .term { min-width: max-content; overflow: hidden; }
  .term :global(.xterm-viewport) { background: transparent !important; }
  .note { position: absolute; right: 14px; bottom: 10px; font-size: 12px; color: var(--muted); background: var(--surface); border: 1px solid var(--border); border-radius: 99px; padding: 2px 10px; }
</style>
