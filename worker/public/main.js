// The site's own few lines: the font, light and dark, the bar at the top, the download
// buttons, the app's views, the documentation's table of contents, and the language menu.

// ── the font comes in pieces (a piece per range of characters, loaded as the page shows
//    one): the text waits for every piece it needs and then shows at once, not a piece at
//    a time. 3 s at most, then it shows as it is. ──
const FONT = '400 1em "Pretendard Variable"'; // (one face per piece covers every weight)
const WAIT_MS = 3000;

/** Every character shown in `roots` (text, not scripts or styles), each once. */
function charsOf(roots) {
  const seen = new Set();
  for (const root of roots) {
    const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: (n) => (/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/.test(n.parentNode.nodeName) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
    });
    while (walk.nextNode()) for (const c of walk.currentNode.nodeValue) seen.add(c);
  }
  return [...seen].join('');
}

/** What a page shows before any scrolling: the bar and the headline with what is under it. Only its letters are waited for: the whole page's are several times as many pieces of
 * the font (a piece is some thirty kilobytes), and the rest of the page is not on screen
 * yet; it takes the font as its pieces come. */
const firstScreen = (doc) => [...doc.querySelectorAll('.nav, .hero-in, .doc-head')];

/** Resolves once the font pieces for the text in `roots` are here (or failed, or `WAIT_MS`). */
function fontFor(roots) {
  if (!document.fonts?.load || !roots.length) return Promise.resolve();
  const loaded = document.fonts.load(FONT, charsOf(roots)).catch(() => {});
  return Promise.race([loaded, new Promise((r) => setTimeout(r, WAIT_MS))]);
}

// (this script runs after the stylesheets, so the font's pieces are known by now)
fontFor(firstScreen(document)).then(() => {
  document.documentElement.classList.remove('fonts-wait');
  performance.mark?.('gachi-text-shown'); // (when, for a look in the browser's tools)
});

