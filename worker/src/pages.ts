// The two pages the Worker itself writes: the invite page and "not found".

import { decodePath, displayCode, normalizeCode } from "./codes";
import { HSTS } from "./replies";

/** The invite page's words, in the languages the app speaks (as its language files say them). */
const INVITE = {
  ko: {
    title: "gachi 합주 초대",
    invited: "합주에 초대받았어요",
    open: "gachi 앱에서 열기",
    help: "앱이 열리지 않으면 gachi를 설치한 뒤<br>‘참여하기’에서 위 코드를 입력하세요.",
    bad: "초대 링크가 올바르지 않아요.",
  },
  en: {
    title: "gachi jam invite",
    invited: "You're invited to a jam",
    open: "Open in gachi",
    help: "If the app doesn't open, install gachi,<br>then enter this code under ‘Join’.",
    bad: "This invite link isn't valid.",
  },
  ja: {
    title: "gachi セッションへの招待",
    invited: "セッションに招待されました",
    open: "gachiアプリで開く",
    help: "アプリが開かない場合は、gachiをインストールしてから<br>「参加する」で上のコードを入力してください。",
    bad: "招待リンクが正しくありません。",
  },
};

/** The invite page's one script: opens the app. */
const OPEN_APP = "setTimeout(function () { location.href = document.getElementById('open').href; }, 300);";

/** …and its hash, by which the page's policy lets it, and no other script, run (change one,
 *  change both: a test compares them). */
const OPEN_APP_HASH = "sha256-pZVEkosqcg933IXXnJGZ7bNl56pB9iRxKVl3SMVj/s4=";

type InviteLang = keyof typeof INVITE;

/** The first language in the browser's list that the page has ("ko-KR,ko;q=0.9,en;q=0.8"
 *  → ko), else English. */
function inviteLang(accept: string | null): InviteLang {
  const wanted = (accept ?? "")
    .split(",")
    .map((part) => {
      const [tag, ...params] = part.trim().toLowerCase().split(";");
      const q = Number(params.find((p) => p.trim().startsWith("q="))?.trim().slice(2) ?? 1);
      return { lang: tag.split("-")[0], q: Number.isFinite(q) ? q : 0 };
    })
    .filter((w) => w.q > 0)
    .sort((a, b) => b.q - a.q);
  return (wanted.find((w) => w.lang in INVITE)?.lang as InviteLang) ?? "en";
}

export function invitePage(raw: string, accept: string | null): Response {
  const code = normalizeCode(decodePath(raw));
  const lang = inviteLang(accept);
  const t = INVITE[lang];
  const headers = {
    "content-type": "text/html; charset=utf-8",
    "content-language": lang,
    // (one address, a page in the reader's language: a cache keeps them apart)
    vary: "Accept-Language",
    // the page runs its own line and loads nothing but the site's icon; no other site
    // may frame it (it opens the app) or learn the code from a referrer
    "content-security-policy": `default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; script-src '${OPEN_APP_HASH}'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`,
    "x-frame-options": "DENY",
    "x-content-type-options": "nosniff",
    "strict-transport-security": HSTS,
    "referrer-policy": "no-referrer",
    "cache-control": "no-store",
  };
  // (the words are ours; the code is only code-alphabet characters)
  const fill = (page: string) =>
    page.replaceAll("{LANG}", lang).replace(/\{(TITLE|INVITED|OPEN|HELP|BAD)\}/g, (_, k: string) => t[k.toLowerCase() as keyof typeof t]);
  if (!code) {
    return new Response(fill(PAGE_NOT_FOUND), { status: 404, headers });
  }
  return new Response(fill(PAGE).replaceAll("{CODE}", displayCode(code)), { headers });
}

// (single quotes: it also goes inside style="…" attributes, where a double quote would end it)
const FONTS = `system-ui, -apple-system, 'Segoe UI', 'Malgun Gothic', 'Yu Gothic UI', Meiryo, sans-serif`;

/** The logo as on the site: three faders, dark on a light tile (these pages are dark). */
const LOGO = `<svg viewBox="0 0 48 48" width="40" height="40" aria-hidden="true" style="display:block;margin:0 auto 22px"><rect width="48" height="48" rx="13.09" fill="#e9eaeb"/><g fill="none" stroke="#0b0c0d" stroke-width="4.4" stroke-linecap="round"><path d="M12.5 11.5V36.5M35.5 11.5V36.5" stroke-opacity=".28"/><g fill="#0b0c0d" stroke="#e9eaeb" stroke-width="1.8"><circle cx="12.5" cy="27.5" r="6"/><circle cx="24" cy="16" r="6"/><circle cx="35.5" cy="21.5" r="6"/></g><path d="M12.5 27.5V36.5M24 16V36.5M35.5 21.5V36.5"/></g></svg>`;

const NOT_FOUND = {
  ko: ["페이지를 찾을 수 없어요", "gachi 첫 화면으로"],
  en: ["This page doesn't exist", "To gachi's front page"],
  ja: ["ページが見つかりません", "gachiのトップへ"],
};

/** An address that is nothing here: a page that says so and leads home. */
export function notFound(accept: string | null): Response {
  const lang = inviteLang(accept);
  const [text, home] = NOT_FOUND[lang];
  const page = `<!doctype html><html lang="${lang}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex"><title>gachi</title><link rel="icon" href="/favicon.svg" type="image/svg+xml">
<body style="font-family:${FONTS};background:#0b0c0d;color:#e9eaeb;display:grid;place-items:center;height:100vh;margin:0;text-align:center">
<main>${LOGO}<p style="font-size:18px;font-weight:600;margin:0 0 16px">${text}</p><a href="${lang === "ko" ? "/" : `/${lang}/`}" style="color:#e9eaeb">${home}</a></main></body></html>`;
  return new Response(page, {
    status: 404,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-language": lang,
      vary: "Accept-Language",
      "content-security-policy": "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
      "x-content-type-options": "nosniff",
      "strict-transport-security": HSTS,
      "cache-control": "no-store",
    },
  });
}

const PAGE_NOT_FOUND = `<!doctype html><html lang="{LANG}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex"><title>gachi</title><link rel="icon" href="/favicon.svg" type="image/svg+xml">
<body style="font-family:${FONTS};background:#0b0c0d;color:#e9eaeb;display:grid;place-items:center;height:100vh;margin:0;text-align:center">
<main>${LOGO}<p>{BAD}</p></main></body></html>`;

const PAGE = `<!doctype html>
<html lang="{LANG}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{TITLE}</title>
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<style>
  :root { color-scheme: dark; }
  body { margin: 0; min-height: 100vh; display: grid; place-items: center; background: #0b0c0d; color: #e9eaeb;
         font-family: ${FONTS}; }
  main { text-align: center; padding: 32px 20px; max-width: 360px; }
  h1 { font-size: 18px; font-weight: 600; margin: 0 0 18px; }
  .code { font: 700 40px ${FONTS}; font-variant-numeric: tabular-nums; letter-spacing: .1em; margin: 6px 0 22px; }
  a.btn { display: inline-block; padding: 12px 22px; border-radius: 6px; background: #e9eaeb; color: #0b0c0d;
          font-weight: 700; text-decoration: none; }
  p { color: #909192; font-size: 14px; line-height: 1.6; margin-top: 22px; }
</style>
</head>
<body>
<main>
  ${LOGO}
  <h1>{INVITED}</h1>
  <div class="code">{CODE}</div>
  <a class="btn" id="open" href="gachi://join/{CODE}">{OPEN}</a>
  <p>{HELP}</p>
</main>
<script>${OPEN_APP}</script>
</body>
</html>
`;
