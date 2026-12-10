// Attempts counted per network, in memory (the `Counts` Durable Object).

import { DurableObject } from "cloudflare:workers";
import type { Env } from "./env";

/** wrong room passwords one caller may give one room in `WRONG_WINDOW_MS`; past that its
 *  requests to that room are refused here, before they reach the host. (The host also
 *  stops answering everybody after many wrong ones in a minute: that is the guard against
 *  guessing from many addresses, and it no longer locks everybody out because of one) */
const WRONG_PER_WINDOW = 5;

const WRONG_WINDOW_MS = 10 * 60_000;

/**
 * Counts attempts per caller per minute: one of `SHARDS` objects, in memory only (nothing
 * is ever written, and losing the counts on eviction is fine).
 */
export class Counts extends DurableObject<Env> {
  private seen = new Map<string, { start: number; count: number }>();
  /** wrong room passwords per caller and room ("key code"), in `WRONG_WINDOW_MS` from `start` */
  private wrongs = new Map<string, { start: number; count: number }>();

  /** One attempt by `key`: "limited" past `limit` this minute; "locked" when it asks to join
   *  `code` and gave that room's password wrong too often (see `WRONG_PER_WINDOW`). */
  async attempt(key: string, limit: number, code: string | null): Promise<"ok" | "limited" | "locked"> {
    const now = Date.now();
    const h = this.seen.get(key);
    if (!h || now - h.start > 60_000) {
      this.seen.set(key, { start: now, count: 1 });
      if (this.seen.size > 1024) for (const [k, v] of this.seen) if (now - v.start > 60_000) this.seen.delete(k);
    } else if (++h.count > limit) {
      return "limited";
    }
    if (code) {
      const w = this.wrongs.get(`${key} ${code}`);
      if (w && now - w.start <= WRONG_WINDOW_MS && w.count >= WRONG_PER_WINDOW) return "locked";
    }
    return "ok";
  }

  /** The host found `key`'s password for `code` wrong. */
  async wrong(key: string, code: string) {
    const now = Date.now();
    const k = `${key} ${code}`;
    const w = this.wrongs.get(k);
    if (!w || now - w.start > WRONG_WINDOW_MS) {
      this.wrongs.set(k, { start: now, count: 1 });
      if (this.wrongs.size > 1024) for (const [x, v] of this.wrongs) if (now - v.start > WRONG_WINDOW_MS) this.wrongs.delete(x);
    } else {
      w.count++;
    }
  }
}
