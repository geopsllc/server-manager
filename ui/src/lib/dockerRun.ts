/** Turns a pasted `docker run …` command into the New container form. */

export interface NewContainer {
  image: string;
  name: string;
  ports: string[];
  volumes: string[];
  env: string[];
  restart: string;
  network: string;
  hostname: string;
  user: string;
  labels: string[];
  devices: string[];
  cap_add: string[];
  privileged: boolean;
  cmd: string[];
  auto_update: boolean;
}

export const emptySpec = (): NewContainer => ({
  image: '',
  name: '',
  ports: [],
  volumes: [],
  env: [],
  restart: 'unless-stopped',
  network: '',
  hostname: '',
  user: '',
  labels: [],
  devices: [],
  cap_add: [],
  privileged: false,
  cmd: [],
  auto_update: true,
});

/** Shell-like split: quotes, backslash escapes and line continuations. */
export function shellWords(s: string): string[] {
  const out: string[] = [];
  let cur = '';
  let has = false;
  let q: '"' | "'" | null = null;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (q === "'") {
      if (c === "'") q = null;
      else cur += c;
    } else if (q === '"') {
      if (c === '"') q = null;
      else if (c === '\\' && i + 1 < s.length && '"\\$`'.includes(s[i + 1])) cur += s[++i];
      else cur += c;
    } else if (c === "'" || c === '"') {
      q = c;
      has = true;
    } else if (c === '\\') {
      const n = s[i + 1];
      if (n === '\n' || n === '\r') {
        i += n === '\r' && s[i + 2] === '\n' ? 2 : 1;
      } else if (n !== undefined) {
        cur += n;
        has = true;
        i++;
      }
    } else if (/\s/.test(c)) {
      if (cur || has) out.push(cur);
      cur = '';
      has = false;
    } else {
      cur += c;
      has = true;
    }
  }
  if (cur || has) out.push(cur);
  return out;
}

// Flags that take a value, mapped to how they fill the form.
const VALUE: Record<string, (s: NewContainer, v: string) => void> = {
  '--name': (s, v) => (s.name = v),
  '-p': (s, v) => s.ports.push(v),
  '--publish': (s, v) => s.ports.push(v),
  '-v': (s, v) => s.volumes.push(v),
  '--volume': (s, v) => s.volumes.push(v),
  '-e': (s, v) => s.env.push(v),
  '--env': (s, v) => s.env.push(v),
  '--restart': (s, v) => (s.restart = v.split(':')[0]),
  '--network': (s, v) => (s.network = v === 'bridge' ? '' : v),
  '--net': (s, v) => (s.network = v === 'bridge' ? '' : v),
  '-h': (s, v) => (s.hostname = v),
  '--hostname': (s, v) => (s.hostname = v),
  '-u': (s, v) => (s.user = v),
  '--user': (s, v) => (s.user = v),
  '-l': (s, v) => s.labels.push(v),
  '--label': (s, v) => s.labels.push(v),
  '--device': (s, v) => s.devices.push(v),
  '--cap-add': (s, v) => s.cap_add.push(v),
  '--pull': () => {},
};
// Flags without a value that are fine to drop: we always run detached.
const IGNORED = new Set(['-d', '--detach', '-i', '--interactive', '-t', '--tty', '--rm']);
// Other valueless docker run flags (not supported here, but they mustn't eat the image).
const BOOL = new Set(['--init', '--read-only', '--no-healthcheck', '--oom-kill-disable', '-P', '--publish-all', '--sig-proxy', '--quiet', '-q', '--help']);

export function parseDockerRun(text: string): { spec: NewContainer; ignored: string[] } {
  const w = shellWords(text.trim());
  // Skip "sudo docker run" / "docker container run" / "podman run".
  while (w.length && ['sudo', 'docker', 'podman', 'container', 'run', 'create'].includes(w[0])) w.shift();
  const spec = emptySpec();
  const ignored: string[] = [];
  let i = 0;
  for (; i < w.length; i++) {
    const a = w[i];
    if (!a.startsWith('-')) break;
    let [flag, val] = a.startsWith('--') && a.includes('=') ? [a.slice(0, a.indexOf('=')), a.slice(a.indexOf('=') + 1)] : [a, undefined as string | undefined];
    // -p8080:80 style
    if (!flag.startsWith('--') && flag.length > 2 && VALUE[flag.slice(0, 2)] && !/^-[dit]+$/.test(flag)) {
      [flag, val] = [flag.slice(0, 2), flag.slice(2)];
    }
    if (VALUE[flag]) {
      const v = val ?? w[++i];
      if (v === undefined) throw new Error(`${flag} needs a value`);
      VALUE[flag](spec, v);
    } else if (flag === '--privileged') {
      spec.privileged = val !== 'false';
    } else if (IGNORED.has(flag) || /^-[dit]+$/.test(flag)) {
      // detached / interactive / tty: not needed here
    } else {
      // Unsupported: skip it (and its value) so the image is still found.
      const takesValue = val === undefined && !BOOL.has(flag) && w[i + 1] !== undefined;
      ignored.push(takesValue ? `${flag} ${w[i + 1]}` : a);
      if (takesValue) i++;
    }
  }
  spec.image = w[i] ?? '';
  spec.cmd = w.slice(i + 1);
  if (!spec.image) throw new Error("Couldn't find the image in that command.");
  if (!spec.name) spec.name = defaultName(spec.image);
  return { spec, ignored };
}

/** "lscr.io/linuxserver/sonarr:latest" → "sonarr". */
export function defaultName(image: string): string {
  const last = image.split('@')[0].split('/').pop() ?? '';
  return last.split(':')[0].replace(/[^A-Za-z0-9_.-]/g, '-');
}
