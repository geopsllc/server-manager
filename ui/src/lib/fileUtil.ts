import type { FsEntry } from './types';

export const parentOf = (p: string) => (p.lastIndexOf('/') <= 0 ? '/' : p.slice(0, p.lastIndexOf('/')));
export const baseOf = (p: string) => p.slice(p.lastIndexOf('/') + 1) || '/';
export const joinPath = (dir: string, name: string) => (dir === '/' ? `/${name}` : `${dir}/${name}`);
export const isDir = (e: FsEntry) => e.type === 'dir' || (e.type === 'link' && e.target_dir);

const EXT: Record<string, string> = {};
for (const e of 'jpg jpeg png gif webp heic heif bmp tif tiff svg raw cr2 cr3 nef arw dng avif'.split(' ')) EXT[e] = 'image';
for (const e of 'mp4 mkv mov avi m4v webm wmv mpg mpeg ts m2ts'.split(' ')) EXT[e] = 'film';
for (const e of 'mp3 flac m4a aac wav ogg opus alac aiff'.split(' ')) EXT[e] = 'music';
for (const e of 'zip tar gz tgz bz2 xz zst 7z rar iso dmg qcow2 img'.split(' ')) EXT[e] = 'archive';
for (const e of 'txt md log conf cfg ini json yaml yml toml xml csv sh py rs js ts c h go service env list srt nfo'.split(' ')) EXT[e] = 'text';

export const ext = (name: string) => (name.includes('.') ? name.slice(name.lastIndexOf('.') + 1).toLowerCase() : '');
export const kindOf = (e: FsEntry) => (isDir(e) ? 'folder' : e.type === 'link' && !e.target ? 'link' : EXT[ext(e.name)] ?? 'file');
export const iconOf = (e: FsEntry) => (e.type === 'link' && !isDir(e) && !EXT[ext(e.name)] ? 'link' : kindOf(e));

/** What Quick Look can show. */
export function previewKind(name: string): 'image' | 'video' | 'audio' | 'text' | null {
  const x = ext(name);
  if ('jpg jpeg png gif webp bmp avif'.split(' ').includes(x)) return 'image';
  if ('mp4 m4v webm mov'.split(' ').includes(x)) return 'video';
  if ('mp3 m4a aac wav ogg opus flac'.split(' ').includes(x)) return 'audio';
  if (EXT[x] === 'text' || x === '') return 'text';
  return null;
}

export function perms(mode: number, type: string): string {
  const t = type === 'dir' ? 'd' : type === 'link' ? 'l' : '-';
  let s = '';
  for (const shift of [6, 3, 0]) {
    const b = (mode >> shift) & 7;
    s += (b & 4 ? 'r' : '-') + (b & 2 ? 'w' : '-') + (b & 1 ? 'x' : '-');
  }
  return t + s;
}

export function when(t: number): string {
  if (!t) return '';
  const d = new Date(t * 1000);
  const now = new Date();
  const time = d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  if (d.toDateString() === now.toDateString()) return `Today ${time}`;
  const y = new Date(now.getTime() - 86_400_000);
  if (d.toDateString() === y.toDateString()) return `Yesterday ${time}`;
  return d.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' }) + ' ' + time;
}

/** A name not in `taken`: "name 2.ext", "name 3.ext"… */
export function freeName(taken: Set<string>, name: string, dir = false): string {
  if (!taken.has(name)) return name;
  const dot = dir ? -1 : name.lastIndexOf('.');
  const [stem, x] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ''];
  for (let i = 2; ; i++) if (!taken.has(`${stem} ${i}${x}`)) return `${stem} ${i}${x}`;
}

/** Progress colours: red → orange → blue → green. */
export function progressColor(p: number): string {
  if (p >= 100) return 'var(--ok)';
  if (p >= 60) return 'var(--accent)';
  if (p >= 25) return 'var(--warn)';
  return 'var(--bad)';
}

export const dlUrl = (path: string, inline = false) => `/api/files/download?path=${encodeURIComponent(path)}${inline ? '&inline=true' : ''}`;
export const zipUrl = (paths: string[]) => `/api/files/zip?paths=${encodeURIComponent(JSON.stringify(paths))}`;
