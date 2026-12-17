// What every page of the site shares: the head, the bar at the top, the foot, and the small
// drawings made here (icons, the QR code, the level-meter columns, sound waves).

export const LANGS = [
  { lang: 'ko', base: '/', name: '한국어' },
  { lang: 'en', base: '/en/', name: 'English' },
  { lang: 'ja', base: '/ja/', name: '日本語' },
];
export const SITE = 'https://gachi.band';
export const REPO = 'https://github.com/aape133/gachi';
export const LATEST = `${REPO}/releases/latest`;

// the two grounds (style.css has them too: --ground), for the browser's own bar
export const GROUND = { dark: '#090d0a', light: '#f5f7f0' };

export const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

const line = (d) => `<svg class="ic" viewBox="0 0 24 24" aria-hidden="true">${d}</svg>`;
export const icon = {
  down: line('<path d="M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 19.5h14"/>'),
  arrow: line('<path d="M5 12h14m0 0-5.5-5.5M19 12l-5.5 5.5"/>'),
  book: line('<path d="M12 6.5C10 5 7.5 4.5 4 4.5v13c3.5 0 6 .5 8 2 2-1.5 4.5-2 8-2v-13c-3.5 0-6 .5-8 2Zm0 0v13"/>'),
  send: line('<path d="M12 15V4m0 0L8 8m4-4 4 4M5 12.5V18a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-5.5"/>'),
  sun: '<svg class="ic sun" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2.5v2m0 15v2M5.3 5.3l1.4 1.4m10.6 10.6 1.4 1.4M2.5 12h2m15 0h2M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/></svg>',
  moon: '<svg class="ic moon" viewBox="0 0 24 24" aria-hidden="true"><path d="M20 14.5A8.3 8.3 0 0 1 9.5 4a8.3 8.3 0 1 0 10.5 10.5Z"/></svg>',
  globe: line('<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.5c3 3 3 14 0 17M12 3.5c-3 3-3 14 0 17"/>'),
  pause: '<svg class="ic pause" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6.5v11M15 6.5v11"/></svg>',
  play: '<svg class="ic play" viewBox="0 0 24 24" aria-hidden="true"><path d="M8.5 6.5v11l9-5.5Z"/></svg>',
  github: '<svg class="ic fill" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2.2a9.8 9.8 0 0 0-3.1 19.1c.5.1.7-.2.7-.5v-1.7c-2.7.6-3.3-1.3-3.3-1.3-.4-1.1-1.1-1.4-1.1-1.4-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.3 1.1 2.9.8.1-.6.3-1.1.6-1.3-2.2-.2-4.5-1.1-4.5-4.8 0-1.1.4-1.9 1-2.6-.1-.3-.4-1.3.1-2.6 0 0 .8-.3 2.7 1a9.3 9.3 0 0 1 4.9 0c1.9-1.3 2.7-1 2.7-1 .5 1.3.2 2.3.1 2.6.6.7 1 1.5 1 2.6 0 3.7-2.3 4.6-4.5 4.8.4.3.7.9.7 1.8v2.7c0 .3.2.6.7.5A9.8 9.8 0 0 0 12 2.2Z"/></svg>',
  check: line('<path d="m5.5 12.5 4.3 4.3 8.7-9.3"/>'),
  plus: line('<path d="M12 5.5v13M5.5 12h13"/>'),
};

export const mark = '<svg class="mark" viewBox="0 0 48 48" aria-hidden="true"><rect width="48" height="48" rx="13.09"/><path class="t" d="M12.5 11.5V36.5M35.5 11.5V36.5"/><circle cx="12.5" cy="27.5" r="6"/><circle cx="24" cy="16" r="6"/><circle cx="35.5" cy="21.5" r="6"/><path d="M12.5 27.5V36.5M24 16V36.5M35.5 21.5V36.5"/></svg>';

/** The address of a page ('' the front page, 'docs/' the documentation) in a language. */
export const at = (base, page) => base + page;

