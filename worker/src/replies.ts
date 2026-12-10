// How a request is answered: over a WebSocket that says one thing and closes.


/** A close reason must fit 123 bytes, or `close` throws and the socket stays open. */
export function reason(kind: string): string {
  return kind.replace(/[^a-z_]/g, "").slice(0, 40) || "error";
}

/** Browsers that have been here once come back over HTTPS only, for a year (the pages in
 *  `public/` say the same in `_headers`). Not for subdomains: none are ours to speak for. */
export const HSTS = "max-age=31536000";

/** How long a connection that has been told all it will hear may take to close itself. */
export const LINGER_MS = 2000;

/**
 * A WebSocket that only says one thing. The other side closes it (the app does, as soon
 * as it has the answer) and that close is answered; only a client that does not is closed
 * from here, after `LINGER_MS`. Closing first from here ends the connection in a way that
 * is counted as an error (`responseStreamDisconnected`), on every refusal and every lookup.
 */
export function sayOnce(msg: unknown, code: number, why: string): Response {
  const [client, server] = Object.values(new WebSocketPair());
  server.accept();
  server.send(JSON.stringify(msg));
  let over = false;
  const end = (c: number, w: string) => {
    if (over) return;
    over = true;
    try {
      server.close(c, w);
    } catch {
      /* gone already */
    }
  };
  server.addEventListener("close", () => end(1000, "bye"));
  server.addEventListener("error", () => end(1000, "bye"));
  setTimeout(() => end(code, why), LINGER_MS);
  return new Response(null, { status: 101, webSocket: client });
}

/** A WebSocket that only says one error (for refusals before reaching a room). */
export function refuse(kind: string, message: string): Response {
  return sayOnce({ t: "error", kind, message }, 1008, reason(kind));
}
