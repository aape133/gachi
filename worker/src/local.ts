// Nearby rooms: the open rooms of one network (the `Local` Durable Object).

import { DurableObject } from "cloudflare:workers";
import type { Env } from "./env";
import { cleanGw, cleanLan } from "./network";

/** nearby-room lookups per IP per minute (the home screen asks every ~30 s) */
const NEARBY_PER_MIN = 10;

/** a listed room is dropped after this long without the host refreshing it */
const LOBBY_TTL_MS = 12 * 3600_000;

export interface LobbyEntry {
  name: string;
  host: string;
  lan: string | null;
  /** see cleanGw: only callers who bring the same value are shown the room */
  gw: string | null;
  locked: boolean;
}

export function cleanEntry(raw: unknown): LobbyEntry | null {
  if (!raw || typeof raw !== "object") return null;
  const entry = raw as Record<string, unknown>;
  const text = (v: unknown, n: number) => (typeof v === "string" ? [...v.trim()].slice(0, n).join("") : "");
  // (a room that cannot say which router it is behind is not listed: its tag alone is
  // shared by about a thousand addresses)
  const gw = cleanGw(entry.gw);
  if (!gw) return null;
  return { name: text(entry.name, 40), host: text(entry.host, 12), lan: cleanLan(entry.lan), gw, locked: !!entry.locked };
}

interface Listed extends LobbyEntry {
  code: string;
  /** the listing network's tag (see whereOf) */
  tag: string;
  members: number;
  max_peers: number;
  at?: number;
}

/** how often a shard looks for listings nobody refreshed */
const SWEEP_MS = 3600_000;

/**
 * Open rooms for the "nearby rooms" list: one of `SHARDS` objects, each holding the rooms
 * of the networks that fall to it, told apart by their tag. A room is here from when its
 * host lists it until the code goes off or the host is gone; what is left behind anyway is
 * swept hourly, and a shard with nothing in it keeps nothing.
 */
export class Local extends DurableObject<Env> {
  /** lookups per caller this minute (in memory: losing it on eviction is fine) */
  private hits = new Map<string, { start: number; count: number }>();

  /** Where a room is kept: by network tag and router value first, so that a lookup reads
   *  only the rooms behind the caller's router, not every room of the shard. */
  private static at(tag: string, gw: string | null, code: string): string {
    return `${tag}.${gw ?? "-"}.${code}`;
  }

  async put(room: Listed) {
    await this.ctx.storage.put(Local.at(room.tag, room.gw, room.code), { ...room, at: Date.now() });
    // (as listed before rooms were kept by router: under the code alone)
    await this.ctx.storage.delete(room.code);
    if ((await this.ctx.storage.getAlarm()) === null) await this.ctx.storage.setAlarm(Date.now() + SWEEP_MS);
  }

  async drop(code: string, tag: string | null = null, gw: string | null = null) {
    // (only a shard that lists something is touched at all)
    if ((await this.ctx.storage.getAlarm()) === null) return;
    await this.ctx.storage.delete(tag ? [Local.at(tag, gw, code), code] : [code]);
    if ((await this.ctx.storage.list({ limit: 1 })).size === 0) await this.empty();
  }

  /** Nothing listed: nothing kept (the alarm first: emptying the storage leaves it). */
  private async empty() {
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }

  async alarm() {
    const now = Date.now();
    const all = await this.ctx.storage.list<Listed>();
    let left = 0;
    for (const [key, r] of all) {
      if (now - (r.at ?? 0) > LOBBY_TTL_MS) await this.ctx.storage.delete(key);
      else left++;
    }
    if (left > 0) await this.ctx.storage.setAlarm(now + SWEEP_MS);
    else await this.empty();
  }

  /** Rooms listed from behind the caller's router (same tag, same router value, and the same
   *  subnet when both sides know theirs), newest first; `null` when `key` asked too often
   *  this minute. */
  async list(tag: string, gw: string | null, lan: string | null, key = "local") {
    const now = Date.now();
    const h = this.hits.get(key);
    if (!h || now - h.start > 60_000) {
      this.hits.set(key, { start: now, count: 1 });
      // forget callers that went quiet
      if (this.hits.size > 256) for (const [k, v] of this.hits) if (now - v.start > 60_000) this.hits.delete(k);
    } else if (++h.count > NEARBY_PER_MIN) {
      return null;
    }
    // (no router value: nothing is listed for it. A shard with nothing listed has no
    // alarm: answered without reading its storage)
    if (!gw || (await this.ctx.storage.getAlarm()) === null) return [];
    // the tag narrows it to about a thousand addresses; the router value makes it exact:
    // only those rooms are read
    const all = await this.ctx.storage.list<Listed>({ prefix: Local.at(tag, gw, "") });
    const out: Listed[] = [];
    for (const [key, r] of all) {
      if (now - (r.at ?? 0) > LOBBY_TTL_MS) {
        await this.ctx.storage.delete(key);
        continue;
      }
      if (r.tag !== tag || r.gw !== gw) continue;
      if (lan && r.lan && lan !== r.lan) continue;
      out.push(r);
    }
    out.sort((a, b) => (b.at ?? 0) - (a.at ?? 0));
    return out.slice(0, 10).map(({ code, name, host, locked, members, max_peers }) => ({ code, name, host, locked, members, max_peers }));
  }
}
