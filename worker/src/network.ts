// "The same network", without keeping anyone's address: shards and tags.


/** The objects that count attempts and list nearby rooms: this many of each, whoever comes. */
export const SHARDS = 64;

/**
 * What is kept of where a connection comes from. Its network (see `networkOf`) is hashed
 * and cut down to 22 bits: 6 pick one of the `SHARDS` objects, 16 are the tag stored with a
 * listed room. About a thousand IPv4 addresses share each pair, so what is stored does not
 * say which one it was (a longer tag would; a shorter one would show strangers each other's
 * rooms: that is what the router value is for, see `cleanGw`).
 *
 * `key` tells one caller from another while attempts are counted: an IPv4 address, or an
 * IPv6 /64 (one home has all of its /64 to pick addresses from: counted per address, it
 * would never run out of attempts). It is only ever held in memory, for a minute.
 */
export async function whereOf(ip: string): Promise<{ shard: number; tag: string; net: string; key: string }> {
  const hex = async (text: string) =>
    Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text))), (b) => b.toString(16).padStart(2, "0")).join("");
  const n = await hex("gachi network v1 " + networkOf(ip));
  const bits = parseInt(n.slice(0, 6), 16); // 24 bits, of which 22 are used
  const shard = bits >> 18;
  const tag = ((bits >> 2) & 0xffff).toString(16).padStart(4, "0");
  return { shard, tag, net: `${shard}.${tag}`, key: (await hex("gachi attempt v1 " + networkOf(ip))).slice(0, 16) };
}

/** "17.a3f0" (see `whereOf`) back into its parts; null for anything else (an older room's). */
export function parseNet(net: string | undefined): { shard: number; tag: string } | null {
  const m = /^(\d{1,2})\.([0-9a-f]{4})$/.exec(net ?? "");
  return m && Number(m[1]) < SHARDS ? { shard: Number(m[1]), tag: m[2] } : null;
}

/**
 * The "network" a connection comes from: its public IPv4 address, or the /64 of an IPv6
 * address (one home gets one /64).
 */
export function networkOf(ip: string): string {
  if (!ip.includes(":")) return ip;
  const [head, tail = ""] = ip.toLowerCase().split("::");
  const h = head ? head.split(":") : [];
  const t = tail ? tail.split(":") : [];
  const groups = ip.includes("::") ? [...h, ...Array(Math.max(0, 8 - h.length - t.length)).fill("0"), ...t] : h;
  return groups.slice(0, 4).map((g) => g.replace(/^0+(?=.)/, "")).join(":") + "::/64";
}

/** "192.168.0" — only private IPv4 /24 prefixes are accepted. */
export function cleanLan(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const m = raw.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (!m) return null;
  const [a, b, c] = m.slice(1).map(Number);
  if (a > 255 || b > 255 || c > 255) return null;
  const priv = a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
  return priv ? `${a}.${b}.${c}` : null;
}

/** What devices behind one router have in common (the app's `router_key`): 32 hex digits. */
export function cleanGw(raw: unknown): string | null {
  return typeof raw === "string" && /^[0-9a-f]{32}$/.test(raw) ? raw : null;
}
