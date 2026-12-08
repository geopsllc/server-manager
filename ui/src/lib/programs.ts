/**
 * Programs: processes bundled by what owns them (a service, container, VM,
 * login or user manager; else their process tree), as the Processes page and
 * the overview show them.
 */
import type { Proc, ProcGroup } from './types';

/** Real memory use: shared pages counted once (PSS), resident size if unknown. */
export const used = (p: Proc) => p.pss || p.mem;

// One line per owner: the service, container, VM or login session each process
// belongs to (its cgroup), so a service's helpers, a daemon that detached itself
// and everything inside a container add up in one place. A user's own services,
// containers and scopes are lines of their own, never lumped under the account.
// Processes that belong to none of those group by process tree instead, and
// kernel threads are one line.
export function programs(procs: Proc[]): ProcGroup[] {
  const all = new Map(procs.map((p) => [p.pid, p]));
  const isInit = (x: Proc) => x.pid === 1 || (x.name === 'systemd' && !x.owner);
  const treeOf = new Map<number, number>();
  const root = (p: Proc): number => {
    const known = treeOf.get(p.pid);
    if (known !== undefined) return known;
    const parent = all.get(p.ppid);
    const m = !parent || p.pid === 1 || isInit(parent) || parent.kernel || parent.owner ? p.pid : root(parent);
    treeOf.set(p.pid, m);
    return m;
  };
  const keyOf = (p: Proc) => (p.kernel ? 'kernel' : p.owner ? `u:${p.owner}` : `t:${root(p)}`);
  const by = new Map<string, Proc[]>();
  for (const p of all.values()) {
    const k = keyOf(p);
    (by.get(k) ?? by.set(k, []).get(k)!).push(p);
  }
  const out: ProcGroup[] = [];
  for (const [key, list] of by) {
    const kernel = key === 'kernel';
    // The main process: the oldest one whose parent is outside the group.
    const inside = new Set(list.map((x) => x.pid));
    const p = kernel
      ? (all.get(2) ?? list[0])
      : [...list].sort((a, b) => Number(inside.has(a.ppid)) - Number(inside.has(b.ppid)) || a.started - b.started || a.pid - b.pid)[0];
    const members = list.filter((x) => x.pid !== p.pid).sort((a, b) => b.cpu - a.cpu || a.pid - b.pid);
    const sum = (f: (x: Proc) => number) => list.reduce((s, x) => s + f(x), 0);
    const read_bps = sum((x) => x.read_bps);
    const write_bps = sum((x) => x.write_bps);
    out.push({
      key,
      p,
      title: kernel ? 'Kernel threads' : p.group || p.name,
      units: [...new Set(list.map((x) => x.unit).filter(Boolean))],
      members,
      count: list.length,
      cpu: sum((x) => x.cpu),
      mem: sum(used),
      read_bps,
      write_bps,
      io: read_bps + write_bps,
      group: kernel ? '' : p.group,
      group_kind: kernel ? '' : p.group_kind,
      kernel,
    });
  }
  return out;
}

export const KIND: Record<string, string> = { service: 'Service', container: 'Container', vm: 'VM', session: 'Login', user: 'User manager' };

/** Every line's kind, including the ones that belong to no unit. */
export const kindOf = (g: ProcGroup) => (g.kernel ? 'kernel' : g.group_kind || 'other');
/** Icon and plural label per kind, in the order the filter chips show them. */
export const KINDS: [string, string, string][] = [
  ['service', 'services', 'Services'],
  ['container', 'containers', 'Containers'],
  ['vm', 'vm', 'VMs'],
  ['session', 'terminal', 'Logins'],
  ['user', 'users', 'User managers'],
  ['other', 'activity', 'Other'],
  ['kernel', 'cpu', 'Kernel'],
];
export const ICON: Record<string, string> = Object.fromEntries(KINDS.map(([k, i]) => [k, i]));
