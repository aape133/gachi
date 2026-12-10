// Room codes and keys: made, cleaned up, shown.


const ALPHABET = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";

const CODE_LEN = 6;

/** "k7m-q2x" → "K7MQ2X", or null if it is not a valid code. */
export function normalizeCode(raw: string | null): string | null {
  if (!raw) return null;
  const c = raw.toUpperCase().replace(/[^A-Z0-9]/g, "");
  if (c.length !== CODE_LEN) return null;
  for (const ch of c) if (!ALPHABET.includes(ch)) return null;
  return c;
}

export function randomCode(): string {
  // every letter equally likely: bytes past the last whole multiple of the alphabet are
  // drawn again (256 % 31 = 8: the first 8 letters came up 9 times in 256, the rest 8)
  const fair = 256 - (256 % ALPHABET.length);
  let out = "";
  while (out.length < CODE_LEN) {
    for (const b of crypto.getRandomValues(new Uint8Array(CODE_LEN * 2))) {
      if (b < fair && out.length < CODE_LEN) out += ALPHABET[b % ALPHABET.length];
    }
  }
  return out;
}

/** `decodeURIComponent` that gives null for a broken escape (it throws: a 500 otherwise). */
export function decodePath(raw: string): string | null {
  try {
    return decodeURIComponent(raw);
  } catch {
    return null;
  }
}

export function randomKey(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
}

export function displayCode(c: string): string {
  return `${c.slice(0, 3)}-${c.slice(3)}`;
}
