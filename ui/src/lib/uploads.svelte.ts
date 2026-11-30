/**
 * Browser → server uploads, one file at a time over XHR (for progress). The
 * agent writes into ".<name>.smpart" and renames at the end, so a paused or
 * broken upload resumes from what already arrived.
 */
import { api, ApiError, post } from './api';
import { freeName, joinPath } from './fileUtil';
import type { FsConflict, FsListing } from './types';

export type Choice = 'keep_both' | 'replace' | 'skip' | 'merge' | 'stop';
export interface Item {
  file: File;
  /** Folder path inside the upload ("Photos/2024"), '' at the top. */
  rel: string;
}
export interface Upload {
  id: number;
  dir: string;
  items: Item[];
  index: number;
  total: number;
  /** Bytes of finished (or skipped) files. */
  doneBefore: number;
  /** Bytes of the file in flight. */
  current: number;
  currentName: string;
  currentDir: string;
  currentSize: number;
  state: 'running' | 'paused' | 'conflict' | 'done' | 'failed' | 'stopped';
  error: string;
  skipped: number;
  conflict: FsConflict | null;
  finishedAt: number;
}

export const uploads = $state<{ list: Upload[] }>({ list: [] });
const xhrs = new Map<number, XMLHttpRequest>();
const answers = new Map<number, (c: Choice, all: boolean) => void>();
const sticky = new Map<number, Choice>();
let nextId = 1;
let onFinish: (() => void) | null = null;

export const onUploadFinished = (f: () => void) => (onFinish = f);

/** Files dropped from the desktop, folders included. */
export async function collect(dt: DataTransfer): Promise<Item[]> {
  const entries = [...dt.items].map((i) => i.webkitGetAsEntry?.()).filter((e): e is FileSystemEntry => !!e);
  if (!entries.length) return [...dt.files].map((file) => ({ file, rel: '' }));
  const out: Item[] = [];
  const walk = async (e: FileSystemEntry, rel: string): Promise<void> => {
    if (e.isFile) {
      const file = await new Promise<File>((res, rej) => (e as FileSystemFileEntry).file(res, rej));
      out.push({ file, rel });
    } else if (e.isDirectory) {
      const reader = (e as FileSystemDirectoryEntry).createReader();
      const sub = rel ? `${rel}/${e.name}` : e.name;
      for (;;) {
        const batch = await new Promise<FileSystemEntry[]>((res, rej) => reader.readEntries(res, rej));
        if (!batch.length) break;
        for (const b of batch) await walk(b, sub);
      }
    }
  };
  for (const e of entries) await walk(e, '');
  return out;
}

/** Files from an <input type=file> (webkitdirectory gives relative paths). */
export const fromInput = (files: FileList): Item[] =>
  [...files].map((file) => {
    const rp = (file as File & { webkitRelativePath?: string }).webkitRelativePath ?? '';
    return { file, rel: rp.includes('/') ? rp.slice(0, rp.lastIndexOf('/')) : '' };
  });

export function start(dir: string, items: Item[]) {
  if (!items.length) return;
  const u: Upload = {
    id: nextId++,
    dir,
    items,
    index: 0,
    total: items.reduce((s, i) => s + i.file.size, 0),
    doneBefore: 0,
    current: 0,
    currentName: '',
    currentDir: dir,
    currentSize: 0,
    state: 'running',
    error: '',
    skipped: 0,
    conflict: null,
    finishedAt: 0,
  };
  uploads.list.push(u);
  run(uploads.list.at(-1)!);
}

export function pause(id: number) {
  const u = uploads.list.find((x) => x.id === id);
  if (!u || u.state !== 'running') return;
  u.state = 'paused';
  xhrs.get(id)?.abort();
}

export function resume(id: number) {
  const u = uploads.list.find((x) => x.id === id);
  if (!u || (u.state !== 'paused' && u.state !== 'failed')) return;
  u.state = 'running';
  u.error = '';
  run(u);
}

export function stop(id: number) {
  const u = uploads.list.find((x) => x.id === id);
  if (!u) return;
  if (u.state === 'conflict') answers.get(id)?.('stop', false);
  u.state = 'stopped';
  u.finishedAt = Date.now();
  xhrs.get(id)?.abort();
}

export function dismiss(id: number) {
  uploads.list = uploads.list.filter((x) => x.id !== id);
  sticky.delete(id);
}

export function answer(id: number, c: Choice, all: boolean) {
  answers.get(id)?.(c, all);
}

