// One room code: the host's connection, the newcomers waiting on it (the `Jam` Durable Object).

import { DurableObject } from "cloudflare:workers";
import type { Env } from "./env";
import { randomKey } from "./codes";
import { LINGER_MS, reason, refuse } from "./replies";
import { SHARDS, parseNet } from "./network";
import { cleanEntry } from "./local";
import type { LobbyEntry } from "./local";

const GRACE_MS = 30_000;

/** after a new host key (`rekey`), the one before still takes the code over for this long,
 *  once, and only while no host holds it: the host may leave before its room has heard
 *  the new key (right after someone else left, as a session ends), and the next host
 *  only has the old one */
const PREV_KEY_MS = 60_000;

/** how often a room looks whether its host is still there */
const HOST_CHECK_MS = 3600_000;

/** a host that has not sent its keepalive ("ping", every 5 s) for this long is gone: its
 *  PC lost power or its network, and the connection was never closed */
const HOST_STALE_MS = 5 * 60_000;

/** …and when someone asks to join: a host silent this long (12 pings missed) is gone */
const JOIN_STALE_MS = 60_000;

/** the biggest room the server keeps (the app itself opens up to 16 for now: room to grow
 *  without a server update) */
const MAX_ROOM = 32;

interface Stored {
  code: string;
  hostKey: string;
  maxPeers: number;
  members: number;
  /** the host's public key newcomers seal their requests to (hex) */
  joinKey: string;
  /** the host's ML-KEM-768 public key (hex), if its version has one (from 0.11 on): handed
   * to newcomers next to `joinKey`; older ones do not look at it */
  joinKem?: string;
  /** the room has a password */
  locked: boolean;
  /** the host key before the last `rekey`, and until when it still counts (see `PREV_KEY_MS`) */
  prevKey?: string;
  prevUntil?: number;
  /** where the room is listed for nearby people (the host's `whereOf` net), if at all */
  lobby?: { net: string; entry: LobbyEntry };
}

interface Attachment {
  role: "host" | "join";
  /** the code this connection came in on */
  code: string;
  /** where the connection comes from, as kept (see whereOf) */
  net?: string;
  /** for newcomers: the id of their pending request */
  req?: number;
  /** for hosts: this socket has sent host_open successfully */
  open?: boolean;
  /** when it connected (ms) */
  at?: number;
  /** it has been told all it will hear (an error, or the welcome) and is on its way out */
  done?: number;
  /** for hosts: messages in the minute that began at `since` (ms) */
  n?: number;
  since?: number;
  /** for newcomers: its attempt shard and key (see `withCode`) */
  who?: string;
}

/** what a newcomer is told when no host holds the code: it was mistyped, the room is over,
 *  or the host's connection dropped a moment ago (which of these is not looked up) */
const NO_HOST: [string, string] = ["not_found", "방을 찾을 수 없어요. 코드를 다시 확인해 주세요. 방장 연결이 잠시 끊긴 것이라면 조금 뒤에 다시 시도해 주세요."];

/** messages a host connection may send per minute. A room sends a few when someone comes or
 *  goes; each one wakes the object, and most write the room down again: without a limit one
 *  connection could use up the day's writes for everybody */
const HOST_MSGS_PER_MIN = 120;

/** newcomers waiting for the host's answer, per room */
const MAX_WAITING = 16;

/** an ML-KEM-768 public key in hex (1184 bytes) */
const JOIN_KEM = /^[0-9a-f]{2368}$/;

/** a newcomer waits this long at most */
const JOIN_WAIT_MS = 60_000;

const HEX = /^[0-9a-f]*$/;

