// The landing page's own few lines: the font, the meters in the app's picture, the bars
// behind the last call, the download buttons, the room's two views, sections that come in
// as they are scrolled to, and the language menu.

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

/** What a page shows before any scrolling: the top bar and the headline with what is under
 * it. Only its letters are waited for: the whole page's are several times as many pieces of
 * the font (a piece is some thirty kilobytes), and the rest of the page is not on screen
 * yet; it takes the font as its pieces come. */
const firstScreen = (doc) => [...doc.querySelectorAll('.top, .hero-in')];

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
const BG = { dark: '#07080a', light: '#f6f7f9' };
const systemTheme = () => (matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark');
const theme = () => document.documentElement.dataset.theme || systemTheme();
function setTheme(t) {
  document.documentElement.dataset.theme = t;
  try { localStorage.setItem('site-theme', t); } catch { /* private window: for this visit */ }
  showTheme();
}
/** The browser's bar in the page's colour. */
function showTheme() {
  const t = theme();
  for (const m of document.querySelectorAll('meta[name="theme-color"]')) m.content = BG[t];
}
matchMedia('(prefers-color-scheme: light)').addEventListener('change', showTheme);
showTheme();

// ── the level meters in the picture of the app, moving. Each bar lies over the still one
//    in the picture; where, in per cent of the picture, was measured in the app at
//    1280 x 800, the size the picture was taken at. Eight people, two bars each, and the
//    master's two lying across (whose place depends on the language's words beside it: the
//    page says it). ──
const STILL = matchMedia('(prefers-reduced-motion: reduce)').matches;
const LEFT = [4.844, 18.516, 30.234, 41.953, 53.672, 65.391, 77.109, 88.828]; // (each strip's left bar)
const LOUD = [0.42, 0.6, 0.5, 0.64, 0.38, 0.66, 0.7, 0.58]; // (how loud each plays)
let meters = null; // (the page's current set: a change of language brings a new one)

function wireMeters() {
  const box = document.querySelector('.stage-shot .meters');
  if (!box) { meters = null; return; }
  const [mLeft, mWidth] = (box.dataset.master || '75.094,16.547').split(',').map(Number);
  // (half a pixel wider all round than the still bar beneath, so none of it shows at an edge;
  // my own strip's scale ends at 0 dB: its green and yellow end higher up)
  const bar = (left, k) => `<i style="left:${(left - 0.04).toFixed(3)}%;top:26.065%;width:.705%;height:54.52%;--g:${k ? 55 : 64.7}%;--y:${k ? 77.5 : 91.2}%"></i>`;
  const across = (top) => `<i class="across" style="left:${(mLeft - 0.04).toFixed(3)}%;top:${(top - 0.05).toFixed(3)}%;width:${(mWidth + 0.08).toFixed(3)}%;height:.475%;--g:55%;--y:77.5%"></i>`;
  box.innerHTML = LEFT.map((x, k) => bar(x, k) + bar(x + 0.781, k)).join('') + across(95.125) + across(95.75);
  const mine = { els: [...box.children], strips: LOUD.map((base) => ({ base, v: [base, base], aim: base, next: 0 })), seen: true, last: 0 };
  meters = mine;
  const put = (i, v) => mine.els[i].style.setProperty('--v', v.toFixed(3));
  if (STILL) {
    mine.strips.forEach((s, k) => { put(k * 2, s.base); put(k * 2 + 1, s.base * 0.97); });
    put(16, 0.7); put(17, 0.69);
    return;
  }
  function frame(now) {
    if (meters !== mine || !mine.seen) return;
    requestAnimationFrame(frame);
    if (now - mine.last < 33) return; // (thirty a second is what a meter shows)
    mine.last = now;
    const sum = [0, 0];
    mine.strips.forEach((s, k) => {
      // a new loudness now and then (a note, a hit): up at once, down slowly, as meters fall
      if (now > s.next) { s.aim = Math.max(0.05, s.base + (Math.random() - 0.55) * 0.34 + (Math.random() < 0.12 ? 0.14 : 0)); s.next = now + 90 + Math.random() * 260; }
      for (const side of [0, 1]) {
        const aim = s.aim * (side ? 0.97 : 1) + (Math.random() - 0.5) * 0.02;
        s.v[side] = aim > s.v[side] ? aim : Math.max(aim, s.v[side] - 0.022);
        put(k * 2 + side, s.v[side]);
        sum[side] += s.v[side] * s.v[side];
      }
    });
    // (the master: all of them together)
    for (const side of [0, 1]) put(16 + side, Math.min(0.92, 0.3 + Math.sqrt(sum[side] / 8) * 0.72));
  }
  // (only while the picture is on screen)
  new IntersectionObserver(([e]) => { const was = mine.seen; mine.seen = e.isIntersecting; if (mine.seen && !was) requestAnimationFrame(frame); }).observe(box);
  requestAnimationFrame(frame);
}

// ── the bars behind the last call: each its own height and pace (the same every visit: a
//    seeded count, not chance, so the picture is a made one) ──
function wireBars() {
  for (const eq of document.querySelectorAll('.eq')) {
    const n = innerWidth < 680 ? 36 : 72;
    let seed = 7;
    const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
    let html = '';
    for (let i = 0; i < n; i++) {
      // (a swell across the width, like a mix: louder in the middle, uneven everywhere)
      const swell = 0.35 + 0.45 * Math.sin((i / (n - 1)) * Math.PI);
      const h = Math.max(0.08, swell * (0.45 + rnd() * 0.55));
      const h2 = Math.min(1, h + 0.12 + rnd() * 0.3);
      html += `<i style="--h:${h.toFixed(3)};--h2:${h2.toFixed(3)};--d:${(1.4 + rnd() * 2.2).toFixed(2)}s;--o:-${(rnd() * 3).toFixed(2)}s"></i>`;
    }
    eq.innerHTML = html;
  }
}

// ── sections come in as they are reached (at once where that cannot be watched) ──
function wireReveals() {
  const els = document.querySelectorAll('.reveal');
  if (STILL || !('IntersectionObserver' in window)) { els.forEach((el) => el.classList.add('in')); return; }
  document.documentElement.classList.add('rv');
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) if (e.isIntersecting) { e.target.classList.add('in'); io.unobserve(e.target); }
  }, { rootMargin: '0px 0px -8% 0px' });
  els.forEach((el, i) => { el.style.transitionDelay = `${(i % 3) * 70}ms`; io.observe(el); });
}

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
      const words = b.lastChild.nodeValue;
      b.lastChild.nodeValue = b.dataset.done;
      setTimeout(() => { b.lastChild.nodeValue = words; }, 2000);
    });
  }
}