// ── light / dark: the system's, until the switch in the top bar picks one (kept in this
//    browser). The head of each page puts the kept choice on before the page paints. ──
const BG = { dark: '#090d0a', light: '#f5f7f0', hero: '#060b08' }; // (style.css: --ground, --night)
const CALM = matchMedia('(prefers-reduced-motion: reduce)');
const systemTheme = () => (matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark');
const theme = () => document.documentElement.dataset.theme || systemTheme();
function setTheme(t) {
  const put = () => { document.documentElement.dataset.theme = t; showTheme(); };
  try { localStorage.setItem('site-theme', t); } catch { /* private window: for this visit */ }
  // (the one fades into the other, where the browser can)
  if (document.startViewTransition && !CALM.matches) document.startViewTransition(put); else put();
}
/** The browser's bar in the colour at the top of the page (the hero is dark in both). */
function showTheme() {
  const c = BG[document.querySelector('.nav')?.dataset.over || theme()];
  for (const m of document.querySelectorAll('meta[name="theme-color"]')) m.content = c;
}

// ── the bar at the top is dark glass as long as the dark part of the hero is behind it ──
let asked = 0; // the frame asked for, so that many scroll events make one look
function showBar() {
  asked = 0;
  const stage = document.querySelector('.stage'), bar = document.querySelector('.nav');
  if (!stage || !bar) return;
  const over = stage.getBoundingClientRect().top > 40 ? 'hero' : '';
  if ((bar.dataset.over || '') === over) return;
  if (over) bar.dataset.over = over; else delete bar.dataset.over;
  showTheme();
}
addEventListener('scroll', () => { asked ||= requestAnimationFrame(showBar); }, { passive: true });

// ── the moving parts can be stopped (and stay so in this browser) ──
function wireMotion() {
  const b = document.querySelector('[data-act="motion"]');
  if (!b) return;
  const root = document.documentElement;
  const show = () => { b.title = root.dataset.motion === 'off' ? b.dataset.on : b.dataset.off; b.setAttribute('aria-label', b.title); };
  b.addEventListener('click', () => {
    if (root.dataset.motion === 'off') delete root.dataset.motion; else root.dataset.motion = 'off';
    try { localStorage.setItem('site-motion', root.dataset.motion || 'on'); } catch { /* private window */ }
    show();
  });
  show();
}
matchMedia('(prefers-color-scheme: light)').addEventListener('change', showTheme);

// ── the download buttons point at the latest release's files (else the release page, as
//    written in the page). Asked of GitHub once per visit; nothing else is loaded. ──
const release = fetch('https://api.github.com/repos/aape133/gachi/releases/latest', { headers: { Accept: 'application/vnd.github+json' } })
  .then((r) => (r.ok ? r.json() : null))
  .catch(() => null); // offline, or GitHub busy: the buttons keep the release page

async function showRelease() {
  const rel = await release;
  if (!rel) return;
  const file = (re) => (rel.assets || []).find((a) => re.test(a.name))?.browser_download_url;
  const href = { app: file(/_x64-setup\.exe$/), vst: file(/_vst3\.zip$/) };
  for (const a of document.querySelectorAll('[data-dl]')) if (href[a.dataset.dl]) a.href = href[a.dataset.dl];
  const v = String(rel.tag_name || '').replace(/^v/, '');
  if (/^\d+(\.\d+){1,3}$/.test(v)) for (const el of document.querySelectorAll('[data-ver]')) el.textContent = `v${v}`;
}

// ── on a phone the app cannot be used (it is for Windows): in place of the download buttons,
//    one that sends the page's address on, to be opened on the PC (the phone's own share
//    sheet; where there is none, the address is copied) ──
const PHONE = navigator.userAgentData?.mobile ?? /Android|iPhone|iPad|iPod/i.test(navigator.userAgent);
function wirePhone() {
  if (!PHONE) return;
  for (const el of document.querySelectorAll('[data-for]')) el.hidden = el.dataset.for !== 'phone';
  for (const b of document.querySelectorAll('[data-act="send"]')) {
    b.addEventListener('click', async () => {
      const url = location.origin + location.pathname;
      if (navigator.share) { try { await navigator.share({ title: document.title, url }); } catch { /* closed without sending */ } return; }
      try { await navigator.clipboard.writeText(url); } catch { return; }
      const words = b.querySelector('span'), was = words.textContent;
      if (was === b.dataset.done) return;
      words.textContent = b.dataset.done;
      setTimeout(() => { words.textContent = was; }, 2000);
    });
  }
}

// ── the app's views in the hero: tabs (a click, or the arrow keys) ──
function wireViews() {
  const tabs = [...document.querySelectorAll('.tabs [role="tab"]')];
  const pick = (tab) => {
    for (const t of tabs) {
      t.setAttribute('aria-selected', String(t === tab));
      t.tabIndex = t === tab ? 0 : -1;
      document.getElementById(t.getAttribute('aria-controls')).hidden = t !== tab;
    }
  };
  tabs.forEach((tab, i) => {
    tab.addEventListener('click', () => pick(tab));
    tab.addEventListener('keydown', (e) => {
      const to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (to === undefined) return;
      e.preventDefault();
      const next = tabs[(to + tabs.length) % tabs.length];
      pick(next);
      next.focus();
    });
  });
}

// ── the documentation's table of contents: says where the reader is; on a narrow screen it
//    is folded, and folds again once a section was picked ──
const NARROW = matchMedia('(max-width: 860px)');
const foldToc = () => { const toc = document.querySelector('.toc details'); if (toc) toc.open = !NARROW.matches; };
NARROW.addEventListener('change', foldToc);
let markToc = () => {};
let marking = 0;
addEventListener('scroll', () => { marking ||= requestAnimationFrame(() => { marking = 0; markToc(); }); }, { passive: true });
addEventListener('resize', () => markToc());
function wireToc() {
  markToc = () => {};
  const toc = document.querySelector('.toc details');
  if (!toc) return;
  foldToc();
  toc.addEventListener('click', (e) => { if (NARROW.matches && e.target.closest('a')) foldToc(); });
  const links = [...toc.querySelectorAll('a')].map((a) => [document.getElementById(a.hash.slice(1)), a]);
  // the last section that begins above this line; above them all, the first
  markToc = () => {
    const at = links.findLast(([section]) => section.getBoundingClientRect().top <= 300) ?? links[0];
    for (const link of links) { if (link === at) link[1].setAttribute('aria-current', 'true'); else link[1].removeAttribute('aria-current'); }
  };
  markToc();
}

// ── languages: each has its own pages (/, /en/, /ja/: what search engines show), but
//    switching swaps the page in place: no reload, the reader stays where they were.
//    The other pages are fetched as the menu opens, so the swap is at once. ──
const pages = new Map(); // path → Promise<Document>
function page(path) {
  if (!pages.has(path)) {
    const got = fetch(path)
      .then((r) => { if (!r.ok) throw new Error(r.status); return r.text(); })
      .then((t) => new DOMParser().parseFromString(t, 'text/html'))
      .then(async (doc) => { await fontFor([doc.body]); return doc; }); // (its font pieces first)
    got.catch(() => pages.delete(path));
    pages.set(path, got);
  }
  return pages.get(path);
}
pages.set(location.pathname, Promise.resolve(document.cloneNode(true)));

async function switchTo(path, push) {
  let doc;
  try { doc = await page(path); } catch { location.href = path; return; } // (offline: an ordinary visit)
  // where the reader is: on the front page as far down, in the documentation at the same
  // section (its text is longer in one language than in another)
  const y = scrollY;
  const section = document.querySelector('.toc a[aria-current]')?.hash;
  const off = section && document.querySelector(section).getBoundingClientRect().top;
  document.documentElement.lang = doc.documentElement.lang;
  document.title = doc.title;
  for (const sel of ['meta[name="description"]', 'link[rel="canonical"]']) {
    const now = document.querySelector(sel), then = doc.querySelector(sel);
    if (now && then) now.replaceWith(then.cloneNode(true));
  }
  // (the new body's own script tag does not run again: this script takes the new body on)
  document.body.replaceWith(document.importNode(doc.body, true));
  if (push) history.pushState(null, '', path + location.hash);
  const same = section && y > 200 && document.querySelector(section);
  scrollTo({ top: same ? same.getBoundingClientRect().top + scrollY - Math.max(off, 100) : y, behavior: 'instant' });
  wire();
  document.querySelector('details.lang summary')?.focus({ preventScroll: true });
}

// back / forward between languages (a hash link within one page changes nothing here)
addEventListener('popstate', () => { if (location.pathname !== document.body.dataset.path) switchTo(location.pathname, false); });

/** What the page's own elements need, on the first load and after each swap. */
function wire() {
  document.body.dataset.path = location.pathname;
  showRelease();
  wireViews();
  wirePhone();
  wireMotion();
  wireToc();
  showBar();
  showTheme();
  document.querySelector('[data-act="theme"]')?.addEventListener('click', () => setTheme(theme() === 'dark' ? 'light' : 'dark'));
  const menu = document.querySelector('details.lang');
  if (!menu) return;
  const links = [...menu.querySelectorAll('a[data-lang]')];
  menu.addEventListener('toggle', () => { if (menu.open) links.forEach((a) => page(a.getAttribute('href'))); });
  for (const a of links) {
    a.addEventListener('click', (e) => {
      // a choice is remembered, so the start page doesn't move the reader again
      try { localStorage.setItem('lang', a.dataset.lang); } catch { /* private window */ }
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.button) return; // (a new tab or window: as usual)
      e.preventDefault();
      menu.open = false;
      const path = a.getAttribute('href');
      if (path !== location.pathname) switchTo(path, true);
    });
  }
}

// the menu closes on a click elsewhere or Escape (listened on the document: the body changes)
document.addEventListener('click', (e) => {
  const menu = document.querySelector('details.lang');
  if (menu?.open && !menu.contains(e.target)) menu.open = false;
});
document.addEventListener('keydown', (e) => {
  const menu = document.querySelector('details.lang');
  if (e.key === 'Escape' && menu?.open) { menu.open = false; menu.querySelector('summary').focus(); }
});

wire();
