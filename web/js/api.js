export async function api(method, url, body) {
  const res = await fetch(url, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
  return data;
}

export const wsUrl = (path) => `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}${path}`;

// Live lists from the server ({ agents, servers } handlers); reconnects with backoff.
export function subscribeEvents(handlers, onConnection = () => {}) {
  let retry = 0;
  const connect = () => {
    const ws = new WebSocket(wsUrl('/ws/events'));
    ws.onopen = () => {
      retry = 0;
      onConnection(true);
    };
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      handlers[msg.type]?.(msg[msg.type]);
    };
    ws.onclose = () => {
      onConnection(false);
      setTimeout(connect, Math.min(5000, 400 * 2 ** retry++));
    };
  };
  connect();
}