function ask(u: Upload, c: FsConflict): Promise<{ c: Choice; all: boolean }> {
  const s = sticky.get(u.id);
  if (s) return Promise.resolve({ c: s, all: true });
  u.conflict = c;
  u.state = 'conflict';
  return new Promise((res) =>
    answers.set(u.id, (choice, all) => {
      answers.delete(u.id);
      u.conflict = null;
      if (u.state === 'conflict') u.state = choice === 'stop' ? 'stopped' : 'running';
      if (all) sticky.set(u.id, choice);
      res({ c: choice, all });
    }),
  );
}

const listings = new Map<string, Map<string, { dir: boolean; size: number; mtime: number }>>();
async function namesIn(dir: string) {
  let m = listings.get(dir);
  if (!m) {
    const l = await api<FsListing>(`/files/list?path=${encodeURIComponent(dir)}`);
    m = new Map(l.entries.map((e) => [e.name, { dir: e.type === 'dir', size: e.size, mtime: e.mtime }]));
    listings.set(dir, m);
  }
  return m;
}

async function ensureDir(dir: string, base: string) {
  // Create each missing level below `base`.
  const rest = dir.slice(base.length).split('/').filter(Boolean);
  let cur = base;
  for (const part of rest) {
    const names = await namesIn(cur);
    const next = joinPath(cur, part);
    if (!names.has(part)) {
      await post('/files/mkdir', { path: next });
      names.set(part, { dir: true, size: 0, mtime: Date.now() / 1000 });
    }
    cur = next;
  }
}

async function run(u: Upload) {
  listings.clear();
  try {
    while (u.index < u.items.length) {
      if (u.state !== 'running') return;
      const it = u.items[u.index];
      const dir = it.rel ? joinPath(u.dir, it.rel) : u.dir;
      if (it.rel) await ensureDir(dir, u.dir);
      const names = await namesIn(dir);
      let name = it.file.name;
      let replace = false;
      const existing = names.get(name);
      if (existing) {
        const { c } = await ask(u, {
          source: it.file.name,
          dest: joinPath(dir, name),
          src_dir: false,
          src_size: it.file.size,
          src_mtime: Math.floor(it.file.lastModified / 1000),
          dst_dir: existing.dir,
          dst_size: existing.size,
          dst_mtime: existing.mtime,
        });
        if ((u.state as string) === 'stopped' || c === 'stop') {
          u.state = 'stopped';
          u.finishedAt = Date.now();
          return;
        }
        if (c === 'skip' || (c === 'replace' && existing.dir)) {
          u.doneBefore += it.file.size;
          u.skipped++;
          u.index++;
          continue;
        }
        if (c === 'replace') replace = true;
        else name = freeName(new Set(names.keys()), name);
      }
      u.currentName = name;
      u.currentDir = dir;
      u.currentSize = it.file.size;
      const { size: have } = await api<{ size: number }>(`/files/partial?dir=${encodeURIComponent(dir)}&name=${encodeURIComponent(name)}`);
      const offset = have > 0 && have < it.file.size ? have : 0;
      u.current = offset;
      // System folders and dot-files need a fresh password; ask before streaming.
      await post('/files/access', { write: [joinPath(dir, name)] });
      await send(u, dir, name, it.file, offset, replace);
      names.set(name, { dir: false, size: it.file.size, mtime: Date.now() / 1000 });
      u.doneBefore += it.file.size;
      u.current = 0;
      u.index++;
    }
    u.state = 'done';
    u.currentName = '';
    u.finishedAt = Date.now();
  } catch (e) {
    if ((u.state as string) === 'paused' || (u.state as string) === 'stopped') return;
    u.state = 'failed';
    u.error = e instanceof ApiError ? e.message : e instanceof Error ? e.message : String(e);
  } finally {
    onFinish?.();
  }
}

function send(u: Upload, dir: string, name: string, file: File, offset: number, replace: boolean): Promise<void> {
  return new Promise((res, rej) => {
    const x = new XMLHttpRequest();
    xhrs.set(u.id, x);
    const q = new URLSearchParams({ dir, name, offset: String(offset), replace: String(replace) });
    x.open('POST', `/api/files/upload?${q}`);
    x.setRequestHeader('X-SM-Request', '1');
    x.setRequestHeader('Content-Type', 'application/octet-stream');
    x.upload.onprogress = (e) => (u.current = offset + e.loaded);
    x.onload = () => {
      xhrs.delete(u.id);
      if (x.status >= 200 && x.status < 300) return res();
      let msg = x.statusText;
      try {
        msg = JSON.parse(x.responseText).message ?? msg;
      } catch {
        /* not JSON */
      }
      rej(new Error(msg));
    };
    x.onerror = () => rej(new Error('the connection broke off; resume to continue'));
    x.onabort = () => rej(new Error('paused'));
    x.send(offset ? file.slice(offset) : file);
  });
}