/** The head and the open body of a page. `page` is '' or 'docs/'. */
export function head(t, { page, title, description, extra = '' }) {
  const url = SITE + at(t.base, page);
  const alternates = LANGS.map((l) => `<link rel="alternate" hreflang="${l.lang}" href="${SITE}${at(l.base, page)}">`).join('\n');
  // (the Korean pages are the ones at the top: a first visit may belong on another)
  const move = t.lang !== 'ko' ? '' : `<script>
  // A first visit from a browser in another language goes to that language's page.
  // A language picked in the menu wins; search engines stay here.
  (function () {
    if (/bot|crawl|spider|slurp|yeti|daum|lighthouse/i.test(navigator.userAgent)) return;
    var pick = null;
    try { pick = localStorage.getItem('lang'); } catch (e) {}
    var l = String(pick || (navigator.languages && navigator.languages[0]) || navigator.language || 'ko').toLowerCase();
    var to = /^ja/.test(l) ? '/ja/' : /^ko/.test(l) ? '' : '/en/';
    if (to) location.replace(to + '${page}' + location.hash);
  })();
</script>
`;
  return `<!doctype html>
<html lang="${t.lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>${esc(title)}</title>
<meta name="description" content="${esc(description)}">
${move}<meta name="color-scheme" content="dark light">
<meta name="theme-color" content="${GROUND.dark}" media="(prefers-color-scheme: dark)">
<meta name="theme-color" content="${GROUND.light}" media="(prefers-color-scheme: light)">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="canonical" href="${url}">
${alternates}
<link rel="alternate" hreflang="x-default" href="${SITE}${at('/', page)}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="gachi">
<meta property="og:locale" content="${t.locale}">
<meta property="og:title" content="${esc(title)}">
<meta property="og:description" content="${esc(description)}">
<meta property="og:image" content="${SITE}${t.og}">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:url" content="${url}">
<meta name="twitter:card" content="summary_large_image">
<script>
  // Before the page paints: the light/dark switch's choice (else the system's), and the text
  // kept back until the font for it is here, not shown piece by piece as the font's parts
  // arrive (main.js shows it; 3 s at most; no script: shown at once).
  (function () {
    var d = document.documentElement;
    try {
      var t = localStorage.getItem('site-theme'); if (t === 'light' || t === 'dark') d.dataset.theme = t;
      if (localStorage.getItem('site-motion') === 'off') d.dataset.motion = 'off';
    } catch (e) {}
    if (!document.fonts || !document.fonts.load) return;
    d.classList.add('fonts-wait');
    setTimeout(function () { d.classList.remove('fonts-wait'); }, 3000);
  })();
</script>
${extra}<link rel="stylesheet" href="/fonts/pretendard.css">
<link rel="stylesheet" href="/style.css">
<script src="/main.js" defer></script>
</head>
`;
}

/** The bar at the top. On the front page the links move within the page. */
export function nav(t, page) {
  const front = page === '';
  const here = (p) => (front ? p : t.base + p);
  return `<a class="skip" href="#main">${t.skip}</a>
<header class="nav"${front ? ' data-over="hero"' : ''}>
  <a class="brand" href="${t.base}" aria-label="${esc(t.home)}">${mark}<span>gachi</span></a>
  <nav class="nav-links" aria-label="${esc(t.navLabel)}">
    <a class="wide" href="${here('#features')}">${t.navFeatures}</a>
    <a class="wide" href="${here('#start')}">${t.navStart}</a>
    <a href="${t.base}docs/"${front ? '' : ' aria-current="page"'}>${t.navDocs}</a>
  </nav>
  <div class="nav-tools">
    <a class="tool wide" href="${REPO}" aria-label="GitHub" title="GitHub">${icon.github}</a>
    <button class="tool" type="button" data-act="theme" aria-label="${esc(t.theme)}" title="${esc(t.theme)}">${icon.sun}${icon.moon}</button>
    <details class="lang">
      <summary class="tool" aria-label="${esc(t.language)}" title="${esc(t.language)}">${icon.globe}</summary>
      <ul>
${LANGS.map((l) => `        <li><a href="${at(l.base, page)}" hreflang="${l.lang}" lang="${l.lang}" data-lang="${l.lang}"${l.lang === t.lang ? ' aria-current="page"' : ''}>${l.name}${l.lang === t.lang ? icon.check : ''}</a></li>`).join('\n')}
      </ul>
    </details>
    <a class="btn small" data-dl="app" data-for="pc" href="${LATEST}">${t.download}</a>
  </div>
</header>
`;
}

/** The buttons that fetch the app; on a phone, the one that sends the page on to a PC. */
export function getApp(t, second) {
  return `<div class="actions" data-for="pc">
        <a class="btn main" data-dl="app" href="${LATEST}">${icon.down}${t.downloadWin}</a>
        ${second}
      </div>
      <div class="actions" data-for="phone" hidden>
        <button class="btn main" type="button" data-act="send" data-done="${esc(t.sent)}">${icon.send}<span>${t.send}</span></button>
        ${second}
      </div>`;
}

