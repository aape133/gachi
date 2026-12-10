/**
 * gachi connection server (Cloudflare Worker + Durable Objects).
 *
 * It only introduces people. Audio, chat and member lists never come here, and join
 * requests and answers pass through sealed between newcomer and host (it cannot read them,
 * and never sees a room password).
 *
 *   /ws/host              the host opens a new code, or reopens / takes over one (?code=…)
 *   /ws/join/{code}       a newcomer asks to join; the host decides; the newcomer leaves
 *   /ws/nearby?lan=…      open rooms on the caller's network (same public address + subnet)
 *   /j/{code}             invite page (opens the app with gachi://join/{code})
 *   /health               "ok"
 *
 * Nothing kept here says who connected. An address is used only while its request is being
 * handled: attempts are counted in memory, and "the same network" is kept as a short tag
 * that about a thousand addresses share (see `whereOf`). The objects that hold these are a
 * fixed set of shards, not one per address, so they do not pile up either.
 *
 * One `Jam` Durable Object per code (a room) holds the host's WebSocket (hibernating, so an idle
 * room costs nothing), the code's `host_key`, and the room size. When the host turns the
 * code off, the room is forgotten. If the host's connection drops, the code is kept for
 * 30 s so the host (or the next host, who has the key) can take it back. A host that
 * vanished without its connection closing is noticed by its missing keepalives, within the
 * hour, and its room is forgotten too: nothing stays here that nobody holds.
 *
 * "Forgotten" means the object's storage is empty again, alarm included (`forget`): an
 * object with anything left in it, even an empty table or a pending alarm, stays on the
 * account's list of objects. For the same reason the storage is first touched when a host
 * opens the room (`host_open`), and by nothing before that: not by a newcomer asking for a
 * code nobody holds, not by a host connection that never opens, not by picking a new code.
 *
 * Message shapes: see `crates/proto/src/signal.rs` (`ToWorker` / `FromWorker`).
 */
import type { Env } from "./env";
import { decodePath, normalizeCode, randomCode } from "./codes";
import { refuse, sayOnce } from "./replies";
import { cleanGw, cleanLan, whereOf } from "./network";
import { invitePage, notFound } from "./pages";

export { Jam } from "./jam";
export { Local } from "./local";
export { Counts } from "./counts";
export type { Env } from "./env";
export { normalizeCode } from "./codes";
export { cleanGw, cleanLan, networkOf, whereOf } from "./network";

/** join/open attempts per IP per minute (codes are short: no guessing sprees). Room for a
 *  full room joining from one network at once, with some second tries (password, a dropped
 *  connection); trying every code from one address would still take ~40 years */
const ATTEMPTS_PER_MIN = 40;

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    if (url.pathname === "/health") return new Response("ok");

    const invite = url.pathname.match(/^\/j\/([^/]+)\/?$/);
    if (invite) return invitePage(invite[1], req.headers.get("Accept-Language"));

    const isHost = url.pathname === "/ws/host";
    const join = url.pathname.match(/^\/ws\/join\/([^/]+)$/);
    const nearby = url.pathname === "/ws/nearby";
    if (!isHost && !join && !nearby) return notFound(req.headers.get("Accept-Language"));
    if (req.headers.get("Upgrade") !== "websocket") return new Response("expected a WebSocket", { status: 426 });
    // the app sends no Origin; a browser always does: no web page may use the server (it
    // would spend its visitors' attempts and the server's calls)
    const origin = req.headers.get("Origin");
    if (origin !== null && origin !== "https://gachi.band") return new Response("forbidden", { status: 403 });

    // Anything that goes wrong on the way to a room (a Durable Object overloaded, the plan's
    // calls for the day used up, a deploy in between) is answered like any refusal: "try
    // again shortly", in the app's own words. Left to itself it was a bare 500, which the
    // app can only show as "no answer from the server".
    try {
      return await introduce(req, env, url, join, nearby);
    } catch (e) {
      console.error("introduce failed:", e instanceof Error ? e.message : String(e));
      return refuse("rate_limited", "잠시 후 다시 해 주세요.");
    }
  },
};

/** The WebSocket paths: nearby rooms, a newcomer asking to join, a host opening a code. */
async function introduce(req: Request, env: Env, url: URL, join: RegExpMatchArray | null, nearby: boolean): Promise<Response> {
  // the caller's address, as far as it goes: a shard, a tag, a key (see `whereOf`)
  const at = await whereOf(req.headers.get("CF-Connecting-IP") ?? "local");
  if (nearby) {
    // one Durable Object call per lookup (the lobby counts the attempts itself): the free
    // plan allows 100,000 calls a day in all
    const lan = cleanLan(url.searchParams.get("lan"));
    const gw = cleanGw(url.searchParams.get("gw"));
    const rooms = await env.LOBBY.get(env.LOBBY.idFromName(`nearby-${at.shard}`)).list(at.tag, gw, lan, at.key);
    if (rooms === null) return refuse("rate_limited", "잠시 후 다시 해 주세요.");
    return sayOnce({ t: "nearby", rooms }, 1000, "done");
  }

  // brute-force guard: codes are short, so limit attempts per IP; and a caller that gave
  // this room's password wrong too often is not let through to it (same call)
  const limiter = env.LIMITER.get(env.LIMITER.idFromName(`attempts-${at.shard}`));
  const joinCode = join ? normalizeCode(decodePath(join[1])) : null;
  const verdict = await limiter.attempt(at.key, Number(env.ATTEMPTS_PER_MIN) || ATTEMPTS_PER_MIN, joinCode);
  if (verdict === "limited") return refuse("rate_limited", "시도가 너무 많아요. 잠시 후 다시 해 주세요.");
  if (verdict === "locked") return refuse("rate_limited", "비밀번호가 여러 번 틀렸어요. 10분 뒤에 다시 해 주세요.");

  if (join) {
    if (!joinCode) return refuse("not_found", "방을 찾을 수 없어요. 코드를 다시 확인해 주세요.");
    return await env.ROOMS.get(env.ROOMS.idFromName(joinCode)).fetch(withCode(req, joinCode, "join", at.net, `${at.shard}:${at.key}`));
  }

  // host: reopen/take over a given code, or find a free one
  const wanted = url.searchParams.get("code");
  if (wanted) {
    const code = normalizeCode(wanted);
    if (!code) return refuse("bad_request", "코드 형식이 맞지 않아요.");
    return await env.ROOMS.get(env.ROOMS.idFromName(code)).fetch(withCode(req, code, "host", at.net));
  }
  // a new code: picked at random, without asking whether a room has it. Asking would
  // read that object's storage, and leave it behind if the host then never opens (among
  // 887 million codes a clash takes luck; `host_open` refuses it and the app asks again)
  const code = randomCode();
  return await env.ROOMS.get(env.ROOMS.idFromName(code)).fetch(withCode(req, code, "host", at.net));
}

/** `who`: for a newcomer, its attempt shard and key (see `whereOf`), so that the room can
 *  report a wrong password against it (`Counts.wrong`). Never the address itself. */
function withCode(req: Request, code: string, role: "host" | "join", net: string, who = ""): Request {
  const r = new Request(req);
  r.headers.set("x-gachi-code", code);
  r.headers.set("x-gachi-role", role);
  r.headers.set("x-gachi-net", net);
  r.headers.delete("x-gachi-who");
  if (who) r.headers.set("x-gachi-who", who);
  // (the room never learns the address itself)
  r.headers.delete("CF-Connecting-IP");
  return r;
}
