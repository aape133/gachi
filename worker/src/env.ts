// What the Worker is given: its Durable Objects and the limits a test run may change.

import type { Local } from "./local";
import type { Counts } from "./counts";
import type { Jam } from "./jam";

export interface Env {
  ROOMS: DurableObjectNamespace<Jam>;
  LIMITER: DurableObjectNamespace<Counts>;
  LOBBY: DurableObjectNamespace<Local>;
  /** optional override of the per-IP attempt limit (tests) */
  ATTEMPTS_PER_MIN?: string;
  /** optional overrides of `HOST_CHECK_MS` / `HOST_STALE_MS` (tests) */
  HOST_CHECK_MS?: string;
  HOST_STALE_MS?: string;
}