export class Jam extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // keepalive pings are answered without waking the object (no cost while idle)
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(req: Request): Promise<Response> {
    const code = req.headers.get("x-gachi-code") ?? "";
    const role = req.headers.get("x-gachi-role") === "host" ? "host" : "join";
    const net = req.headers.get("x-gachi-net") ?? "local";
    const who = req.headers.get("x-gachi-who") ?? undefined;
    // a host that stopped answering (power cut, network gone) and whose connection never
    // closed: found out now, when someone wants in, not at the hourly look (until then
    // every newcomer waited a minute for an answer that could not come). The app says
    // "ping" every 5 s, answered without waking this object.
    if (role === "join" && this.dropStale(JOIN_STALE_MS) && this.hosts().length === 0) {
      await this.hostLeft(null);
    }
    // a code no host is connected to: refused here, without touching the object's storage
    // (most of these are mistyped or old codes, and each would leave an object behind)
    if (role === "join" && this.hosts().length === 0) return refuse(NO_HOST[0], NO_HOST[1]);
    const [client, server] = Object.values(new WebSocketPair());
    if (role === "join") {
      // newcomers wait here until the host answers. One that never asks, or is never
      // answered, would wait for ever: the stale ones go, and past the limit nobody new
      // gets in line (each one costs the host a message and a decryption)
      const now = Date.now();
      let waiting = 0;
      for (const j of this.ctx.getWebSockets("join")) {
        const a = j.deserializeAttachment() as Attachment;
        if (a?.done) {
          // (one that was answered and should be gone: if it is still here after a
          // minute, its closing was lost with the object's memory)
          if (now - a.done > JOIN_WAIT_MS) {
            try {
              j.close(1000, "bye");
            } catch {
              /* closed meanwhile */
            }
          }
        } else if (now - (a?.at ?? 0) > JOIN_WAIT_MS) this.fail(j, "timeout", "방장이 응답하지 않았어요. 다시 시도해 주세요.");
        else waiting++;
      }
      if (waiting >= MAX_WAITING) return refuse("rate_limited", "지금 들어오려는 사람이 너무 많아요. 잠시 후 다시 해 주세요.");
    }
    this.ctx.acceptWebSocket(server, [role]);
    server.serializeAttachment({ role, code, net, at: Date.now(), ...(role === "join" && who ? { who } : {}) } satisfies Attachment);
    // a newcomer first needs the host's join key to seal its request
    if (role === "join") {
      const room = await this.room();
      const refusal = this.joinRefusal(room);
      if (refusal) this.fail(server, refusal[0], refusal[1]);
      else this.send(server, { t: "host", join_key: room!.joinKey, ...(room!.joinKem ? { join_kem: room!.joinKem } : {}), locked: room!.locked });
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  /** Why a newcomer cannot ask to join right now, if it cannot. */
  private joinRefusal(room: Stored | undefined): [string, string] | null {
    if (!room || this.hosts().length === 0) return NO_HOST;
    if (room.members >= room.maxPeers) return ["full", "방이 가득 찼어요."];
    return null;
  }

  private hosts(): WebSocket[] {
    return this.ctx.getWebSockets("host").filter((ws) => ws.readyState === 1 && (ws.deserializeAttachment() as Attachment)?.open);
  }

  /** The room, if a host is connected (only then is the storage read: see the top). */
  private async room(): Promise<Stored | undefined> {
    return this.hosts().length === 0 ? undefined : this.ctx.storage.get<Stored>("room");
  }

  /** Forgets the room: off the nearby list, and nothing left in storage (the alarm first:
   *  emptying the storage does not take it along). */
  private async forget(room: Stored | undefined) {
    if (room) await this.unlist(room);
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }

  private send(ws: WebSocket, msg: unknown) {
    try {
      ws.send(JSON.stringify(msg));
    } catch {
      /* closed meanwhile */
    }
  }

  private fail(ws: WebSocket, kind: string, message: string) {
    this.send(ws, { t: "error", kind, message });
    this.finish(ws, 1008, reason(kind));
  }

  /** This connection has heard all it will: it is left to close itself (see `sayOnce`),
   *  and closed from here if it has not after `LINGER_MS`. Nothing it sends meanwhile counts. */
  private finish(ws: WebSocket, code: number, why: string) {
    try {
      const att = ws.deserializeAttachment() as Attachment;
      ws.serializeAttachment({ ...att, open: false, done: Date.now() } satisfies Attachment);
    } catch {
      /* closed meanwhile */
    }
    setTimeout(() => {
      try {
        ws.close(code, why);
      } catch {
        /* it closed itself: the usual case */
      }
    }, LINGER_MS);
  }

  async webSocketMessage(ws: WebSocket, raw: string | ArrayBuffer) {
    if (typeof raw !== "string" || raw.length > 32_768) return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    // (what a connection sends is not known to be anything: each field is looked at
    // before it is used)
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    }
    // (valid JSON that is no message: `null`, a number, a list. Reading `.t` of `null`
    // threw, and the handler ended in an exception instead of an answer)
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    const msg = parsed as Record<string, unknown>;
    const att = ws.deserializeAttachment() as Attachment;
    if (att.done) return;
    if (att.role === "host") {
      const now = Date.now();
      const fresh = !att.since || now - att.since > 60_000;
      att.since = fresh ? now : att.since;
      att.n = fresh ? 1 : (att.n ?? 0) + 1;
      ws.serializeAttachment(att);
      if (att.n > HOST_MSGS_PER_MIN) {
        // (its room goes the way of any host whose connection ended: kept 30 s, then forgotten)
        const held = att.open === true;
        this.fail(ws, "rate_limited", "요청이 너무 많아요. 잠시 후 다시 해 주세요.");
        if (held) await this.hostLeft(ws);
        return;
      }
      return this.onHost(ws, att, msg);
    }
    return this.onJoin(ws, att, msg);
  }

  private async onHost(ws: WebSocket, att: Attachment, msg: Record<string, unknown>) {
    if (msg.t !== "host_open" && !att.open) {
      // (nothing to do for a host that has not opened; and nothing read for it)
      if (typeof msg.t === "string" && ["capacity", "lobby", "admit", "close", "rekey"].includes(msg.t)) return;
      return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    }
    const room = await this.ctx.storage.get<Stored>("room");
    switch (msg.t) {
      case "host_open": {
        const code = room?.code ?? att.code;
        // (the key before the last change: once, soon after, while nobody holds the code)
        const byPrev =
          !!room?.prevKey && msg.host_key === room.prevKey && Date.now() < (room.prevUntil ?? 0) && this.hosts().length === 0;
        if (room && msg.host_key !== room.hostKey && !byPrev) {
          return this.fail(ws, "code_taken", "이 코드는 다른 방이 쓰고 있어요. 새 코드를 만들어 주세요.");
        }
        // (a host reopening a forgotten code brings the key we gave it; anything else gets a new one)
        const hostKey = room?.hostKey ?? (typeof msg.host_key === "string" && /^[0-9a-f]{32}$/.test(msg.host_key) ? msg.host_key : randomKey());
        if (typeof msg.join_key !== "string" || !/^[0-9a-f]{64}$/.test(msg.join_key)) {
          return this.fail(ws, "bad_request", "앱을 최신 버전으로 업데이트해 주세요.");
        }
        const stored: Stored = {
          code,
          hostKey,
          maxPeers: clampSize(msg.max_peers),
          members: clampMembers(msg.members),
          joinKey: msg.join_key,
          // (anything that is not such a key is left out: the room then works as before)
          ...(typeof msg.join_kem === "string" && JOIN_KEM.test(msg.join_kem) ? { joinKem: msg.join_kem } : {}),
          locked: msg.locked === true,
          // a takeover from another network re-lists it with `lobby`
          lobby: room?.lobby?.net === att.net ? room?.lobby : undefined,
        };
        if (room?.lobby && !stored.lobby) await this.unlist(room);
        await this.ctx.storage.put("room", stored);
        await this.list(stored);
        // (this also ends a grace period that was running)
        await this.ctx.storage.setAlarm(Date.now() + (Number(this.env.HOST_CHECK_MS) || HOST_CHECK_MS));
        // one host per code: a takeover replaces the old connection
        for (const other of this.hosts()) if (other !== ws) this.fail(other, "code_taken", "다른 기기에서 방을 이어받았어요.");
        ws.serializeAttachment({ ...att, open: true } satisfies Attachment);
        this.send(ws, { t: "opened", code, host_key: hostKey });
        return;
      }
      case "capacity": {
        if (!att.open || !room) return;
        const [size, members] = [clampSize(msg.max_peers), clampMembers(msg.members)];
        // (told again what is already written down: nothing to write)
        if (size === room.maxPeers && members === room.members) return;
        room.maxPeers = size;
        room.members = members;
        await this.ctx.storage.put("room", room);
        await this.list(room);
        return;
      }
      case "lobby": {
        if (!att.open || !room) return;
        const entry = cleanEntry(msg.lobby);
        // (the same listing again, from the same network: nothing to write)
        const was = room.lobby;
        if ((!was && !entry) || (was && entry && was.net === (att.net ?? "local") && JSON.stringify(was.entry) === JSON.stringify(entry))) return;
        // (listed under its router's value: one that changed is another listing)
        if (room.lobby && (!entry || room.lobby.net !== att.net || room.lobby.entry.gw !== entry.gw)) await this.unlist(room);
        room.lobby = entry ? { net: att.net ?? "local", entry } : undefined;
        await this.ctx.storage.put("room", room);
        await this.list(room);
        return;
      }
      case "admit": {
        // (an answer names the request it answers: without a number it matched the first
        // newcomer that had not asked yet)
        if (!att.open || typeof msg.req !== "number") return;
        const joiner = this.ctx
          .getWebSockets("join")
          .find((j) => (j.deserializeAttachment() as Attachment)?.req === msg.req);
        if (!joiner) return; // gave up meanwhile
        // a wrong password: counted against the one who gave it (see `WRONG_PER_WINDOW`)
        const ja = joiner.deserializeAttachment() as Attachment;
        if (msg.result !== "accept" && msg.kind === "wrong_password" && ja.who) {
          const [shard, key] = ja.who.split(":");
          if (Number(shard) < SHARDS && key) await this.env.LIMITER.get(this.env.LIMITER.idFromName(`attempts-${shard}`)).wrong(key, ja.code);
        }
        if (msg.result === "accept") {
          const welcome = msg.welcome as { sealed?: unknown } | null | undefined;
          this.send(joiner, { t: "welcome", sealed: String(welcome?.sealed ?? "") });
          this.finish(joiner, 1000, "welcome");
        } else {
          this.fail(joiner, reason(String(msg.kind ?? "bad_request")), String(msg.message ?? "들어갈 수 없어요.").slice(0, 200));
        }
        return;
      }
      case "rekey": {
        // a member was put out: every member has the key (to take the code over when the
        // host leaves), and the one put out must not keep that power over the code
        if (!att.open || !room) return;
        room.prevKey = room.hostKey;
        room.prevUntil = Date.now() + PREV_KEY_MS;
        room.hostKey = randomKey();
        await this.ctx.storage.put("room", room);
        this.send(ws, { t: "rekeyed", host_key: room.hostKey });
        return;
      }
      case "close": {
        if (!att.open) return;
        await this.forget(room);
        this.finish(ws, 1000, "closed");
        return;
      }
      default:
        return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    }
  }

  private async onJoin(ws: WebSocket, att: Attachment, msg: Record<string, unknown>) {
    if (msg.t !== "join" || att.req !== undefined) return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    const room = await this.room();
    const refusal = this.joinRefusal(room);
    if (refusal) return this.fail(ws, refusal[0], refusal[1]);
    const host = this.hosts()[0];
    // a one-time public key and a sealed request, in hex, of sensible size: nothing else is passed on
    const shaped = typeof msg.eph === "string" && /^[0-9a-f]{64}$/.test(msg.eph) && typeof msg.sealed === "string" && msg.sealed.length <= 8192 && HEX.test(msg.sealed);
    if (!shaped) return this.fail(ws, "bad_request", "잘못된 요청이에요.");
    const req = crypto.getRandomValues(new Uint32Array(1))[0];
    ws.serializeAttachment({ ...att, req } satisfies Attachment);
    // pass on only the sealed request; the host opens it and answers with `admit`
    this.send(host, { t: "join_request", req, eph: msg.eph, pw: msg.pw === true, sealed: msg.sealed });
  }

  async webSocketClose(ws: WebSocket) {
    const att = ws.deserializeAttachment() as Attachment;
    const wasHost = att?.role === "host" && att.open === true;
    // answer the close: without it the connection never finishes closing, the other side
    // gives up on it, and it is counted as an error
    try {
      if (att) ws.serializeAttachment({ ...att, open: false } satisfies Attachment);
      ws.close(1000, "bye");
    } catch {
      /* gone already (a connection that was cut) */
    }
    // the host vanished without turning the code off: keep the code for a while (the next
    // host takes it over), but off the nearby list until then: nobody could get in meanwhile.
    // A takeover lists it again (host_open keeps the room's lobby entry).
    if (wasHost) await this.hostLeft(ws);
    // (a host connection that never opened a room has not touched the storage, and its
    // closing does not either)
  }

  /** The host's connection `ws` is over, and no other holds the code: see `webSocketClose`. */
  /** Closes hosts not heard from for `stale` ms; whether any was. */
  private dropStale(stale: number): boolean {
    const now = Date.now();
    let dropped = false;
    for (const ws of this.hosts()) {
      const att = ws.deserializeAttachment() as Attachment;
      const seen = this.ctx.getWebSocketAutoResponseTimestamp(ws)?.getTime() ?? att.at ?? 0;
      if (now - seen > stale) {
        dropped = true;
        ws.serializeAttachment({ ...att, open: false } satisfies Attachment);
        try {
          ws.close(1001, "stale");
        } catch {
          /* already closed */
        }
      }
    }
    return dropped;
  }

  private async hostLeft(ws: WebSocket | null) {
    if (this.hosts().filter((h) => h !== ws).length > 0) return;
    await this.ctx.storage.setAlarm(Date.now() + GRACE_MS);
    const room = await this.ctx.storage.get<Stored>("room");
    if (room) await this.unlist(room);
  }

  async webSocketError(ws: WebSocket) {
    await this.webSocketClose(ws);
  }

  async alarm() {
    // a host whose connection never closed but who stopped answering (power cut, network
    // gone): without this its room, and its code, would stay here for good
    const now = Date.now();
    this.dropStale(Number(this.env.HOST_STALE_MS) || HOST_STALE_MS);
    if (this.hosts().length > 0) {
      await this.ctx.storage.setAlarm(now + (Number(this.env.HOST_CHECK_MS) || HOST_CHECK_MS));
      return;
    }
    // nobody holds the code (or took it back in time): forget the room
    await this.forget(await this.ctx.storage.get<Stored>("room"));
  }

  /** Puts (or refreshes) the room on its network's nearby list. */
  private async list(room: Stored) {
    const at = parseNet(room.lobby?.net);
    if (!room.lobby || !at) return;
    await this.env.LOBBY.get(this.env.LOBBY.idFromName(`nearby-${at.shard}`)).put({
      code: room.code,
      tag: at.tag,
      ...room.lobby.entry,
      members: room.members,
      max_peers: room.maxPeers,
    });
  }

  private async unlist(room: Stored) {
    const at = parseNet(room.lobby?.net);
    if (at) await this.env.LOBBY.get(this.env.LOBBY.idFromName(`nearby-${at.shard}`)).drop(room.code, at.tag, room.lobby?.entry.gw ?? null);
  }
}

function clampMembers(n: unknown): number {
  const v = Math.round(Number(n) || 1);
  return Math.min(MAX_ROOM, Math.max(1, v));
}

function clampSize(n: unknown): number {
  const v = Math.round(Number(n) || 4);
  return Math.min(MAX_ROOM, Math.max(2, v));
}
