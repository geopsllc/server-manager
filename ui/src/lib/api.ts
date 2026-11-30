export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

type Handler = () => Promise<boolean>;
let reauthHandler: Handler | null = null;
let unauthHandler: (() => void) | null = null;

/** Called when the agent wants a password re-confirm; resolve true to retry. */
export function onReauth(h: Handler) {
  reauthHandler = h;
}
/** Called when the session has expired. */
export function onUnauthenticated(h: () => void) {
  unauthHandler = h;
}

interface Opts {
  method?: 'GET' | 'POST';
  body?: unknown;
  retried?: boolean;
}

export async function api<T = unknown>(path: string, opts: Opts = {}): Promise<T> {
  const headers: Record<string, string> = { 'X-SM-Request': '1' };
  if (opts.body !== undefined) headers['Content-Type'] = 'application/json';
  const res = await fetch('/api' + path, {
    method: opts.method ?? 'GET',
    headers,
    credentials: 'same-origin',
    body: opts.body === undefined ? undefined : JSON.stringify(opts.body),
  });
  if (res.status === 204) return undefined as T;
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    if (data.code === 'reauth_required' && reauthHandler && !opts.retried) {
      if (await reauthHandler()) return api<T>(path, { ...opts, retried: true });
    }
    if (res.status === 401 && path !== '/login' && path !== '/me') unauthHandler?.();
    throw new ApiError(res.status, data.code ?? 'error', data.message ?? res.statusText);
  }
  return data as T;
}

export const post = <T = unknown>(path: string, body?: unknown) => api<T>(path, { method: 'POST', body: body ?? {} });