// ── the two views of the room: the switch shows one picture or the other ──
function wireViews() {
  const frame = document.querySelector('.view-shot');
  for (const b of document.querySelectorAll('#views .seg button')) {
    b.addEventListener('click', () => {
      frame.dataset.view = b.dataset.view;
      for (const o of document.querySelectorAll('#views .seg button')) o.setAttribute('aria-pressed', String(o === b));
    });
  }
}

// ── languages: each has its own page (/, /en/, /ja/: what search engines show), but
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
  const y = scrollY;
  document.documentElement.lang = doc.documentElement.lang;
  document.title = doc.title;
  for (const sel of ['meta[name="description"]', 'link[rel="canonical"]']) {
    const now = document.querySelector(sel), then = doc.querySelector(sel);
    if (now && then) now.replaceWith(then.cloneNode(true));
  }
  // (the new body's own script tag does not run again: this script takes the new body on)
  document.body.replaceWith(document.importNode(doc.body, true));
  if (push) history.pushState(null, '', path + location.hash);
  scrollTo({ top: y, behavior: 'instant' });
  wire(true);
  document.querySelector('details.lang summary')?.focus({ preventScroll: true });
}

// back / forward between languages (a hash link within one page changes nothing here)
addEventListener('popstate', () => { if (location.pathname !== document.body.dataset.path) switchTo(location.pathname, false); });

/** What the page's own elements need, on the first load and after each swap (`swapped`:
 * the reader is somewhere in the page already, so its sections are simply there). */
function wire(swapped = false) {
  document.body.dataset.path = location.pathname;
  showRelease();
  wireMeters();
  wireBars();
  wireViews();
  wirePhone();
  if (swapped) document.querySelectorAll('.reveal').forEach((el) => el.classList.add('in'));
  else wireReveals();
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