/** The foot of every page: the last call, the links, and what has to be said. */
export function foot(t) {
  const col = (name, links) => `<div><h3>${name}</h3><ul>${links.map(([text, href, attr = '']) => `<li><a href="${href}"${attr}>${text}</a></li>`).join('')}</ul></div>`;
  return `<footer class="foot">
  <div class="wrap foot-top">
    <div class="foot-call">
      <h2>${t.endTitle}</h2>
      <p>${t.endText}</p>
      ${getApp(t, `<a class="btn glass" href="${t.base}docs/">${t.openDocs}</a>`)}
    </div>
    <nav class="foot-links" aria-label="${esc(t.footDocs)}">
      ${col(t.footApp, [[t.downloadWin, LATEST, ' data-dl="app"'], [t.vst, LATEST, ' data-dl="vst"'], [t.releases, `${REPO}/releases`]])}
      ${col(t.footDocs, [[t.navDocs, `${t.base}docs/`], [t.navStart, `${t.base}docs/#start`], [t.privacy, `${t.base}docs/#privacy`]])}
      ${col(t.footProject, [['GitHub', REPO], [t.license, `${REPO}/blob/main/LICENSE`], [t.thirdParty, `${REPO}/blob/main/THIRD-PARTY-LICENSES.md`]])}
    </nav>
  </div>
  <div class="wrap foot-fine">
    <div class="fine">
      <p>${t.disclaimer}</p>
      <p>${t.sample}</p>
    </div>
    <div class="marks">
      <div>
        <img src="/img/asio-compatible-white.svg" alt="ASIO Compatible" width="66" height="42" loading="lazy">
        <img src="/img/vst-compatible-negative.svg" alt="VST Compatible" width="66" height="42" loading="lazy">
      </div>
      <p lang="en">ASIO® is a registered trademark of Steinberg Media Technologies GmbH.<br>VST® is a registered trademark of Steinberg Media Technologies GmbH.</p>
    </div>
  </div>
  <div class="band" aria-hidden="true">${band()}</div>
</footer>
`;
}

// a made-up number between 0 and 1, the same each time for the same `n` (the pages are
// compared with what is made here: nothing may differ from one run to the next)
const some = (n) => { const x = Math.sin(n * 127.1 + 311.7) * 43758.5453; return x - Math.floor(x); };
const f2 = (n) => String(Math.round(n * 100) / 100);

/** The hero's ground: columns like those of a level meter, each the same light pushed up by
 * its own amount. Lower in the middle, where the words are. */
export function columns(n = 28) {
  let out = '';
  for (let i = 0; i < n; i++) {
    const side = Math.abs((i + 0.5) / n - 0.5) * 2; // 0 in the middle, 1 at the edges
    const up = 3 + 23 * side ** 1.6 + 11 * some(i + 1);
    out += `<i style="--u:${f2(up)};--m:${f2(2.5 + 5 * some(i + 40))};--t:${f2(3.4 + 3 * some(i + 80))}s;--d:-${f2(6 * some(i + 120))}s"></i>`;
  }
  return out;
}

// the app's own colours for the people in a room
export const PEOPLE = ['#3f78d8', '#d8504f', '#2e9e6b', '#e08a1e', '#8a62cf', '#c9a91b', '#26a394', '#cf5f86'];

/** The foot's bottom edge: a band playing, each person's level in their own colour. */
function band(per = 6) {
  let out = '';
  PEOPLE.forEach((c, p) => {
    for (let i = 0; i < per; i++) {
      const n = p * per + i;
      out += `<i style="--c:${c};--a:${f2(0.16 + 0.22 * some(n + 7))};--b:${f2(0.5 + 0.48 * some(n + 70))};--t:${f2(0.7 + 0.9 * some(n + 130))}s;--d:-${f2(2 * some(n + 190))}s"></i>`;
    }
  });
  return out;
}

/** A sound wave drawn as bars, `n` of them in a box of 2n×24. */
export function wave(seed, n = 64) {
  let d = '';
  for (let i = 0; i < n; i++) {
    const env = 0.35 + 0.65 * Math.abs(Math.sin(i * 0.19 + seed) * Math.cos(i * 0.053 + seed * 2));
    const h = Math.max(1.2, 11 * env * (0.35 + 0.65 * some(seed * 100 + i)));
    d += `M${i * 2 + 1} ${f2(12 - h)}V${f2(12 + h)}`;
  }
  return `<svg class="wave" viewBox="0 0 ${n * 2} 24" preserveAspectRatio="none" aria-hidden="true"><path d="${d}"/></svg>`;
}

// a real QR code (it says https://gachi.band), as rows of dark and light squares
const QR = ['1111111011011000101111111', '1000001011101000001000001', '1011101001100101001011101', '1011101011011000001011101', '1011101000111111101011101', '1000001001110010001000001', '1111111010101010101111111', '0000000011001110000000000', '1011011100000110101001011', '1100010100000000100100010', '0000101101010010010100000', '0110010000011111110001100', '1110001010100001011010111', '0110110110110101111110001', '0110101100101010100010110', '1010110000001100110110001', '0001011110010001111111111', '0000000010001100100010101', '1111111010011000101010111', '1000001010101000100010011', '1011101001011100111111000', '1011101011101110011011111', '1011101010011100111010110', '1000001000100000001010100', '1111111010101010001111111'];
export function qr() {
  let d = '';
  QR.forEach((row, y) => { for (const m of row.matchAll(/1+/g)) d += `M${m.index} ${y}h${m[0].length}v1h-${m[0].length}z`; });
  return `<svg class="qr" viewBox="-2 -2 29 29" role="img" aria-label="QR"><path d="${d}"/></svg>`;
}
