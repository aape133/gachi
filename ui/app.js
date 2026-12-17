/* gachi — UI logic. Talks only to window.backend (see backend.js).
 *
 * One file on purpose. Its sections share one scope and a few dozen variables, and the whole
 * of it runs in one go: every listener is set and every function exists before any event can
 * arrive. Cut into several plain scripts, an event (a resize, a message from the app) could
 * come between two of them and call a function the next one has yet to define; as modules,
 * the order the listeners are set in would follow the imports instead of this file. The
 * sections are marked with banners (HOME, CONNECTING, ROOM, …): search for those. */
(() => {
  'use strict';
  const backend = window.backend;
  const ALPHABET = window.CODE_ALPHABET;
  const { i18n, tr } = window;
  i18n.set(backend.getSettings().language);
  // the language changed in the settings: everything shown says it the new way (this
  // runs before the other settings listeners, which then draw in the new language)
  backend.on('settings', () => { if (i18n.set(backend.getSettings().language)) relocalize(); });

  /* ─────────────── helpers ─────────────── */
  const $ = (s, el = document) => el.querySelector(s);
  const $$ = (s, el = document) => [...el.querySelectorAll(s)];
  const h = (html) => { const t = document.createElement('template'); t.innerHTML = html.trim(); return t.content.firstElementChild; };
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const f1 = (n) => n.toFixed(1);
  /** text / an attribute, written only when it changes (the once-a-second updates of every
   *  card would otherwise lay the page out again for figures that stayed the same) */
  const put = (el, text) => { if (el && el.textContent !== text) el.textContent = text; };
  const putAttr = (el, name, v) => { if (el && el.getAttribute(name) !== v) el.setAttribute(name, v); };
  const fmtCode = (c) => `${c.slice(0, 3)}-${c.slice(3)}`;
  // the name a first run gets, in each language (the home screen asks for a real one)
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  /** Every fader and every meter is on one scale, in dB: +6 at the top, 0 a little under it,
   *  -60 at the bottom (a fader there is off). 0 on a fader is "as it came"; 0 on a meter is
   *  as loud as a signal goes without breaking up: what is over it shows red.
   *
   *  The scale is not even: as on a DAW's mixer the part that is used, around 0, is wide
   *  (2.5 % of the length a dB down to -12) and the bottom close-set. LAW: dB → the place
   *  along the length (0..1), straight between its points. A fader's slider holds the place
   *  (0..FADER_UNITS), so its cap goes with the pointer; `faderDb` reads the dB off it. */
  const FADER_MIN = -60, FADER_UNITS = 1000, FADER_STEP = 5;
  const LAW = [[-60, 0], [-48, 0.08], [-36, 0.2], [-24, 0.35], [-12, 0.55], [0, 0.85], [6, 1]];
  const along = (x, from, to) => {
    if (x <= LAW[0][from]) return LAW[0][to];
    for (let i = 1; i < LAW.length; i++) {
      const [a, b] = [LAW[i - 1], LAW[i]];
      if (x <= b[from]) return a[to] + ((x - a[from]) / (b[from] - a[from])) * (b[to] - a[to]);
    }
    return LAW[LAW.length - 1][to];
  };
  const dbToPos = (db) => along(db, 0, 1);
  const posToDb = (pos) => along(pos, 1, 0);
  /** the slider's value for a level, and the level (to a tenth of a dB) at a slider's value */
  // (`el._cut`: a scale that ends at 0 dB, see SELF_CUT; else the whole of it)
  const faderAt = (db, cut = 1) => Math.round((Math.min(1, dbToPos(db) / cut) * FADER_UNITS) / FADER_STEP) * FADER_STEP;
  const faderDb = (el) => (+el.value <= 0 ? FADER_MIN : Math.round(posToDb((+el.value / FADER_UNITS) * (el._cut || 1)) * 10) / 10);
  /** My own strip (not in VST mode) ends at 0 dB: what I send cannot be over it without
   *  breaking up, so nothing is shown over it and the fader does not go there (louder is
   *  the gain knob's). The same scale as the others', cut off at its 0. */
  const SELF_CUT = dbToPos(0);
  const FADER_ATTRS = `min="0" max="${FADER_UNITS}" step="${FADER_STEP}" data-zero="${faderAt(0)}"`;
  const dbText = (db) => (db <= FADER_MIN ? '-∞' : (db > 0 ? '+' : '') + f1(db));
  const panText = (v) => (v === 0 ? 'C' : (v < 0 ? 'L' : 'R') + Math.abs(v));
  const quality = (ms) => (ms < 20 ? ['good', tr('app.good')] : ms < 30 ? ['warn', tr('app.fair')] : ['bad', tr('app.high')]);
  const mmss = (ms) => {
    const s = Math.floor(ms / 1000), hh = Math.floor(s / 3600), mm = Math.floor((s % 3600) / 60), ss = s % 60;
    const p = (n) => String(n).padStart(2, '0');
    return hh ? `${hh}:${p(mm)}:${p(ss)}` : `${p(mm)}:${p(ss)}`;
  };
  const isTyping = () => ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement?.tagName) &&
    document.activeElement.type !== 'range' && document.activeElement.type !== 'checkbox';

  /* ─────────────── icons ─────────────── */
  const ICON = {
    sliders: '<line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="1" y1="14" x2="7" y2="14"/><line x1="9" y1="8" x2="15" y2="8"/><line x1="17" y1="16" x2="23" y2="16"/>',
    mic: '<rect x="9" y="2" width="6" height="12" rx="3"/><path d="M19 10v1a7 7 0 0 1-14 0v-1"/><line x1="12" y1="18" x2="12" y2="22"/>',
    'mic-off': '<line x1="2" y1="2" x2="22" y2="22"/><path d="M15 9.3V5a3 3 0 0 0-5.7-1.3"/><path d="M9 9v2a3 3 0 0 0 5.1 2.1"/><path d="M19 10v1a7 7 0 0 1-.9 3.4M16.9 16.9A7 7 0 0 1 5 11v-1"/><line x1="12" y1="18" x2="12" y2="22"/>',
    chat: '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>',
    copy: '<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
    link: '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
    'user-plus': '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><line x1="19" y1="8" x2="19" y2="14"/><line x1="22" y1="11" x2="16" y2="11"/>',
    metronome: '<path d="M9 3h6l4 18H5z"/><path d="M12 16l5-8"/><line x1="7" y1="16" x2="17" y2="16"/>',
    x: '<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>',
    lock: '<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>',
    unlock: '<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.6-1.7"/>',
    refresh: '<path d="M21 12a9 9 0 1 1-2.6-6.4"/><polyline points="21 3 21 9 15 9"/>',
    'chevron-down': '<polyline points="6 9 12 15 18 9"/>',
    plus: '<line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/>',
    minus: '<line x1="5" y1="12" x2="19" y2="12"/>',
    headphones: '<path d="M3 18v-6a9 9 0 0 1 18 0v6"/><path d="M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3zM3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z"/>',
    'log-out': '<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/>',
    send: '<line x1="22" y1="2" x2="11" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/>',
    check: '<polyline points="20 6 9 17 4 12"/>',
    sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
    moon: '<path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z"/>',
    pencil: '<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/>',
    alert: '<path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/>',
    users: '<circle cx="9" cy="8" r="3"/><path d="M3 20a6 6 0 0 1 12 0M16 5.5a3 3 0 0 1 0 5.5M17 14.5a6 6 0 0 1 4 5.5"/>',
    input: '<path d="M3 12h7M14 5v14M10 9l4 3-4 3M18 8v8M21 10v4"/>',
    wave: '<path d="M3 12h3l2-6 4 12 3-9 2 3h4"/>',
    globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"/>',
    info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.01"/>',
    clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
  };
  const icon = (n) => `<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICON[n] || ''}</svg>`;
  const hydrateIcons = (root = document) => $$('[data-icon]', root).forEach((el) => {
    // an empty <span data-icon> only marks the place: put the icon itself there. Left inside
    // the span, the icon sat on the span's text baseline, ~2 px above the label next to it
    if (el.tagName === 'SPAN' && !el.textContent.trim() && !el.id && !el.className) {
      el.outerHTML = icon(el.dataset.icon);
      return;
    }
    el.insertAdjacentHTML('afterbegin', icon(el.dataset.icon));
    el.removeAttribute('data-icon');
  });

  function paintRange(el) {
    const min = +el.min, max = +el.max, p = ((+el.value - min) / (max - min)) * 100;
    const pan = el.classList.contains('pan');
    el.style.setProperty('--a', (pan ? Math.min(50, p) : 0) + '%');
    el.style.setProperty('--b', (pan ? Math.max(50, p) : p) + '%');
  }
  /** peak → bar height, on the faders' own scale (see FADER_MIN): a meter and the fader
   *  beside it read off the same marks, and a level is where its fader's cap would be */
  const meterPos = (p, cut = 1) => (p > 0.001 ? Math.min(1, dbToPos(20 * Math.log10(p)) / cut) : 0);
  /** How fast a bar falls: this much of its length a second (from 0 dB to nothing in a
   *  little under a second; about 36 dB a second near the top of the scale). */
  const METER_FALL = 0.9;
  /** This many levels in a row under the falling bar, and the rest of the fall is one move
   *  of the styles' (see `.meter i` there): about a tenth of a second. */
  const METER_GLIDE_AFTER = 3;
  // (not for those who asked for less motion, nor in the browser preview's pictures, which
  // are taken with every move of the styles' switched off: the bar goes down in steps there)
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const STILL = new URLSearchParams(location.search).has('shot');
  /** rises at once, falls evenly instead of flickering. `now`: the time of this level
   *  (`performance.now()`). The fall goes by the clock, not by the count of levels: they
   *  come about 30 times a second but not always on time, and one late made the bar wait.
   *  (`el._v`: where the bar stood at `el._at`, a move of the styles' from there on if
   *  `el._glide`; `el._shown`: what the styles were last told.) */
  function meterBar(el, peak, now) {
    // (30 times a second for every bar: the page is touched only when the bar is to move,
    // so silent channels and people cost nothing to draw, nor does a bar on its way down)
    const pos = meterPos(peak, el._cut), was = el._v || 0, dt = now - (el._at ?? now);
    // where it is now (after a pause, the window hidden for one, it goes on from where it stood)
    const cur = Math.max(0, was - (METER_FALL * (el._glide ? dt : Math.min(100, dt))) / 1000);
    const show = (v) => { if (v !== (el._shown || 0)) { el._shown = v; el.style.setProperty('--v', v.toFixed(3)); } };
    if (pos >= cur) {
      // the level holds the bar up or lifts it: there at once
      if (el._glide) { el._glide = false; el.style.setProperty('--t', '0s'); }
      show(pos);
      el._v = pos; el._at = now; el._falls = 0;
    } else if (el._glide) {
      // on its way down, by the styles: nothing to do
    } else if ((el._falls = (el._falls || 0) + 1) >= METER_GLIDE_AFTER && !calm.matches && !STILL) {
      // it goes on falling: the rest of the way in one move, from where it is drawn (`was`)
      el._glide = true; el._at = now;
      el.style.setProperty('--t', (was / METER_FALL).toFixed(3) + 's');
      show(0);
    } else {
      show(cur);
      el._v = cur; el._at = now;
    }
    // (at full scale: shown for a second, a single block of it is over before it is seen)
    if (peak >= 0.99) el._clipAt = now;
    const clip = !!el._clipAt && now - el._clipAt < 1000;
    if (clip !== !!el._clip) { el._clip = clip; el.classList.toggle('clip', clip); }
  }
  const setMeter = (el, lv, now) => { if (!el) return; meterBar(el.children[0], lv[0], now); if (el.children[1]) meterBar(el.children[1], lv[1], now); };

  /* a slider clicked once follows the mouse wheel while the pointer is on it (until
     something else is clicked; the wheel scrolls as usual everywhere else): a notch moves
     it about 1/40 of its range (1 dB, 3 % of the click; 2 on the pan), with Shift one step */
  // (by how far the wheel turned, not by events: one notch of a mouse wheel is 100 px, a
  // wheel turned fast sends several in one event, a touchpad many small ones)
  const WHEEL_NOTCH = 100;
  let wheelLeft = 0, wheelOn = null;
  function sliderWheel(e) {
    const t = e.currentTarget;
    if (t !== document.activeElement || t.disabled) return;
    e.preventDefault();
    const min = +t.min, max = +t.max, step = +t.step || 1;
    // (the pan: 2 a notch of its 200, where a 40th would be 5)
    const notch = e.shiftKey ? step : t.dataset.act === 'pan' ? 2 : Math.max(step, Math.round((max - min) / 40 / step) * step);
    // (Shift turns the wheel sideways in some systems; lines rather than pixels in others)
    let d = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
    if (e.deltaMode === 1) d *= WHEEL_NOTCH / 3;
    if (wheelOn !== t) { wheelOn = t; wheelLeft = 0; }
    wheelLeft -= d;
    const notches = Math.trunc(wheelLeft / WHEEL_NOTCH);
    if (!notches) return;
    wheelLeft -= notches * WHEEL_NOTCH;
    const v = clamp(+t.value + notches * notch, min, max);
    if (v === +t.value) return;
    t.value = v;
    t.dispatchEvent(new Event('input', { bubbles: true }));
    t.dispatchEvent(new Event('change', { bubbles: true }));
  }
  // (on a slider once it is clicked, not on the page: a wheel handler that may stop the
  // scrolling makes every scroll of the page wait for the script)
  const hookWheel = (e) => {
    const t = e.target;
    if (t instanceof HTMLInputElement && t.type === 'range' && !t.wheelHooked) {
      t.wheelHooked = true;
      t.addEventListener('wheel', sliderWheel, { passive: false });
    }
  };
  // (pressed, or focused from the keyboard; a window that is not in front gets no focus
  // events until it is)
  document.addEventListener('pointerdown', hookWheel, true);
  document.addEventListener('focusin', hookWheel);

  /** A note in the corner: 5 s (8 s with a button), held while the pointer is on it, three
   *  at most (the oldest goes). `kind`: 'info' (blue), 'ok' (green), 'warn' (yellow). */
  const TOAST_MAX = 3;
  function toast(text, { kind = 'info', action, onAction } = {}) {
    const el = h(`<div class="toast"><span class="dot ${kind === 'warn' ? 'warn' : kind === 'ok' ? '' : 'idle'}"></span><span class="t">${esc(text)}</span>`
      + (action ? `<button class="btn sm act" type="button">${esc(action)}</button>` : '')
      + `<button class="ibtn sm bare" type="button" title="${esc(tr('app.click_close'))}" aria-label="${esc(tr('app.click_close'))}">${icon('x')}</button></div>`);
    if (kind === 'info') el.querySelector('.dot').style.background = 'var(--accent)';
    const box = $('#toasts');
    box.append(el);
    while (box.childElementCount > TOAST_MAX) box.firstElementChild.remove();
    let timer = 0, left = action ? 8000 : 5000, since = 0;
    const close = () => {
      if (el.classList.contains('out')) return;
      clearTimeout(timer);
      el.classList.add('out');
      setTimeout(() => el.remove(), 260);
    };
    const run = () => { since = Date.now(); timer = setTimeout(close, left); };
    el.addEventListener('pointerenter', () => { clearTimeout(timer); left -= Date.now() - since; });
    el.addEventListener('pointerleave', run);
    el.querySelector('.ibtn').addEventListener('click', close);
    el.querySelector('.act')?.addEventListener('click', () => { close(); onAction?.(); });
    run();
  }
  async function copy(text, msg) {
    try { await navigator.clipboard.writeText(text); }
    catch {
      const ta = h('<textarea style="position:fixed;opacity:0"></textarea>');
      ta.value = text; document.body.append(ta); ta.select(); document.execCommand('copy'); ta.remove();
    }
    toast(msg);
  }

  function show(name) {
    $$('.screen').forEach((s) => s.classList.toggle('active', s.id === 'screen-' + name));
    // (the toasts sit above the room's bottom bar, in the corner elsewhere)
    document.body.classList.toggle('screen-home-on', name !== 'room');
    if (name === 'home' && netStale) { netStale = false; runNetCheck(); }
  }

  /* ─────────────── latency segments ─────────────── */
  const SEG = [
    ['inBuf', 'latency.input_device', 'var(--seg-in)'],
    ['net', 'latency.network_one_way', 'var(--seg-net)'],
    ['jitter', 'settings.jitter_buffer', 'var(--seg-jit)'],
    ['outBuf', 'latency.my_output_device', 'var(--seg-out)'],
  ];
  const BAR_SCALE = 40; // ms that fills the bar
  function paintBar(fill, b, total) {
    fill.style.width = clamp((total / BAR_SCALE) * 100, 4, 100) + '%';
    const segs = SEG.filter(([k]) => b[k] > 0);
    if (fill.childElementCount !== segs.length) fill.innerHTML = segs.map(([, , c]) => `<i style="background:${c}"></i>`).join('');
    segs.forEach(([k], i) => { fill.children[i].style.flex = b[k]; });
  }

  /* ═══════════════════════ HOME ═══════════════════════ */
  let createMax = 8;
  let netInfo = null, netChecking = false, netChecks = 0;
  // the PC's network is another (a cable out, another Wi-Fi, a VPN on): what the home
  // screen says of it is looked at again. It was looked at once, as the app started. In a
  // room nothing shows it (and the room looks after its own network): once back home
  let netStale = false;
  backend.on('network-changed', () => { if (room) netStale = true; else runNetCheck(); });

  $('#create-max').addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (!b) return;
    createMax = +b.dataset.v;
    $$('#create-max button').forEach((x) => x.classList.toggle('on', x === b));
  });
  $('#create-pw-on').addEventListener('change', (e) => {
    $('#create-pw').hidden = !e.target.checked;
    if (e.target.checked) $('#create-pw').focus();
  });

  /** The home screen says a name is needed before going in, and it is: no room is made or
   *  joined without a name (a first run starts with none). True with one (one just typed
   *  is taken at once: it is saved a moment after the last key); else the name box is
   *  shown to be what is missing, and nothing happens. */
  function haveName() {
    const typed = $('#home-name').value.trim();
    const saved = backend.getSettings().name;
    if (typed) {
      if (typed !== saved) backend.updateSettings({ name: typed });
      return true;
    }
    if (saved) return true;
    const row = $('#me-row');
    row.classList.add('first');
    put($('#me-hint'), tr('home.name_needed'));
    row.classList.remove('shake'); void row.offsetWidth; row.classList.add('shake');
    if ($('#screen-home').classList.contains('active')) $('#home-name').focus();
    toast(tr('home.name_needed'), { kind: 'warn' });
    return false;
  }

  $('#btn-create').addEventListener('click', async () => {
    if (!haveName()) return;
    userGen++;
    const mine = ++joinSeq;
    const btn = $('#btn-create'), label = $('span:last-child', btn);
    btn.disabled = true; label.textContent = tr('app.creating');
    try {
      const password = $('#create-pw-on').checked ? $('#create-pw').value : '';
      // (left empty: the room is called what the field said it would be)
      const named = $('#create-name').value.trim();
      const me = $('#home-name').value.trim() || backend.getSettings().name;
      const name = named || (me ? tr('home.names_room', { name: me }) : '');
      metroEarly = null;
      const r = await backend.createRoom({ name, maxPeers: createMax, password }, mine);
      // (a join asked for meanwhile took over: this room is let go)
      if (mine !== joinSeq) { backend.leaveRoom(r.session); return; }
      enterRoom(r, password);
      openInvite();
    } catch (err) {
      toast(err.message);
    } finally {
      btn.disabled = false; label.textContent = tr('home.create_room');
    }
  });

  /* code input: one real <input> drawn as 6 boxes */
  const codeReal = $('#code-real');
  const boxes = $$('#code-wrap .box');
  const hint = $('#join-hint');
  const HINT_DEFAULT = 'home.paste_too_ctrl';

  function normCode(raw) {
    const cleaned = raw.toUpperCase().replace(/[^A-Z0-9]/g, '');
    const ok = [...cleaned].filter((c) => ALPHABET.includes(c)).join('');
    return { code: ok.slice(0, 6), rejected: ok.length !== cleaned.length };
  }
  function renderCode() {
    const v = codeReal.value, focused = document.activeElement === codeReal;
    boxes.forEach((b, i) => {
      b.textContent = v[i] || '';
      b.classList.toggle('filled', !!v[i]);
      b.classList.toggle('cursor', focused && i === v.length);
    });
    $('#btn-join').disabled = v.length !== 6;
  }
  function setHint(text, err = false) { hint.textContent = text; hint.classList.toggle('err', err); }
  function shake() { const w = $('#code-wrap'); w.classList.remove('shake'); void w.offsetWidth; w.classList.add('shake'); }

  codeReal.addEventListener('input', () => {
    const { code, rejected } = normCode(codeReal.value);
    codeReal.value = code;
    if (rejected) { setHint(tr('app.codes_never_use'), true); shake(); }
    else setHint(tr(HINT_DEFAULT));
    renderCode();
  });
  codeReal.addEventListener('focus', renderCode);
  codeReal.addEventListener('blur', renderCode);
  codeReal.addEventListener('keydown', (e) => { if (e.key === 'Enter' && codeReal.value.length === 6) join(codeReal.value); });
  $('#btn-join').addEventListener('click', () => join(codeReal.value));

  // paste a code anywhere on the home screen
  document.addEventListener('paste', (e) => {
    if (!$('#screen-home').classList.contains('active') || isTyping()) return;
    const { code } = normCode(e.clipboardData.getData('text'));
    if (code.length === 6) { codeReal.value = code; codeReal.focus(); renderCode(); setHint(tr('app.code_pasted_enter')); }
  });

  /* ═══════════════════════ CONNECTING ═══════════════════════ */
  const STEP_LABELS = { signal: 'connect.finding_room', exchange: 'connect.exchanging_addresses', punch: 'connect.direct_p2p_connection', measure: 'connect.measuring_latency' };

  // the user's own choice (joining a room, making one, cancelling) ends a getting-back-in
  // under way: its next try does not start (one in flight is cancelled by the app, which
  // takes the newest request), and what comes of the old one does not touch the screen
  let userGen = 0, joinSeq = 0;

  /** Joins a room. Returns 'ok', or why not: 'stop' (asked for a password, refused,
   *  cancelled: nothing to retry) or 'retry' (no connection). `auto`: a try of getting back
   *  into a room lost (see 'room-lost'), not the user's own. */
  async function join(code, password, auto = false) {
    if (!auto) userGen++;
    const mine = ++joinSeq;
    if (!haveName()) return 'stop';
    $('#connect-code').textContent = fmtCode(code);
    $('#connect-steps').innerHTML = Object.entries(STEP_LABELS)
      .map(([id, l]) => `<li data-step="${id}"><span class="st"></span><span>${tr(l)}</span><span class="detail"></span></li>`).join('');
    show('connecting');
    try {
      metroEarly = null;
      const r = await backend.joinRoom(code, (id, st, detail) => {
        // (the steps of a join another one or a cancel took over are not this screen's)
        if (mine !== joinSeq) return;
        const li = $(`[data-step="${id}"]`);
        if (!li) return;
        li.className = st;
        if (st === 'done') { li.querySelector('.st').innerHTML = icon('check'); li.querySelector('.detail').textContent = detail || ''; }
      }, password, mine);
      // in, after another join or a cancel took over: that room is let go (only it: the
      // newer one may be in by now)
      if (mine !== joinSeq) { backend.leaveRoom(r.session); return 'stop'; }
      codeReal.value = ''; renderCode();
      enterRoom(r, password);
      return 'ok';
    } catch (err) {
      // (a newer join, or a new room, took over: its screen stays)
      if (mine !== joinSeq) return 'stop';
      show('home');
      // the room left last has closed meanwhile (everyone left): nothing to go back to
      if (err.kind === 'not_found' && recent?.code === code) { recent = null; renderRecent(); }
      if (err.kind === 'password_required' || err.kind === 'wrong_password') { askPassword(code, err.kind === 'wrong_password'); return 'stop'; }
      if (err.message !== 'cancelled') { setHint(err.message, true); shake(); }
      // (only what may work in a moment is tried again: the server or the host out of
      // reach for now; not a room that is gone, full or closed to us)
      return err.kind === 'temporary' ? 'retry' : 'stop';
    }
  }

  // our own internet dropped and the room went on without us: back in through its code,
  // trying a few times while the connection comes back
  let rejoining = false;
  backend.on('room-lost', async ({ code, password }) => {
    if (!room || rejoining) return;
    rejoining = true;
    leaveRoom({ keepRecent: true });
    toast(tr('app.connection_dropped_left'));
    const gen = userGen;
    try {
      for (let i = 0; i < 8; i++) {
        const r = await join(code, password || undefined, true);
        if (r !== 'retry' || userGen !== gen) break;
        if (i === 7) { setHint(tr('app.couldnt_rejoin_room'), true); break; }
        await new Promise((res) => setTimeout(res, 4000));
        if (room || userGen !== gen) break;
      }
    } finally { rejoining = false; }
  });

  // password rooms: ask, then join again with it
  let pwFor = null;
  function askPassword(code, wrong) {
    pwFor = code;
    $('#pw-note').textContent = wrong ? tr('app.wrong_password_please') : tr('dialog.room_has_password');
    $('#pw-note').classList.toggle('q-warn', wrong);
    $('#pw-input').value = '';
    openModal('modal-pw');
  }
  $('#pw-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const pw = $('#pw-input').value;
    if (!pw || !pwFor) return;
    closeModal($('#modal-pw'));
    join(pwFor, pw);
  });
  /** The connecting screen's cancel (its button, Esc): the join under way is no longer
   *  waited for, nor tried again; what comes of it is let go (see `join`) */
  function cancelConnect() {
    userGen++; joinSeq++;
    backend.cancelJoin();
    show('home');
  }
  $('#btn-cancel-connect').addEventListener('click', cancelConnect);

  /* ═══════════════════════ ROOM ═══════════════════════ */
  let room = null;
  /** the metronome event that came before the room was on the screen */
  let metroEarly = null;
  const peers = new Map();   // id → PeerView
  const strips = new Map();  // id → { el, meter, avatar }
  // the room left last (see `renderRecent`), the nearby list as last looked up
  let recent = null, lastNearby = [], recentTimer = null;
  let clockTimer = null;

  /** `password`: what the room was entered with (kept in memory, for going back in: see
   *  `recent`) */
  function enterRoom(r, password = '') {
    room = r;
    // (the last room's leaving may still be under way: its button is this room's)
    $('#btn-leave').disabled = false;
    $('.leave-label', $('#btn-leave')).textContent = tr('room.leave');
    clearInterval(recentTimer);
    room.pw = password || '';
    peers.clear(); strips.clear(); slots.clear(); nextSlot = 1;
    $('#room-name').textContent = r.name; $('#room-name').title = r.name; // (a long name is cut short in the bar)
    $('#room-code').textContent = fmtCode(r.code);
    $('#stage-me').innerHTML = ''; $('#stage-others').innerHTML = '';
    $('#stage-me').append(buildSelfStrip());
    applyView();
    $('#chat-list').innerHTML = '';
    sysMsg(r.isHost ? tr('app.room_created_share') : tr('app.joined_name', { name: r.name }));
    r.peers.forEach((p) => addPeer(p));
    qualityAdvised = false;
    adviseQuality();
    updateRoomChrome();
    syncSelfControls();
    clearInterval(clockTimer);
    const tick = () => { $('#session-time').textContent = mmss(Date.now() - r.startedAt); };
    tick(); clockTimer = setInterval(tick, 1000);
    show('room');
    // (the strips' size and labels, now that the room has a size: before it was hidden)
    fitStage();
    if (metroEarly) { const ev = metroEarly; metroEarly = null; onMetronome(ev); }
    // who is here, as the app has it now: someone who came in (or went) while the answer
    // was on its way here was told of in events this page took for no room's, having none
    // yet. The app says the room once more (a 'room' event: the people are set by it)
    Promise.resolve(backend.roomNow?.(r.session)).catch(() => {});
  }

  /** the leaving under way (or the last one): a window closed meanwhile waits for it */
  let leaving = null;
  /** `keepRecent`: offer the room on the home screen, to go back in with one click: when
   *  the room goes on without us (our connection dropped, or we left with others still in
   *  it), not when we were the last one out or were put out */
  function leaveRoom({ keepRecent = false } = {}) {
    // (once per room: pressed again while it went, it let go of whichever room there was)
    if (!room) return Promise.resolve(null);
    const session = room.session;
    // our sound stops first (true: nothing more of it goes out); the room let go stops it
    // too. The room is said to be left once one of the two is so: said at once, it was said
    // while our sound could still be going out (the app could not stop it, or had not
    // answered yet)
    const quiet = Promise.resolve(backend.stopSending(session)).then((ok) => ok === true, () => false);
    const left = Promise.resolve(backend.leaveRoom(session));
    leaving = left.catch(() => null);
    const gone = new Promise((res) => {
      quiet.then((ok) => { if (ok) res(true); });
      left.then(() => res(true), () => quiet.then((ok) => { if (!ok) res(false); }));
    });
    const btn = $('#btn-leave');
    btn.disabled = true;
    $('.leave-label', btn).textContent = tr('room.leaving');
    // (a room with its code turned off cannot be joined)
    recent = keepRecent && room && room.open !== false ? { code: room.code, name: room.name, pw: room.pw || '', at: Date.now() } : null;
    renderRecent();
    room = null;
    metroEarly = null;
    clearInterval(clockTimer);
    closePop(); closeColorPop();
    // (the room's own window: its buttons speak of a room that is no more)
    closeModal($('#modal-invite'));
    setMetro(false, { send: false });
    // (said once the files are written out, or what went wrong; also of one being started
    // as the room was left: the leaving ended it)
    if (rec.on) {
      setRecUi(false);
      toast(tr('app.recording_saving_left'));
    }
    if (rec.on || rec.busy) left.then((r) => recSaved(r, true), (e) => toast(e.message));
    closeMenus();
    $('#screen-room').classList.remove('chat-open');
    unread = 0; updateBadge();
    // the room screen goes once our sound has stopped, or after a second all the same (said
    // to be still under way, and said once it is done)
    let home = false;
    const goHome = () => {
      if (home) return;
      home = true;
      // (not over a room entered since, or the screen of getting back into this one)
      if (!room && $('#screen-room').classList.contains('active')) show('home');
      btn.disabled = false;
      $('.leave-label', btn).textContent = tr('room.leave');
      syncIdleEngine();
      // the room's device closes in the background: read it once it has
      setTimeout(probeDevice, 1500);
      refreshNearby();
    };
    const slow = setTimeout(() => {
      goHome();
      if (!room) toast(tr('app.still_leaving'), { kind: 'warn' });
    }, 1000);
    gone.then((ok) => {
      clearTimeout(slow);
      // (not said over a room entered since)
      if (!room) toast(ok ? tr('app.left_room') : tr('app.leave_unsure'), { kind: ok ? 'info' : 'warn' });
      goHome();
    });
    return left;
  }

  // the window was closed with a recording to write out (or one running): the room is left
  // as its button does, the files are waited for, then the app closes; when one could not
  // be written, the window stays to say so (closed again meanwhile, it goes at once)
  backend.on('close-wait', async () => {
    toast(tr('app.closing_after_saving'), { kind: 'warn' });
    try {
      // (a leaving under way: its recording is written out by it, and only then waited for)
      if (room) await leaveRoom();
      else if (leaving) await leaving;
      if (await backend.waitSaving()) { backend.closeApp(); return; }
    } catch { /* (said where it went wrong) */ }
    backend.stayOpen();
    toast(tr('app.close_kept_open'), { kind: 'warn' });
  });

  /* ── the people's colours: given out in the order they come in, on this screen (each one
     sees it from their own side, themselves first), stepping through the palette so that
     people next to each other get colours far apart. A colour picked by hand is kept by the
     person's name on this PC ── */
  // (stronger and further apart than the first set, which ran together on the light ground)
  const PALETTE_WAS = ['#E06A6E', '#E8845A', '#E8A04A', '#D9B84A', '#B5C45A', '#86C46A', '#5DBE7E', '#46B89A', '#4AC4C0', '#4AB0D8', '#5C9CF0', '#7A7CF0', '#9C7BE6', '#C77BD9', '#D46AB4', '#E07A98', '#C9A27A', '#A9ADB8'];
  const PALETTE = ['#E5484D', '#F2683C', '#F59A23', '#E5C420', '#9BA53A', '#8FCB3A', '#30A46C', '#12A594', '#58D5C4', '#3DB9F0', '#3E7BFA', '#5B5BD6', '#8E4EC6', '#C846C8', '#E93D82', '#F08CA8', '#AD7F58', '#8B8D98'];
  const PALETTE_NAMES = ['color.red', 'color.vermilion', 'color.orange', 'color.yellow', 'color.olive', 'color.lime', 'color.green', 'color.teal', 'color.mint', 'color.sky', 'color.blue', 'color.indigo', 'color.purple', 'color.magenta', 'color.pink', 'color.rose', 'color.brown', 'color.gray'];
  const GIVE_ORDER = [10, 0, 6, 2, 12, 3, 8, 15, 5, 11, 1, 7, 14, 4, 9, 13, 16, 17];
  const slots = new Map();
  let nextSlot = 1;
  const stored = (key, fallback) => { try { return JSON.parse(localStorage.getItem(key)) ?? fallback; } catch { return fallback; } };
  const store = (key, v) => { try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* fine without */ } };
  /** (the last 200 people only: the list is never let grow without end) */
  const KEEP_PEOPLE = 200;
  let pickedColors = stored('gachi-track-colors', {});
  // (colours picked from the first set move to the same place in this one)
  for (const n in pickedColors) { const i = PALETTE_WAS.indexOf(pickedColors[n]); if (i >= 0) pickedColors[n] = PALETTE[i]; }
  const nameOf = (id) => (id === 'self' ? backend.getSettings().name : peers.get(id)?.name) || '';
  const slotOf = (id) => { if (id === 'self') return 0; if (!slots.has(id)) slots.set(id, nextSlot++); return slots.get(id); };
  const colorOf = (id) => pickedColors[nameOf(id)] || PALETTE[GIVE_ORDER[slotOf(id) % GIVE_ORDER.length]];
  function setColor(id, c) {
    const name = nameOf(id); if (!name) return;
    const next = { ...pickedColors };
    delete next[name];
    next[name] = c;
    const names = Object.keys(next);
    names.slice(0, Math.max(0, names.length - KEEP_PEOPLE)).forEach((n) => delete next[n]);
    pickedColors = next;
    store('gachi-track-colors', pickedColors);
    paintColor(id);
  }
  function paintColor(id) {
    strips.get(id)?.el.style.setProperty('--tc', colorOf(id));
    $$(`.msg[data-from="${CSS.escape(id)}"]`, $('#chat-list')).forEach((m) => m.style.setProperty('--tc', colorOf(id)));
    if (popFor === id) pop.style.setProperty('--tc', colorOf(id));
  }

  /* ── the others' order: as this viewer arranged them (by name, on this PC), the ones not
     arranged yet in the order they came in ── */
  let savedOrder = stored('gachi-track-order', []);
  function placeStrip(el, name) {
    const box = $('#stage-others');
    const at = savedOrder.indexOf(name);
    if (at >= 0) {
      const before = $$('.strip', box).find((s) => { const i = savedOrder.indexOf(peers.get(s.dataset.id)?.name); return i < 0 || i > at; });
      if (before) { box.insertBefore(el, before); return; }
    }
    const slot = $('.invite-slot', box);
    slot ? slot.before(el) : box.append(el);
  }
  function saveOrder() {
    const now = $$('#stage-others .strip').map((s) => peers.get(s.dataset.id)?.name).filter(Boolean);
    savedOrder = [...now, ...savedOrder.filter((n) => !now.includes(n))].slice(0, KEEP_PEOPLE);
    store('gachi-track-order', savedOrder);
  }

  /* ── the view: a mixer (strips side by side) or tracks (a row each). The first time by
     the window's shape (tall: tracks), after that as last picked ── */
  let view = stored('gachi-view', null);
  function applyView() {
    const v = view || (innerHeight > innerWidth ? 'tracks' : 'mixer');
    const st = $('#stage');
    st.classList.toggle('mixer', v === 'mixer');
    st.classList.toggle('tracks', v === 'tracks');
    $$('#view-seg button').forEach((b) => b.classList.toggle('on', b.dataset.v === v));
    fitStage();
  }
  $('#view-seg').addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (!b) return;
    view = b.dataset.v;
    store('gachi-view', view);
    closePop(); closeColorPop();
    applyView();
  });

  /* ── a person: the same parts in both views (the styles lay them out) ── */
  const KNOB_DEG = 135; // the pan knob turns this far either way
  /** the fader's scale: where each mark sits, from the bottom (`min`) to the top (`max`) */
  const scaleHtml = (marks, cut = 1) => marks.filter((d) => dbToPos(d) <= cut).map((d) => `<span style="bottom:${((dbToPos(d) / cut) * 100).toFixed(1)}%">${d <= FADER_MIN ? '-∞' : d > 0 ? '+' + d : d}</span>`).join('');
  /** the highest a meter went, kept as a figure over it until it is clicked (levels are set
   *  against each other by it after a song); red once it was over 0 dB */
  const PEAK_HTML = () => `<button class="pk" data-act="peak" data-f="peak" title="${esc(tr('card.peak_hint'))}" aria-label="${esc(tr('card.peak_hint'))}">-∞</button>`;
  function notePeak(st, lv) {
    const p = Math.max(lv[0] || 0, lv[1] || 0);
    if (!st || !(p > (st.peak || 0))) return;
    st.peak = p;
    // (to a tenth; a level just under 0 is "0.0", not "-0.0")
    const db = Math.round(200 * Math.log10(p)) / 10 || 0;
    put(st.pk, db < FADER_MIN ? '-∞' : (db > 0 ? '+' : '') + db.toFixed(1));
    st.pk.classList.toggle('over', p >= 0.999);
  }
  function clearPeak(st) { st.peak = 0; put(st.pk, '-∞'); st.pk.classList.remove('over'); }
  const FADER_MARKS = [6, 0, -6, -12, -24, -36, -48, -60];

  function buildSelfStrip() {
    const el = h(`
      <article class="strip self" data-id="self">
        <button class="lat q-accent" data-act="local"><i class="dot"></i><span class="t" data-f="local"></span></button>
        <div class="knob-box"><div class="knob gain" data-f="gain"><div class="knob-face" data-f="knob"></div><input type="range" min="-24" max="24" step="0.5" value="0" data-act="trim"></div><span class="knob-val" data-f="trim"></span></div>
        <div class="msr">
          <button class="ms mic" data-act="mute">M</button>
          <button class="ms mon" data-act="monitor">MON</button>
          <button class="ms r" data-act="rec" title="${esc(tr('card.include_recording_only'))}" aria-label="${esc(tr('card.include_recording_only'))}"><i></i></button>
        </div>
        <div class="lane">
          ${PEAK_HTML()}
          <div class="meter" data-f="meter"><i></i><i></i></div>
          <div class="scale" data-f="scale" aria-hidden="true"></div>
          <div class="fader"><input type="range" ${FADER_ATTRS} value="${faderAt(0)}" data-act="fader"></div>
          <span class="db" data-f="db"></span>
        </div>
        <button class="plate" data-act="color" title="${esc(tr('card.my_track'))}"><b class="nm" data-f="name"></b><span class="inst" data-f="inst"></span></button>
      </article>`);
    strips.set('self', { el, meter: $('[data-f=meter]', el), pk: $('[data-f=peak]', el) });
    return el;
  }

  /** what changes on my own strip and the bottom bar (the settings, my buttons) */
  /* (the narrow window of the stylesheet: there the bottom row's words give way to icons) */
  const NARROW = matchMedia('(max-width: 899px)');
  NARROW.addEventListener('change', () => { if (room) syncSelfControls(); });
  function syncSelfControls() {
    const s = backend.getSettings(), self = backend.self;
    const daw = s.connection === 'daw';
    // the bottom bar: the mic, the monitor (VST mode: my own sound through the plugin), the input
    const mic = $('#dock-mic');
    mic.classList.toggle('off', !!self.muted);
    mic.setAttribute('aria-pressed', String(!self.muted));
    mic.innerHTML = icon(self.muted ? 'mic-off' : 'mic') + `<span class="wide-label">${esc(tr('card.mic'))}</span>`;
    mic.title = (self.muted ? tr('card.muted_click_unmute') : tr('card.mute_mic')) + ' (M)';
    const mon = $('#dock-mon'), monOn = daw ? self.own !== false : !!self.monitor;
    mon.classList.toggle('on', monOn);
    mon.setAttribute('aria-pressed', String(monOn));
    mon.title = daw ? tr('card.hear_yourself_daw') : tr('card.hear_yourself_directly');
    $('#room-input-pick').hidden = daw;
    syncDawChip();
    fillInputSelect($('#room-input'), s);
    // (a device with two outputs has nothing to pick; the DAW has its own outputs)
    $('#room-output-pick').hidden = daw || (outputCount(s) <= 2 && (s.outputChannel || '1-2') === '1-2');
    fillOutputSelect($('#room-output'), s, NARROW.matches);
    const st = strips.get('self'); if (!st) return;
    const el = st.el;
    el.style.setProperty('--tc', colorOf('self'));
    put($('[data-f=local]', el), f1(backend.localMs()) + 'ms');
    $('[data-act=local]', el).title = (daw
      ? tr('card.input_output_daws') + ` · ${tr('settings.n_samples', { n: s.bufferSize })} · ${s.sampleRate / 1000}kHz`
      : tr('card.my_device_input') + ` · ${tr('settings.n_samples', { n: s.bufferSize })} · ${s.sampleRate / 1000}kHz`) +` · ${tr('card.sending')}: ${streamText(myStream())} · ${tr('card.click_audio_settings')}`;
    const m = $('[data-act=mute]', el);
    m.classList.toggle('on', !!self.muted);
    m.title = self.muted ? tr('card.muted_click_unmute') : tr('card.mute_mic');
    m.setAttribute('aria-label', m.title);
    const mo = $('[data-act=monitor]', el);
    mo.classList.toggle('on', monOn);
    mo.title = mon.title; mo.setAttribute('aria-label', mon.title);
    $('[data-act=rec]', el).classList.toggle('on', self.rec !== false);
    el.classList.toggle('rec-on', self.rec !== false);
    // the fader: how loud I go out to the others (device mode), or how loud I hear myself in
    // the DAW (VST mode); on the scale every fader and meter here has. The knob over it: the
    // input's gain, before the fader, as on a DAW's channel (the DAW has its own: none then)
    const f = $('[data-act=fader]', el);
    // (what I send ends at 0 dB: see SELF_CUT; how loud I hear myself in the DAW does not)
    const cut = daw ? 1 : SELF_CUT;
    if (f._cut !== cut) {
      f._cut = cut; f.dataset.zero = faderAt(0, cut);
      for (const bar of st.meter.children) { bar._cut = cut; bar._v = -1; }
      $('[data-f=scale]', el).innerHTML = scaleHtml(FADER_MARKS, cut);
      el.classList.toggle('to-zero', cut < 1);
    }
    const v = daw ? self.monitorDb ?? 0 : Math.min(0, self.level ?? 0);
    if (document.activeElement !== f || faderDb(f) !== v) f.value = faderAt(v, cut);
    paintRange(f);
    f.title = daw ? tr('card.how_loud_hear') : tr('card.send_level');
    f.setAttribute('aria-label', f.title);
    f.setAttribute('aria-valuetext', dbText(v) + ' dB');
    put($('[data-f=db]', el), dbText(v));
    const k = $('[data-act=trim]', el), g = self.gain || 0;
    el.classList.toggle('daw', daw);
    k.value = g; k.disabled = daw;
    k.title = tr('card.input_gain'); k.setAttribute('aria-label', k.title);
    const turn = (g / 24) * KNOB_DEG;
    $('[data-f=knob]', el).style.transform = `rotate(${turn}deg)`;
    // (its ring: filled from the top to where the knob points, either way)
    const ring = $('[data-f=gain]', el).style;
    ring.setProperty('--from', `${Math.min(0, turn)}deg`);
    ring.setProperty('--sweep', `${Math.abs(turn)}deg`);
    put($('[data-f=trim]', el), (g > 0 ? '+' : '') + (Number.isInteger(g) ? g : f1(g)) + ' dB');
    put($('[data-f=name]', el), s.name);
    put($('[data-f=inst]', el), (room?.isHost ? tr('card.host') + ' · ' : '') + (s.instrument || tr('card.add_instrument')));
    st.meter.classList.toggle('mono', myStream().channels === 1);
    i18n.fit(el);
  }
  /** VST mode, the bottom bar: the plugin's state where the input would be */
  function syncDawChip() {
    const daw = backend.getSettings().connection === 'daw';
    $('#room-daw').hidden = !daw;
    if (!daw) return;
    put($('#room-daw-text'), tr('settings.vst_link') + ' · ' + (backend._plugin ? tr('netcheck.plugin_connected') : tr('netcheck.waiting_plugin')));
    $('#room-daw-dot').className = 'dot' + (backend._plugin && !backend._pluginWaiting ? '' : ' warn');
  }

  function toggleMute() {
    backend.setSelf({ muted: !backend.self.muted });
    syncSelfControls();
    // (the recording menu says whether our sound is in the mix)
    syncRecMenu();
    toast(backend.self.muted ? tr('card.mute_mic') : tr('card.mic_2'), { kind: backend.self.muted ? 'warn' : 'ok' });
  }
  function toggleMonitor() {
    // VST mode: your own sound through the plugin; else the app's software monitor
    if (backend.getSettings().connection === 'daw') backend.setSelf({ own: backend.self.own === false });
    else backend.setSelf({ monitor: !backend.self.monitor });
    syncSelfControls();
  }
  $('#dock-mic').addEventListener('click', toggleMute);
  $('#dock-mon').addEventListener('click', toggleMonitor);

  function addPeer(p, announce = false) {
    peers.set(p.id, p);
    slotOf(p.id);
    const el = h(`
      <article class="strip" data-id="${esc(p.id)}">
        <button class="lat" data-act="lat" title="${esc(tr('card.connection_latency_details'))}"><i class="dot"></i><span class="t" data-f="total"></span><span data-f="warn" hidden>${icon('alert')}</span></button>
        <div class="knob-box"><div class="knob" title="${esc(tr('card.pan'))}"><div class="knob-face" data-f="knob"></div><input type="range" min="-100" max="100" step="1" value="${p.pan}" data-act="pan" aria-label="${esc(tr('card.pan'))}"></div><span class="knob-val" data-f="pan"></span></div>
        <div class="msr">
          <button class="ms m" data-act="mute" title="${esc(tr('card.mute_silence_person'))}" aria-label="${esc(tr('card.mute_silence_person'))}">M</button>
          <button class="ms s" data-act="solo" title="${esc(tr('card.solo_hear_only'))}" aria-label="${esc(tr('card.solo_hear_only'))}">S</button>
          <button class="ms r" data-act="rec" title="${esc(tr('card.include_recording_only'))}" aria-label="${esc(tr('card.include_recording_only'))}"><i></i></button>
        </div>
        <div class="lane">
          ${PEAK_HTML()}
          <div class="meter" data-f="meter"><i></i><i></i></div>
          <div class="scale" aria-hidden="true">${scaleHtml(FADER_MARKS)}</div>
          <div class="fader"><input type="range" ${FADER_ATTRS} value="${faderAt(p.volume)}" data-act="vol" title="${esc(tr('card.vol'))}" aria-label="${esc(tr('card.vol'))}"></div>
          <span class="db" data-f="vol"></span>
        </div>
        <button class="plate" data-act="color" draggable="true" title="${esc(tr('card.drag_or_color'))}"><b class="nm" data-f="name"></b><span class="inst" data-f="inst"></span></button>
      </article>`);
    strips.set(p.id, { el, meter: $('[data-f=meter]', el), pk: $('[data-f=peak]', el) });
    placeStrip(el, p.name);
    $$('input[type=range]', el).forEach(paintRange);
    updatePeer(p);
    if (announce) { const m = tr('card.name_joined', { name: p.name }); sysMsg(m); toast(m, { kind: 'ok' }); }
    updateRoomChrome();
  }

  function removePeer(id) {
    const p = peers.get(id), st = strips.get(id);
    peers.delete(id); strips.delete(id);
    if (popFor === id) closePop();
    if (colorPopFor === id) closeColorPop();
    if (st) { st.el.classList.add('leaving'); setTimeout(() => st.el.remove(), 250); }
    if (p) sysMsg(tr('card.name_left', { name: p.name }));
    setTimeout(updateRoomChrome, 260);
  }

  function updatePeer(p) {
    peers.set(p.id, p);
    const st = strips.get(p.id); if (!st) return;
    const el = st.el;
    el.style.setProperty('--tc', colorOf(p.id));
    put($('[data-f=name]', el), p.name);
    put($('[data-f=inst]', el), (p.isHost ? tr('card.host') + ' · ' : '') + (p.instrument || ''));
    putAttr($('.plate', el), 'aria-label', `${p.name} · ${tr('card.drag_or_color')}`);
    const connecting = p.connected === false;
    // until the round trip and the stream's timing are measured the figure is an estimate
    const [qc, ql] = connecting ? ['idle', tr('card.connecting')] : p.measured === false ? ['idle', tr('card.measuring')] : quality(p.total);
    const chip = $('[data-act=lat]', el);
    putAttr(chip, 'class', 'lat q-' + qc + (chip.classList.contains('active') ? ' active' : ''));
    put($('[data-f=total]', el), connecting || p.measured === false ? ql : `${f1(p.total)}ms`);
    const issues = [p.conn.link === 'wifi' && 'Wi-Fi', p.loss >= 1 && tr('card.loss_n', { n: f1(p.loss) }), p.outageMs > 0 && tr('card.brief_dropout')].filter(Boolean);
    $('[data-f=warn]', el).hidden = !issues.length;
    putAttr(chip, 'title', `P2P${p.conn.ipv6 ? ' · IPv6' : ''} · ${tr('card.latency')} ${f1(p.total)} ms (${ql})`
      + (issues.length ? ' · ' + issues.join(' · ') : '') + ' · ' + tr('card.click_details'));
    put($('[data-f=vol]', el), dbText(p.volume));
    put($('[data-f=pan]', el), panText(p.pan));
    $('[data-f=knob]', el).style.transform = `rotate(${(p.pan / 100) * KNOB_DEG}deg)`;
    const vol = $('[data-act=vol]', el), pan = $('[data-act=pan]', el);
    if (document.activeElement !== vol && faderDb(vol) !== p.volume) { vol.value = faderAt(p.volume); paintRange(vol); }
    putAttr(vol, 'aria-valuetext', dbText(p.volume) + ' dB');
    if (document.activeElement !== pan && +pan.value !== p.pan) pan.value = p.pan;
    $('[data-act=mute]', el).classList.toggle('on', !!p.mute);
    $('[data-act=solo]', el).classList.toggle('on', !!p.solo);
    $('[data-act=rec]', el).classList.toggle('on', p.rec !== false);
    el.classList.toggle('rec-on', p.rec !== false);
    el.classList.toggle('away', connecting);
    st.meter.classList.toggle('mono', p.stream?.channels === 1);
  }

  function updateDim() {
    const anySolo = [...peers.values()].some((p) => p.solo);
    peers.forEach((p) => strips.get(p.id)?.el.classList.toggle('dim', !!p.mute || (anySolo && !p.solo)));
  }

  /** The strips as wide as fit the window (64-132), the rows as tall (40-72; 58 at least
   *  when narrow, where each row holds its meter over its volume). Looked at again whenever
   *  the people, the window or the view change. */
  function fitStage() {
    if (!room) return;
    const stage = $('#stage'), n = peers.size + 1;
    if (stage.classList.contains('mixer')) {
      // (a strip is its width + 14 of padding and border, 4 between two; the stage around
      // them, mine set apart, takes 69)
      const w = stage.clientWidth;
      const sw = clamp(Math.floor((w - 69 - 4 * Math.max(0, n - 2)) / n) - 14, 64, 132);
      stage.style.setProperty('--strip-w', sw + 'px');
      stage.style.setProperty('--meter-w', (sw >= 100 ? 8 : 6) + 'px');
      stage.style.setProperty('--name-size', (sw >= 100 ? 14 : 12) + 'px');
    } else {
      // (a row is its height + 2 of border + 4 below it)
      const rh = clamp(Math.floor((stage.clientHeight - 24) / n) - 6, innerWidth < 900 ? 58 : 40, 72);
      stage.style.setProperty('--row-h', rh + 'px');
      stage.style.setProperty('--meter-h', (rh >= 60 ? 4 : 3) + 'px');
      stage.style.setProperty('--name-size', (rh >= 60 ? 14 : 12) + 'px');
    }
    // the labels for their size now (also the first time the room shows: this runs whenever
    // the stage changes size, and before that the room is hidden and measures 0)
    i18n.fit(stage);
  }
  // (the stage's own size: the window, the chat panel opening; and the window itself, which
  // is also heard of while nothing is being drawn)
  new ResizeObserver(() => { if (room) fitStage(); }).observe($('#stage'));
  // (a moment later: at the event itself the page is not always laid out at the new size yet)
  let fitTimer = 0;
  window.addEventListener('resize', () => { clearTimeout(fitTimer); fitTimer = setTimeout(() => { if (room) fitStage(); }, 60); });
  function updateRoomChrome() {
    if (!room) return;
    const count = peers.size + 1;
    const open = room.open !== false;
    $('#room-count').textContent = `${count}/${room.maxPeers}`;
    const code = $('#room-code');
    code.textContent = open ? fmtCode(room.code) : tr('card.code_off');
    $('#btn-room').classList.toggle('closed', !open);
    if (roomPanel.classList.contains('open')) fillRoomPanel();
    const box = $('#stage-others');
    let slot = $('.invite-slot', box);
    if (slot && !open) { slot.remove(); slot = null; }
    if (open && count < room.maxPeers) {
      if (!slot) {
        slot = h(`<button class="invite-slot">${icon('user-plus')}<span>${esc(tr('card.invite_friends'))}</span><span class="mono">${esc(fmtCode(room.code))}</span></button>`);
        slot.addEventListener('click', openInvite);
        box.append(slot);
      }
    } else slot?.remove();
    syncSelfControls();
    fitStage();
    updateDim();
  }

  /* ── on the stage (delegated) ── */
  const stage = $('#stage');
  stage.addEventListener('input', (e) => {
    const t = e.target, act = t.dataset.act; if (!act) return;
    const id = t.closest('.strip').dataset.id;
    if (t.type === 'range') paintRange(t);
    // (a level moved: the highest it went before says nothing of what it is now)
    if (act === 'vol' || act === 'fader' || act === 'trim') clearPeak(strips.get(id));
    if (id === 'self') {
      if (act === 'fader') {
        if (backend.getSettings().connection === 'daw') backend.setSelf({ monitorDb: faderDb(t) });
        else backend.setSelf({ level: faderDb(t) });
        syncSelfControls();
      }
      if (act === 'trim') { backend.setSelf({ gain: +t.value }); syncSelfControls(); }
      return;
    }
    const p = peers.get(id); if (!p) return;
    // (shown at once: the figures that confirm it come back a moment later)
    if (act === 'vol') { p.volume = faderDb(t); backend.setPeer(id, { volume: p.volume }); }
    if (act === 'pan') { p.pan = +t.value; backend.setPeer(id, { pan: p.pan }); }
    updatePeer(p);
  });
  $('#room-input').addEventListener('change', (e) => backend.updateSettings({ inputChannel: e.target.value }));
  $('#room-output').addEventListener('change', (e) => backend.updateSettings({ outputChannel: e.target.value }));
  stage.addEventListener('dblclick', (e) => {
    const t = e.target; if (t.type !== 'range') return;
    // (a fader's 0 dB is not its slider's 0)
    t.value = t.dataset.zero || 0;
    t.dispatchEvent(new Event('input', { bubbles: true }));
  });
  stage.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-act]'); if (!b) return;
    const id = b.closest('.strip')?.dataset.id, act = b.dataset.act; if (!id) return;
    if (act === 'color') { colorPopFor === id ? closeColorPop() : openColorPop(id, b); return; }
    if (act === 'peak') { clearPeak(strips.get(id)); return; }
    if (id === 'self') {
      if (act === 'mute') toggleMute();
      if (act === 'monitor') toggleMonitor();
      if (act === 'rec') { backend.setSelf({ rec: backend.self.rec === false }); syncSelfControls(); }
      if (act === 'local') openSettings('audio');
      return;
    }
    const p = peers.get(id); if (!p) return;
    if (act === 'mute') { p.mute = !p.mute; backend.setPeer(id, { mute: p.mute }); }
    if (act === 'solo') { p.solo = !p.solo; backend.setPeer(id, { solo: p.solo }); }
    if (act === 'rec') { p.rec = p.rec === false; backend.setPeer(id, { rec: p.rec }); }
    if (act === 'lat') { popFor === id ? closePop() : openPop(id, b); return; }
    updatePeer(p);
    updateDim();
  });

  /* ── the pan knob, the faders and the master: a click picks one and changes nothing (it
     then follows the wheel and the arrow keys); it moves by dragging, by how far the
     pointer went, not to where the pointer is. As plain sliders they jumped to wherever
     they were clicked: a pan thrown to one side, a volume to the top, by a stray click.

     - a fader goes with the pointer: its whole range over its own length, up in the mixer,
       to the right in the tracks view and for the master;
     - the knob has no length: up or to the right is right, its whole way in 400 px;
     - with Shift, a quarter of that. ── */
  const KNOB_TRAVEL = 400, DRAG_FINE = 4, DRAG_SLACK = 3;
  const DRAGGED = '[data-act=pan], [data-act=trim], [data-act=vol], [data-act=fader], #master-vol';
  document.addEventListener('pointerdown', (e) => {
    const t = e.target;
    if (!(t instanceof HTMLInputElement) || t.type !== 'range' || !t.matches(DRAGGED) || e.button !== 0 || t.disabled) return;
    // (no jump to the place clicked: the slider's own handling is kept out)
    e.preventDefault();
    t.focus();
    const knob = t.dataset.act === 'pan' || t.dataset.act === 'trim';
    const upright = !knob && !!t.closest('.stage.mixer');
    const box = t.getBoundingClientRect();
    // (a fader's thumb stops half its size short of either end)
    const travel = knob ? KNOB_TRAVEL : Math.max(40, (upright ? box.height : box.width) - 12);
    const [min, max, step] = [+t.min, +t.max, +t.step || 1];
    const marked = knob ? t.closest('.knob') : t;
    let from = +t.value, x = e.clientX, y = e.clientY, moved = false, fine = e.shiftKey;
    const move = (ev) => {
      const [dx, dy] = [ev.clientX - x, y - ev.clientY];
      let by = knob ? dx + dy : upright ? dy : dx;
      if (!moved && Math.abs(by) < DRAG_SLACK) return;
      if (!moved) { moved = true; marked.classList.add('turning'); }
      // (Shift pressed or let go on the way: from where it stands, at the other pace)
      if (ev.shiftKey !== fine) { from = +t.value; x = ev.clientX; y = ev.clientY; fine = ev.shiftKey; by = 0; }
      const raw = from + (by / travel) * (max - min) / (fine ? DRAG_FINE : 1);
      const v = clamp(Math.round(raw / step) * step, min, max);
      if (v === +t.value) return;
      t.value = v;
      t.dispatchEvent(new Event('input', { bubbles: true }));
    };
    const done = () => {
      marked.classList.remove('turning');
      t.removeEventListener('pointermove', move);
      t.removeEventListener('pointerup', done);
      t.removeEventListener('pointercancel', done);
      if (moved) t.dispatchEvent(new Event('change', { bubbles: true }));
    };
    try { t.setPointerCapture(e.pointerId); } catch { /* fine without */ }
    t.addEventListener('pointermove', move);
    t.addEventListener('pointerup', done);
    t.addEventListener('pointercancel', done);
  });

  /* ── the others' order: a name plate dragged to another place ── */
  let dragId = null;
  const clearDrop = () => $$('#stage .drop-before, #stage .drop-after').forEach((s) => s.classList.remove('drop-before', 'drop-after'));
  stage.addEventListener('dragstart', (e) => {
    const plate = e.target.closest?.('.plate[draggable=true]'); if (!plate) return;
    dragId = plate.closest('.strip').dataset.id;
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', dragId);
    strips.get(dragId)?.el.classList.add('dragging');
    closePop(); closeColorPop();
  });
  stage.addEventListener('dragover', (e) => {
    if (!dragId) return;
    const s = e.target.closest('#stage-others .strip'); if (!s || s.dataset.id === dragId) return;
    e.preventDefault();
    const all = $$('#stage-others .strip');
    const after = all.indexOf(strips.get(dragId)?.el) < all.indexOf(s);
    if (!s.classList.contains(after ? 'drop-after' : 'drop-before')) { clearDrop(); s.classList.add(after ? 'drop-after' : 'drop-before'); }
  });
  stage.addEventListener('drop', (e) => {
    if (!dragId) return;
    e.preventDefault();
    const s = e.target.closest('#stage-others .strip'), el = strips.get(dragId)?.el;
    if (s && el && s !== el) { s.classList.contains('drop-after') ? s.after(el) : s.before(el); saveOrder(); }
    clearDrop();
  });
  stage.addEventListener('dragend', () => { strips.get(dragId)?.el.classList.remove('dragging'); dragId = null; clearDrop(); });

  /* ── backend events ── */
  backend.on('peer-joined', ({ peer, silent }) => { if (room) { addPeer(peer, !silent); adviseQuality(); } });
  backend.on('peer-left', ({ id }) => removePeer(id));
  // the host put us out
  backend.on('kicked', () => {
    if (!room) return;
    leaveRoom(); // (put out: it would not let us back in, so not offered again)
    toast(tr('card.host_removed_room'), { kind: 'warn' });
  });
  backend.on('stats', ({ peers: list }) => {
    // settings screen: the real buffer as the device runs it
    noteWaitingPlugin();
    if ($('#modal-settings').classList.contains('open')) { syncBuffer(backend.getSettings()); syncPacket(backend.getSettings()); syncPluginStatus(); }
    // the home screen's status line follows the plugin as it connects / goes away
    if (!room) { renderHomeStatus(); return; }
    noteFeedback(!!backend._feedback);
    syncDawChip();
    // our own buffers as the device really runs (changes with the ASIO panel)
    const self = strips.get('self');
    if (self) put($('[data-f=local]', self.el), f1(backend.localMs()) + 'ms');
    list.forEach(updatePeer);
    updateDim();
    if (popFor) updatePop();
  });
  const setMeterEl = $('#set-meter'), settingsModal = $('#modal-settings'), masterMeter = $('#master-meter');
  // (the settings' bars end at 0 dB, as my own strip does: an input at full scale fills them)
  setMeterEl.children[0]._cut = SELF_CUT;
  // the meters are asked for only while some are on screen: a room, or the settings
  backend.levelsWanted = () => !!room || settingsModal.classList.contains('open');
  backend.on('levels', (lv) => {
    // nobody is looking (minimized): nothing to draw
    if (document.hidden) return;
    const now = performance.now();
    if (room) {
      const me = strips.get('self');
      setMeter(me?.meter, lv.self, now);
      notePeak(me, lv.self);
      for (const id in lv.peers) {
        const st = strips.get(id); if (!st) continue;
        setMeter(st.meter, lv.peers[id], now);
        notePeak(st, lv.peers[id]);
      }
      if (lv.master) setMeter(masterMeter, lv.master, now);
    }
    if (settingsModal.classList.contains('open')) {
      meterBar(setMeterEl.children[0], Math.max(lv.self[0], lv.self[1]), now);
      // by channel number
      (lv.inputs || []).forEach((v, i) => { const bar = chBars.get(i + 1); if (bar) meterBar(bar, v, now); });
    }
  });
  backend.on('chat', (m) => addMsg(m));
  // the app's own messages (host changed, someone dropped, code turned off…): always in the
  // chat log, and as a toast when the chat panel is closed so they are not missed
  backend.on('notice', ({ text }) => {
    if (room) sysMsg(text);
    if (!room || !chatOpen()) toast(text);
  });
  // room-level changes (e.g. the host left and someone else became host)
  backend.on('room', (r) => {
    // (another room's: one left, or one whose answer has not come yet)
    if (!room || (r.session != null && r.session !== room.session)) return;
    room.isHost = r.isHost;
    room.safetyCode = r.safetyCode;
    room.safetyBehind = r.safetyBehind || [];
    // code, on/off and size can change (host settings, a new host, a new code)
    if (r.code && r.code !== room.code) {
      room.code = r.code;
      $('#stage-others .invite-slot')?.remove();
    }
    if (r.open !== undefined) room.open = r.open;
    // the room's own time, as the host tells it (the clock reads it every second)
    if (r.startedAt) room.startedAt = r.startedAt;
    if (r.maxPeers) room.maxPeers = r.maxPeers;
    if (r.inviteUrl) room.inviteUrl = r.inviteUrl;
    if ($('#modal-invite').classList.contains('open')) fillRoomPanel();
    renderSafety();
    // the people are the room's as the app has it: a card with nobody to it goes, and
    // someone without a card gets one (their coming or going was told while this page was
    // not in the room yet: see `enterRoom`)
    const here = new Set(r.peers.map((p) => p.id));
    for (const id of [...peers.keys()]) if (!here.has(id)) removePeer(id);
    r.peers.forEach((p) => {
      const prev = peers.get(p.id);
      if (!prev) { addPeer(p, true); adviseQuality(); return; }
      prev.isHost = p.isHost; prev.name = p.name; prev.instrument = p.instrument;
      updatePeer(prev);
    });
    updateRoomChrome();
  });
  backend.on('settings', () => { syncSelfControls(); syncSettings(); renderHomeStatus(); syncHomeProfile(); applyTheme(); syncIdleEngine(false); });

  /* ── latency popover ── */
  const pop = $('#lat-pop');
  let popFor = null, popAnchor = null, kickTimer = 0;

  function openPop(id, anchor) {
    closePop(); closeColorPop();
    popFor = id; popAnchor = anchor;
    anchor.classList.add('active');
    const p = peers.get(id);
    pop.style.setProperty('--tc', colorOf(id));
    pop.innerHTML = `
      <div class="pop-head"><span class="bar"></span><div class="who"><b>${esc(p.name)}</b><span data-f="sub"></span></div><span class="spacer"></span><button class="ibtn sm bare" data-pop="close" title="${esc(tr('room.close'))}" aria-label="${esc(tr('room.close'))}">${icon('x')}</button></div>
      <div class="pop-total"><span class="n" data-f="total"></span><span class="u">ms</span><span class="lat-q" data-f="q"></span></div>
      <div class="lat-bar"><div class="lat-fill" data-f="bar"></div></div>
      <div class="legend" data-f="legend"></div>
      <div class="pop-sep"></div>
      <dl class="kv">
        <dt>${tr('latency.path')}</dt><dd data-f="path"></dd>
        <dt>${tr('latency.link')}</dt><dd data-f="link"></dd>
        <dt>${tr('card.sending')}</dt><dd data-f="stream"></dd>
        <dt>${tr('latency.security')}</dt><dd data-f="sec"></dd>
        <dt>${tr('latency.round_trip_rtt')}</dt><dd data-f="rtt" class="num"></dd>
        <dt>${tr('latency.packet_loss')}</dt><dd data-f="loss" class="num"></dd>
      </dl>
      <div class="tip" data-f="tip" hidden></div>
      <div class="pop-sep"></div>
      <div class="pop-row">
        <div><div class="jb-title">${tr('settings.jitter_buffer')}</div><div class="note" data-f="jb-note"></div></div>
        <div class="stepper">
          <button class="ibtn sm" data-pop="dec" title="${esc(tr('dialog.fewer'))}" aria-label="${esc(tr('dialog.fewer'))}">${icon('minus')}</button>
          <span class="num" data-f="jb"></span>
          <button class="ibtn sm" data-pop="inc" title="${esc(tr('dialog.more'))}" aria-label="${esc(tr('dialog.more'))}">${icon('plus')}</button>
          <button class="btn sm chip" data-pop="auto">${tr('latency.auto')}</button>
        </div>
      </div>
      <div data-f="kick" hidden>
        <div class="pop-sep" style="margin-bottom:12px"></div>
        <div class="pop-row"><span class="note">${esc(tr('card.removed_cant_return'))}</span><button class="btn sm danger" data-pop="kick">${esc(tr('card.remove'))}</button></div>
      </div>`;
    pop.classList.add('open');
    updatePop();
    placePop();
  }
  function placePop() {
    if (!popAnchor) return;
    const r = popAnchor.getBoundingClientRect(), pw = pop.offsetWidth, ph = pop.offsetHeight;
    let left = r.left + r.width / 2 - pw / 2, top = r.bottom + 8;
    if (top + ph > innerHeight - 12) {
      // not enough room below → open beside the strip so it never covers its own one
      const s = popAnchor.closest('.strip').getBoundingClientRect();
      top = s.top;
      left = s.right + 10 + pw <= innerWidth - 12 ? s.right + 10 : s.left - pw - 10;
    }
    pop.style.left = clamp(left, 12, innerWidth - pw - 12) + 'px';
    pop.style.top = clamp(top, 12, innerHeight - ph - 12) + 'px';
  }
  /** "24bit · 48 kHz · 스테레오 · 패킷 64": what someone sends (as their packets say) */
  function streamText(st) {
    if (!st || !st.bits) return '';
    const khz = st.sampleRate ? `${st.sampleRate % 1000 ? (st.sampleRate / 1000).toFixed(1) : st.sampleRate / 1000} kHz` : '';
    return [`${st.bits}bit`, khz, st.channels === 1 ? tr('latency.mono') : tr('latency.stereo'), st.packetFrames ? tr('latency.packet_n', { n: st.packetFrames }) : ''].filter(Boolean).join(' · ');
  }
  /** the same for what we send ourselves, from our settings */
  function myStream() {
    const s = backend.getSettings();
    const daw = s.connection === 'daw';
    return { bits: s.quality === 'pcm16' ? 16 : 24, channels: daw || s.inputChannel.includes('-') ? 2 : 1, sampleRate: s.sampleRate, packetFrames: backend.packetFrames() };
  }
  function updatePop() {
    const p = peers.get(popFor); if (!p) return closePop();
    const b = p.breakdown, [qc, ql] = p.measured === false ? ['accent', tr('card.measuring')] : quality(p.total);
    const n = $('[data-f=total]', pop); n.textContent = f1(p.total); n.className = 'n q-' + qc;
    const q = $('[data-f=q]', pop); q.textContent = ql; q.className = 'lat-q q-' + qc;
    put($('[data-f=sub]', pop), [p.instrument, tr('latency.p2p_direct') + (p.conn.link === 'wifi' ? ' · Wi-Fi' : '')].filter(Boolean).join(' · '));
    paintBar($('[data-f=bar]', pop), b, p.total);
    $('[data-f=legend]', pop).innerHTML = SEG.filter(([k]) => b[k] > 0)
      // (a peer in DAW mode: its input is the DAW's block, without the DAW's own device)
      .map(([k, l, c]) => `<div class="legend-row"><i style="background:${c}"></i><span>${tr(k === 'inBuf' && p.stream?.daw ? 'latency.input_daw' : l)}</span><span class="v">${f1(b[k])} ms</span></div>`).join('');
    $('[data-f=path]', pop).textContent = tr('latency.p2p_direct') + (p.conn.ipv6 ? ' · IPv6' : ' · ' + tr('latency.hole_punching'));
    $('[data-f=link]', pop).innerHTML = { wifi: '<span class="q-warn">Wi-Fi</span>', wired: tr('latency.wired') }[p.conn.link] || tr('latency.unknown');
    $('[data-f=stream]', pop).textContent = streamText(p.stream) || tr('latency.checking');
    $('[data-f=sec]', pop).innerHTML = p.conn.encrypted
      // (with ML-KEM: the keys are safe from a quantum computer later; a member on a
      // version before 0.11 has none)
      ? (p.conn.cipher?.startsWith('AES') ? 'AES-256' : 'ChaCha20') + (p.conn.pq ? ' · ML-KEM-768' : '')
      : '<span class="q-warn">' + tr('latency.exchanging_keys') + '</span>';
    $('[data-f=rtt]', pop).textContent = p.rtt > 0 ? f1(p.rtt) + ' ms' : tr('card.measuring');
    $('[data-f=loss]', pop).textContent = f1(p.loss) + ' %';
    const tip = $('[data-f=tip]', pop);
    const khz = (hz) => `${hz % 1000 ? (hz / 1000).toFixed(1) : hz / 1000} kHz`;
    const tipText = p.rateFar
      // (further apart than the jitter buffer reads: it plays off pitch)
      ? tr('latency.rates_too_far', { name: p.name, theirs: khz(p.stream?.sampleRate || 0), ours: khz(p.ourRate || 0) })
      : p.outageMs > 0
        // the stream stopped for a moment (not loss: more buffer would not have helped)
        ? tr('latency.connection_dropped_moment', { dur: p.outageMs >= 1000 ? tr('latency.n_s', { n: f1(p.outageMs / 1000) }) : Math.round(p.outageMs) + 'ms', name: p.name })
      : p.conn.link === 'wifi' && b.jitter - (p.jitterIfWired ?? b.jitter) >= 0.5
        // compared with what the same stream would need on a wired link
        ? tr('latency.name_wi_fi', { name: p.name, ms: f1(b.jitter - p.jitterIfWired) })
        : p.conn.link === 'wifi'
        ? tr('latency.name_wi_fi_steady', { name: p.name })
        : p.loss > 1 ? tr('latency.lots_packet_loss') : '';
    tip.hidden = !tipText;
    if (tipText) tip.innerHTML = icon('alert') + `<span>${esc(tipText)}</span>`;
    $('[data-f=jb]', pop).textContent = (+p.packets).toFixed(1);
    // (what really sets it: the card by hand, manual for everyone in the settings, or auto)
    const mode = p.jitterMode || (p.jitterAuto ? 'auto' : 'peer');
    const chip = $('[data-pop=auto]', pop);
    chip.classList.toggle('on', p.jitterAuto);
    chip.textContent = mode === 'room' ? tr('latency.follow_settings') : tr('latency.auto');
    // (the target itself: the jitter part above is the time the sound waits here, which
    // the two ends' buffer sizes move a little)
    const target = { n: (+p.packets).toFixed(1), ms: f1(p.jitterTargetMs ?? b.jitter) };
    $('[data-f=jb-note]', pop).textContent = mode === 'auto' ? tr('latency.auto_n_packets', target)
      : mode === 'room' ? tr('latency.manual_all_n_packets', target)
      : tr('latency.manual_auto_would', { n: (+p.autoPackets).toFixed(1) });
    // only the host can put people out (asked once more: the button says so for a moment)
    $('[data-f=kick]', pop).hidden = !room?.isHost;
  }
  // (the app's MAX_TARGET_PACKETS)
  const MAX_PEER_PACKETS = 512;
  function closePop() {
    pop.classList.remove('open');
    popAnchor?.classList.remove('active');
    popFor = null; popAnchor = null;
    clearTimeout(kickTimer);
  }
  pop.addEventListener('click', (e) => {
    const b = e.target.closest('[data-pop]'); if (!b || !popFor) return;
    const p = peers.get(popFor);
    // manual sizes are whole packets, up to what the automatic size can reach
    const whole = Math.min(MAX_PEER_PACKETS, Math.max(1, Math.round(p.packets)));
    if (b.dataset.pop === 'close') return closePop();
    if (b.dataset.pop === 'auto') backend.setPeer(popFor, { jitterAuto: !p.jitterAuto, jitterPackets: whole });
    if (b.dataset.pop === 'dec') backend.setPeer(popFor, { jitterAuto: false, jitterPackets: Math.max(1, whole - 1) });
    if (b.dataset.pop === 'inc') backend.setPeer(popFor, { jitterAuto: false, jitterPackets: Math.min(MAX_PEER_PACKETS, whole + 1) });
    if (b.dataset.pop === 'kick') {
      if (!b.classList.contains('arm')) {
        b.classList.add('arm');
        b.textContent = tr('card.press_again_remove');
        kickTimer = setTimeout(() => { b.classList.remove('arm'); b.textContent = tr('card.remove'); }, 2500);
      } else {
        backend.kickPeer(popFor);
        closePop();
      }
    }
  });
  document.addEventListener('pointerdown', (e) => {
    if (popFor && !pop.contains(e.target) && !popAnchor?.contains(e.target)) closePop();
  });
  window.addEventListener('resize', placePop);
  window.addEventListener('resize', () => { for (const id of ['metro-menu', 'rec-menu']) if (!$('#' + id).hidden) keepMenuInside($('#' + id)); });
  stage.addEventListener('scroll', closePop);
  $('#stage-others').addEventListener('scroll', closePop);

  /* ── a track's colour (and, on my own, my name and instrument) ── */
  const colorPop = h('<div class="pop color-pop" role="dialog"></div>');
  document.body.append(colorPop);
  let colorPopFor = null;
  function closeColorPop() { colorPop.classList.remove('open'); colorPopFor = null; }
  function openColorPop(id, anchor) {
    closePop();
    colorPopFor = id;
    const me = id === 'self', s = backend.getSettings(), cur = colorOf(id);
    const title = me ? tr('card.my_track') : tr('color.track_of', { name: nameOf(id) });
    colorPop.setAttribute('aria-label', title);
    colorPop.innerHTML = `<div class="color-title">${esc(title)}</div>`
      + (me ? `<div class="me-edit">
          <label><span>${esc(tr('input.name'))}</span><input class="input" data-me="name" maxlength="12" autocomplete="off" spellcheck="false" value="${esc(s.name || '')}" placeholder="${esc(tr('home.pick_name'))}"></label>
          <label><span>${esc(tr('home.instrument'))}</span><input class="input" data-me="instrument" maxlength="12" autocomplete="off" spellcheck="false" value="${esc(s.instrument || '')}" placeholder="${esc(tr('home.e_g_guitar'))}"></label>
        </div><div class="hr"></div>` : '')
      + `<div class="swatches">${PALETTE.map((c, i) => `<button class="swatch${c === cur ? ' on' : ''}" type="button" data-color="${c}" style="--c:${c}" title="${esc(tr(PALETTE_NAMES[i]))}" aria-label="${esc(tr(PALETTE_NAMES[i]))}"></button>`).join('')}</div>`
      + `<p class="note faint">${esc(tr('color.only_here'))}</p>`;
    colorPop.classList.add('open');
    colorPopSize = innerWidth + 'x' + innerHeight;
    const a = anchor.getBoundingClientRect(), w = colorPop.offsetWidth, hgt = colorPop.offsetHeight;
    const thin = a.width < 40;
    const left = thin ? a.right + 8 : a.left + a.width / 2 - w / 2;
    const top = a.top - hgt - 8 > 8 ? a.top - hgt - 8 : a.bottom + 8;
    colorPop.style.left = `${clamp(left, 8, innerWidth - w - 8)}px`;
    colorPop.style.top = `${clamp(top, 8, innerHeight - hgt - 8)}px`;
  }
  colorPop.addEventListener('click', (e) => {
    const sw = e.target.closest('.swatch');
    if (sw && colorPopFor) { setColor(colorPopFor, sw.dataset.color); closeColorPop(); }
  });
  // my name and instrument, as typed (everyone in the room sees them at once)
  colorPop.addEventListener('change', (e) => {
    const k = e.target.dataset.me; if (!k) return;
    const v = e.target.value.trim();
    if (k === 'name' && !v) return;
    if (v === (backend.getSettings()[k] || '')) return;
    // (my colour goes with my name)
    const c = pickedColors[nameOf('self')];
    backend.updateSettings({ [k]: v });
    if (k === 'name' && c) setColor('self', c);
    toast(k === 'name' ? tr('input.name_changed') : tr('input.instrument_changed'), { kind: 'ok' });
  });
  colorPop.addEventListener('keydown', (e) => { if (e.key === 'Enter') e.target.blur?.(); });
  document.addEventListener('pointerdown', (e) => {
    if (colorPopFor && !colorPop.contains(e.target) && !e.target.closest?.('[data-act=color]')) closeColorPop();
  });
  // (the window made another size: the place it was opened at is gone)
  let colorPopSize = '';
  window.addEventListener('resize', () => { const s = innerWidth + 'x' + innerHeight; if (s !== colorPopSize) { colorPopSize = s; closeColorPop(); } });

  /* ── mic / master / leave ── */
  const master = $('#master-vol');
  paintRange(master);
  master.addEventListener('input', () => {
    paintRange(master);
    backend.setMaster(faderDb(master));
    $('#master-val').textContent = dbText(faderDb(master)) + ' dB';
    master.setAttribute('aria-valuetext', dbText(faderDb(master)) + ' dB');
  });
  master.addEventListener('dblclick', () => { master.value = faderAt(0); master.dispatchEvent(new Event('input')); });

  let leaveArm = null;
  $('#btn-leave').addEventListener('click', () => {
    const btn = $('#btn-leave');
    const reset = () => { clearTimeout(leaveArm); leaveArm = null; btn.classList.remove('arm'); $('.leave-label', btn).textContent = tr('room.leave'); };
    if (!leaveArm) {
      btn.classList.add('arm');
      $('.leave-label', btn).textContent = tr('latency.press_again_leave');
      leaveArm = setTimeout(reset, 2500);
      return;
    }
    reset();
    // (offered again on the home screen while others are still in it; the last one out
    // leaves nothing to go back to)
    leaveRoom({ keepRecent: peers.size > 0 });
  });

  /* ── the two top-bar menus (metronome, recording) ── */
  // The main part of each button switches the thing on and off; the arrow opens its menu.
  function toggleMenu(id, force) {
    for (const other of ['metro', 'rec']) {
      const open = other === id ? (force ?? $(`#${other}-menu`).hidden) : false;
      $(`#${other}-menu`).hidden = !open;
      $(`#${other}`).classList.toggle('open', open);
      $(`#${other}-more`).setAttribute('aria-expanded', open);
      if (open) keepMenuInside($(`#${other}-menu`));
    }
  }
  /** A menu hangs from its button's left edge (the metronome's) or right edge (the
   *  recording's). In a narrow window the buttons sit on a line of their own at the left,
   *  and the recording's menu, hung from the right, reached out of the window on that
   *  side: moved over by as much as it would be cut off, either way. */
  function keepMenuInside(menu) {
    menu.style.translate = '';
    const r = menu.getBoundingClientRect(), edge = 8;
    const by = r.left < edge ? edge - r.left : r.right > innerWidth - edge ? innerWidth - edge - r.right : 0;
    if (by) menu.style.translate = `${Math.round(by)}px 0`;
  }
  const closeMenus = () => toggleMenu(null);
  const menuOpen = () => !$('#metro-menu').hidden || !$('#rec-menu').hidden;
  $('#metro-more').addEventListener('click', () => { syncMetroMenu(); syncMetroVol(); toggleMenu('metro'); });
  $('#rec-more').addEventListener('click', () => { syncRecMenu(); toggleMenu('rec'); });
  document.addEventListener('pointerdown', (e) => { if (menuOpen() && !e.target.closest('.split')) closeMenus(); });
  /** marks the button of a `.seg` whose value is `v` */
  const segSet = (seg, v) => $$('button', seg).forEach((b) => b.classList.toggle('on', b.dataset.v === String(v)));

  /* ── metronome ── */
  // The click itself is played by the audio engine, lined up across the room via the
  // server clock. This only drives the little beat light, aligned to the same start time.
  let metroOn = false, bpm = 120, beats = 4, beatTimer = null, sendTimer = null;
  // bars counted in when the metronome is turned on (kept between rooms)
  let countIn = 0;
  try { countIn = clamp(+localStorage.getItem('gachi-count-in') || 0, 0, 2); } catch { /* fine without */ }
  const sigLabel = (b) => (b === 6 ? '6/8' : `${b}/4`);
  function syncMetroMenu() {
    $('#metro-on').checked = metroOn;
    $('#bpm').value = bpm;
    segSet($('#metro-sig'), beats);
    segSet($('#metro-count'), countIn);
    $('#metro-bpm').textContent = bpm;
    $('#metro-bpm').hidden = !metroOn;
    $('#metro-toggle').title = metroOn ? tr('metro.turn_off_metronome', { bpm, sig: sigLabel(beats) }) : tr('metro.turn_metronome_whole');
  }
  /** `counted`: bars the room is being counted in with, from `startMs` */
  function setMetro(on, { send = true, startMs = null, counted = null } = {}) {
    const turnedOn = on && !metroOn;
    metroOn = on;
    $('#metro').classList.toggle('on', on);
    syncMetroMenu();
    clearTimeout(beatTimer);
    clearTimeout(sendTimer);
    if (send) backend.setMetronome({ on, bpm, beats, countIn });
    if (!on) return;
    const origin = startMs ?? Date.now();
    const period = 60000 / bpm;
    // (the room's word when it comes; until then what we asked for, when turning it on)
    const lead = (counted ?? (turnedOn && send ? countIn : 0)) * beats;
    let last = null;
    const d = $('#metro-beat');
    // (woken at each beat, not looked at a hundred times a second; each beat's time is
    // counted from the start, so the light does not drift from the click)
    const beat = () => {
      const now = Date.now();
      const n = Math.floor((now - origin) / period);
      if (n >= 0 && n !== last) {
        last = n;
        d.classList.add('flash');
        d.classList.toggle('count', n < lead);
        d.classList.toggle('down', n >= lead && (n - lead) % beats === 0);
        setTimeout(() => d.classList.remove('flash'), 90);
      }
      beatTimer = setTimeout(beat, Math.max(1, origin + (Math.max(n, -1) + 1) * period - now));
    };
    beat();
  }
  function setBpm(v) {
    bpm = clamp(Math.round(v) || 120, 30, 300);
    $('#bpm').value = bpm;
    if (!metroOn) return;
    // wait until the user stops nudging the tempo before telling the room
    setMetro(true, { send: false });
    clearTimeout(sendTimer);
    sendTimer = setTimeout(() => backend.setMetronome({ on: true, bpm, beats, countIn }), 300);
  }
  function toggleMetro() {
    setMetro(!metroOn);
    toast(metroOn ? tr('metro.metronome_bpm_bpm', { bpm, sig: sigLabel(beats) }) + (countIn ? ' · ' + tr('metro.n_bar_count', { n: countIn }) : '') + ' · ' + tr('metro.sync_everyone') : tr('metro.metronome_off'));
  }
  $('#metro-sig').addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (!b) return;
    beats = +b.dataset.v;
    syncMetroMenu();
    if (metroOn) setMetro(true); // tell the room
  });
  $('#metro-count').addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (!b) return;
    countIn = +b.dataset.v;
    try { localStorage.setItem('gachi-count-in', countIn); } catch { /* fine without */ }
    syncMetroMenu();
  });
  backend.on('metronome', (ev) => {
    // (the room's metronome comes as soon as we are connected, which can be before the
    // room is on the screen: kept until it is, or the metronome played and showed off)
    if (!room) { metroEarly = ev; return; }
    onMetronome(ev);
  });
  function onMetronome({ on, bpm: b, beats: bb, startMs, byMe, byName, countIn: counted }) {
    bpm = Math.round(b);
    if (bb) beats = bb;
    setMetro(on, { send: false, startMs, counted: counted || 0 });
    if (!byMe && byName) sysMsg(on ? tr('metro.name_set_metronome', { name: byName, bpm, sig: sigLabel(beats) }) : tr('metro.name_turned_metronome', { name: byName }));
  }
  $('#metro-toggle').addEventListener('click', toggleMetro);
  $('#metro-on').addEventListener('change', toggleMetro);
  $('#bpm-dec').addEventListener('click', () => setBpm(bpm - 1));
  $('#bpm-inc').addEventListener('click', () => setBpm(bpm + 1));
  $('#bpm').addEventListener('change', (e) => setBpm(+e.target.value));
  $('#bpm').addEventListener('wheel', (e) => { e.preventDefault(); setBpm(bpm + (e.deltaY < 0 ? 1 : -1)); }, { passive: false });
  // the click's loudness: ours alone (the same setting as in the settings window)
  const metroVolMenu = $('#metro-vol');
  metroVolMenu.addEventListener('input', () => {
    paintRange(metroVolMenu);
    $('#metro-vol-menu-val').textContent = metroVolMenu.value + '%';
    backend.updateSettings({ metronomeVolume: +metroVolMenu.value });
  });
  // a double click puts the click back at its usual loudness
  const METRO_VOL_DEFAULT = 60;
  for (const el of [metroVolMenu, $('#set-metro-vol')]) {
    el.addEventListener('dblclick', () => { el.value = METRO_VOL_DEFAULT; el.dispatchEvent(new Event('input')); });
  }
  function syncMetroVol() {
    metroVolMenu.value = backend.getSettings().metronomeVolume ?? METRO_VOL_DEFAULT; paintRange(metroVolMenu);
    $('#metro-vol-menu-val').textContent = metroVolMenu.value + '%';
  }

  /* ── recording ── */
  const rec = { on: false, start: 0, timer: null, busy: false };
  /** what the recording's files are, in words: "WAV 16bit", "FLAC 24bit" */
  function recFormatText(s = backend.getSettings()) {
    const bits = s.recFormat === 'flac' ? Math.min(24, s.recBits || 16) : (s.recBits || 16);
    return `${s.recFormat === 'flac' ? 'FLAC' : 'WAV'} ${bits === 32 ? '32bit float' : bits + 'bit'}`;
  }
  const REC_FORMATS = [['wav', 16], ['wav', 24], ['wav', 32], ['flac', 16], ['flac', 24]];
  function syncRecMenu() {
    const s = backend.getSettings();
    const format = s.recFormat === 'flac' ? 'flac' : 'wav';
    const bits = format === 'flac' ? Math.min(24, s.recBits || 16) : (s.recBits || 16);
    $('#rec-formats').innerHTML = REC_FORMATS.map(([f, b], i) => {
      const on = f === format && b === bits;
      return (i === 3 ? '<div class="menu-sep"></div>' : '')
        + `<button class="radio-row${on ? ' on' : ''}" type="button" role="menuitemradio" aria-checked="${on}" data-f="${f}" data-b="${b}" ${rec.on ? 'disabled' : ''}><i></i><span class="grow">${f.toUpperCase()} ${b === 32 ? '32bit float' : b + 'bit'}</span>${f === 'flac' ? `<span class="note">${esc(tr('rec.lossless'))}</span>` : ''}</button>`;
    }).join('');
    $('#rec-mix').checked = s.recMix !== false;
    $('#rec-mix').disabled = rec.on;
    // who is in the mix, before it is recorded: what is heard here, and our own sound as it
    // is sent (also with the monitor or our own track off; muted, in neither)
    $('#rec-mix-note').hidden = s.recMix === false;
    $('#rec-mix-note').textContent = tr('rec.mix_holds') + (backend.self.muted ? ' ' + tr('rec.mix_holds_muted') : '');
    $('#rec-menu').classList.toggle('locked', rec.on);
    // what an hour of one stereo track comes to (a mono one: half)
    const rate = s.sampleRate || 48000;
    const wav = rate * 2 * (bits / 8) * 3600;
    const size = (b) => (b >= 1e9 ? f1(b / 1e9) + ' GB' : Math.round(b / 1e6) + ' MB');
    $('#rec-note').textContent = format === 'flac'
      ? tr('rec.one_stereo_track', { size: size(wav * 0.55) })
      : tr('rec.one_stereo_track_about', { size: size(wav) });
    $('#rec-btn').title = rec.on ? tr('rec.stop_recording') : tr('rec.start_recording') + ` · ${recFormatText(s)}`;
  }
  $('#rec-formats').addEventListener('click', async (e) => {
    const b = e.target.closest('.radio-row'); if (!b || rec.on) return;
    await backend.updateSettings({ recFormat: b.dataset.f, recBits: +b.dataset.b });
    syncRecMenu();
  });
  $('#rec-mix').addEventListener('change', async (e) => { await backend.updateSettings({ recMix: e.target.checked }); syncRecMenu(); });
  $('#rec-open').addEventListener('click', () => backend.openRecordings?.().catch((e) => toast(e.message)));
  function setRecUi(on) {
    rec.on = on;
    $('#rec').classList.toggle('on', on);
    // the cards' record buttons show which tracks are being taken
    $('#stage').classList.toggle('recording', on);
    clearInterval(rec.timer);
    if (on) {
      rec.start = Date.now();
      const tick = () => { $('#rec-label').textContent = mmss(Date.now() - rec.start); };
      tick(); rec.timer = setInterval(tick, 500);
    } else {
      $('#rec-label').textContent = tr('room.record');
    }
    syncRecMenu();
  }
  /** `left`: the recording of a room left (see `leaveRoom`): told in toasts only, as the
   *  chat it would go in is gone, or another room's by now */
  function recSaved(r, left = false) {
    if (r?.error) { toast(r.error); if (room && !left) sysMsg(tr('rec.recording_stopped_e', { e: r.error })); return; }
    if (!r || r.files == null) return;
    // nothing written: no sound came the whole time (in DAW mode, the DAW processed none of
    // it: stopped). Said as saved, "0 files", it read as a recording somewhere
    if (r.files === 0) {
      const why = tr(backend.getSettings().connection === 'daw' ? 'rec.no_files_daw' : 'rec.no_files');
      toast(why, { kind: 'warn' });
      if (room && !left) sysMsg(why);
      return;
    }
    toast(tr('rec.recording_saved_n', { n: r.files }) + ` · ${recFormatText()} · ${mmss(r.seconds * 1000)}`);
    if (!room || left) {
      if (r.dropped) toast(tr('rec.disk_too_slow', { n: r.dropped }), { kind: 'warn' });
      return;
    }
    const el = h(`<div class="msg sys">${esc(tr('rec.recording_saved_n_files', { n: r.files, dir: r.dir || '' }))} <button class="link-btn" type="button">${tr('rec.open_folder')}</button></div>`);
    // (that recording's folder: where it was saved, whatever the settings say now)
    $('button', el).addEventListener('click', () => Promise.resolve(backend.openRecordings?.(r.dir)).catch((e) => toast(e.message)));
    pushMsg(el);
    if (r.dropped) sysMsg(tr('rec.disk_too_slow', { n: r.dropped }));
  }
  async function toggleRec() {
    if (rec.busy) return;
    const want = !rec.on;
    // the tracks picked on the cards (all of them unless some were switched off)
    const picked = (backend.self.rec !== false ? 1 : 0) + [...peers.values()].filter((p) => p.rec !== false).length;
    if (want && !picked) { toast(tr('rec.no_one_record')); return; }
    rec.busy = true;
    // (the room it is for: one left meanwhile is not the room on the screen when it answers)
    const at = room?.session;
    try {
      const r = await backend.setRecording(want, at);
      if (room?.session !== at) {
        // the room was left meanwhile (another one entered, maybe): a stop's files are that
        // room's, told in a toast; a start, the leaving ended it and tells it
        if (!want) recSaved(r, true);
        return;
      }
      setRecUi(want);
      // the tracks picked, and the mix: what is heard here, picked or not, and our own
      // sound as it is sent (muted: not)
      const tracks = picked === peers.size + 1 ? tr('rec.separate_track_each') : tr('rec.only_n_picked', { n: picked });
      const mix = $('#rec-mix').checked ? ' · ' + tr(backend.self.muted ? 'rec.mix_as_heard_muted' : 'rec.mix_as_heard') : '';
      if (want) toast(tr('rec.recording') + ` · ${recFormatText()} · ` + tracks + mix);
      else recSaved(r);
    } catch (e) {
      // (a start the leaving overtook: there is nothing to say of it)
      if (want && room?.session !== at) return;
      toast(e.message);
      if (!want) setRecUi(false);
    } finally {
      rec.busy = false;
    }
  }
  // the recording ended on its own: the engine restarted (settings changed), or the files
  // could not be written (a full disk)
  backend.on('recording', (r) => {
    // (one of a room left meanwhile: told in a toast, the room on the screen left as it is)
    if (r?.session != null && r.session !== room?.session) { recSaved(r, true); return; }
    setRecUi(false);
    recSaved(r);
  });
  $('#rec-btn').addEventListener('click', toggleRec);

  /* ── chat ── */
  let unread = 0;
  const chatList = $('#chat-list');
  const chatOpen = () => $('#screen-room').classList.contains('chat-open');
  function updateBadge() { const b = $('#chat-badge'); b.hidden = !unread; b.textContent = unread > 9 ? '9+' : unread; }
  function toggleChat(force) {
    const open = $('#screen-room').classList.toggle('chat-open', force);
    $('#btn-chat').classList.toggle('on', open);
    if (open) { unread = 0; updateBadge(); $('#chat-input').focus(); chatList.scrollTop = chatList.scrollHeight; }
  }
  const CHAT_KEEP = 500;
  function pushMsg(el) {
    const atBottom = chatList.scrollHeight - chatList.scrollTop - chatList.clientHeight < 40;
    chatList.append(el);
    // the latest only: a room open all day (or someone's app sending chat as fast as it is
    // taken) would otherwise grow the page without end
    while (chatList.childElementCount > CHAT_KEEP) chatList.firstElementChild.remove();
    if (atBottom) chatList.scrollTop = chatList.scrollHeight;
  }
  /** The links our sound goes out on: one to each of the others, and one more to each we
   *  send every packet twice (they told of loss: the copy is a packet as big). */
  function uploadLinks() {
    let copies = 0;
    for (const p of peers.values()) if (p.copies) copies++;
    return { others: peers.size, copies, links: peers.size + copies };
  }
  /** What we send to one person, bits per second: payload + audio header (12) + encryption
   *  (28) + IP/UDP (28) per packet. `bits`: 16 or 24 (default: the setting). */
  function streamBps(bits) {
    const s = backend.getSettings();
    const me = myStream();
    const frames = me.packetFrames || 64;
    return (frames * me.channels * ((bits || me.bits) / 8) + 68) * 8 * (s.sampleRate / frames);
  }
  /** A big room (9 people and up) while we send 24-bit: say once what it takes and that
   *  16-bit takes less. Nothing is changed for the user. */
  const BIG_ROOM = 9;
  let qualityAdvised = false;
  function adviseQuality() {
    if (!room || qualityAdvised) return;
    const others = peers.size;
    if (others + 1 < BIG_ROOM || myStream().bits !== 24) return;
    qualityAdvised = true;
    const { copies, links } = uploadLinks();
    const mbps = (bits) => f1((streamBps(bits) * links) / 1e6);
    const text = copies
      ? tr('quality.n_people_room_copies', { n: others + 1, k: copies, a: mbps(24), b: mbps(16) })
      : tr('quality.n_people_room', { n: others + 1, a: mbps(24), b: mbps(16) });
    sysMsg(text);
    if (!chatOpen()) toast(text);
  }
  function sysMsg(text) { pushMsg(h(`<div class="msg sys">${esc(text)}</div>`)); }
  function addMsg({ from, text }) {
    if (from === 'me') { pushMsg(h(`<div class="msg me" data-from="self" style="--tc:${colorOf('self')}"><span class="from">${esc(backend.getSettings().name)}</span><div class="bubble">${esc(text)}</div></div>`)); return; }
    const p = peers.get(from);
    pushMsg(h(`<div class="msg" data-from="${esc(from)}" style="--tc:${p ? colorOf(from) : 'var(--text-2)'}"><span class="from">${esc(p?.name ?? '?')}</span><div class="bubble">${esc(text)}</div></div>`));
    if (!chatOpen()) { unread++; updateBadge(); }
  }
  $('#btn-chat').addEventListener('click', () => toggleChat());
  $('#btn-chat-close').addEventListener('click', () => toggleChat(false));
  // (a narrow window: the chat lies over the room; a click beside it closes it)
  $('#chat-veil').addEventListener('click', () => toggleChat(false));
  $('#chat-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const inp = $('#chat-input'), text = inp.value.trim();
    if (!text) return;
    addMsg({ from: 'me', text }); backend.sendChat(text); inp.value = '';
  });

  /* ═══════════════════════ INVITE ═══════════════════════ */
  // https link (works in any messenger) when the app knows its server, else the app link
  const inviteLink = (c) => (room?.inviteUrl && room.code === c ? room.inviteUrl : `gachi://join/${fmtCode(c)}`);
  const roomPanel = $('#modal-invite');
  let panelCode = null;
  function openInvite() {
    if (!room) return;
    panelCode = null;
    fillRoomPanel();
    openModal('modal-invite');
  }
  /** the room panel: code, link and QR (when the code is on), code on/off, size, new code */
  function fillRoomPanel() {
    if (!room) return;
    const open = room.open !== false, c = room.code, count = peers.size + 1;
    $('#invite-open').hidden = $('#copy-row').hidden = !open;
    $('#invite-closed').hidden = open;
    $('#invite-closed').textContent = room.isHost
      ? tr('invite.room_code_off')
      : tr('invite.host_turned_room');
    if (open && panelCode !== c) {
      panelCode = c;
      $('#invite-code').textContent = fmtCode(c);
      $('#invite-link').textContent = inviteLink(c);
      const qr = $('#qr'); qr.innerHTML = '';
      // the app draws the QR itself; the browser preview falls back to qrcode.js
      Promise.resolve(backend.qrSvg?.(inviteLink(c))).catch(() => null).then((svg) => {
        if (svg) qr.innerHTML = svg;
        else if (window.QRCode) new window.QRCode(qr, { text: inviteLink(c), width: 128, height: 128, colorDark: '#111113', colorLight: '#ffffff' });
      });
    }
    roomPanel.classList.toggle('guest', !room.isHost);
    $('#rm-guest').hidden = !!room.isHost;
    $('#rm-open').checked = open;
    $('#rm-code-note').textContent = open ? tr('invite.anyone_code_join') : tr('invite.off_no_one');
    $('#rm-size').textContent = tr('invite.n', { n: room.maxPeers });
    $('#rm-size-note').textContent = tr('invite.n_here_now', { n: count }) + ' · ' + (count >= room.maxPeers ? tr('invite.full') : tr('invite.n_seats_left', { n: room.maxPeers - count }));
    $('#rm-dec').disabled = !room.isHost || room.maxPeers <= Math.max(2, count);
    $('#rm-inc').disabled = !room.isHost || room.maxPeers >= (room.maxCap || 16);
    $('#rm-new').disabled = !room.isHost || !open;
    $('#rm-open').disabled = !room.isHost;
    renderSafety();
  }
  async function setRoom(patch) {
    try {
      await backend.setRoom(patch);
      if (patch.open === false) toast(tr('invite.room_code_off_no'));
      if (patch.open === true) toast(tr('invite.room_code'));
      if (patch.newCode) toast(tr('invite.new_code_made'));
    } catch (e) {
      toast(e.message);
    }
    fillRoomPanel();
  }
  $('#rm-open').addEventListener('change', (e) => setRoom({ open: e.target.checked }));
  $('#rm-dec').addEventListener('click', () => setRoom({ maxPeers: room.maxPeers - 1 }));
  $('#rm-inc').addEventListener('click', () => setRoom({ maxPeers: room.maxPeers + 1 }));
  $('#rm-new').addEventListener('click', () => setRoom({ newCode: true }));
  // one code for the whole room, from everyone's public key
  function renderSafety() {
    const el = $('#safety-code');
    const code = room?.safetyCode;
    el.textContent = code || tr('invite.shows_once_connected');
    el.classList.toggle('pending', !code);
    // members on a version that shows another code: theirs will not match, and that is why
    const behind = room?.safetyBehind || [];
    const note = $('#safety-behind');
    note.hidden = !behind.length;
    note.textContent = behind.length ? tr('dialog.safety_behind', { names: behind.join(', ') }) : '';
  }
  $('#btn-room').addEventListener('click', openInvite);
  $('#copy-code').addEventListener('click', () => copy(fmtCode(room.code), tr('invite.code_copied')));
  $('#copy-link').addEventListener('click', () => copy(inviteLink(room.code), tr('invite.link_copied')));
  $('#copy-msg').addEventListener('click', () => copy(
    tr('invite.gachi_join_my', { name: room.name, code: fmtCode(room.code), link: inviteLink(room.code) }),
    tr('invite.invite_copied_paste')));

  /* ═══════════════════════ MODALS ═══════════════════════ */
  // (the windows open, the last opened on top: it takes the focus and the keys, and nothing
  // under it can be reached with Tab; closing it gives the focus back to where it was)
  const modals = [];
  // (a window closed some other way, e.g. by the browser preview's own script, is let go)
  const live = () => {
    for (let i = modals.length - 1; i >= 0; i--) if (!modals[i].el.classList.contains('open')) modals.splice(i, 1);
    return modals;
  };
  const topModal = () => live().at(-1)?.el || null;
  function syncInert() {
    const top = topModal();
    // (the page's own parts; not the notices, nor a drop-down list opened from the window)
    for (const n of document.body.children) {
      if (n.tagName === 'SCRIPT' || n.id === 'toasts' || n.classList.contains('cselect-list')) continue;
      n.inert = !!top && n !== top;
    }
  }
  function openModal(id) {
    closePop();
    const el = $('#' + id);
    live();
    if (!modals.some((m) => m.el === el)) modals.push({ el, back: document.activeElement });
    else modals.push(...modals.splice(modals.findIndex((m) => m.el === el), 1));
    el.classList.add('open');
    modals.forEach((m, i) => { m.el.style.zIndex = String(50 + i); });
    syncInert();
    // (the focus: the settings' tab shown, else the window's marked control, else the window
    // itself, never a button that would act on Enter)
    const first = $('.tabs button.on', el) || $$('[data-first]', el).find((x) => x.offsetParent) || $('.modal', el);
    first?.focus({ preventScroll: true });
  }
  function closeModal(el) {
    live();
    const i = modals.findIndex((m) => m.el === el);
    const wasTop = i >= 0 && i === modals.length - 1, back = i >= 0 ? modals[i].back : null;
    if (i >= 0) modals.splice(i, 1);
    el.classList.remove('open');
    el.style.zIndex = '';
    syncInert();
    if (wasTop) {
      if (back?.isConnected && back.offsetParent && !back.closest('[inert]')) back.focus({ preventScroll: true });
      else if (topModal()) $('.modal', topModal())?.focus({ preventScroll: true });
    }
    if (el.id === 'modal-settings') syncIdleEngine();
  }

  /** Outside a room the audio engine runs only while settings are open (it holds the ASIO
   *  device), except in DAW mode: there it holds no device, and it is what the gachi plugin
   *  connects to, so it stays up on the home screen too (and the plugin's state shows). */
  let idleAsked = null;
  /** `again`: ask even if the same was asked last time (a room just left: its engine is
   *  gone). Every setting changed comes through here, a slider many times a second. */
  function syncIdleEngine(again = true) {
    if (room) { idleAsked = null; return; }
    const want = backend.getSettings().connection === 'daw' || $('#modal-settings').classList.contains('open');
    if (!again && want === idleAsked) return;
    idleAsked = want;
    Promise.resolve(backend.setPreview?.(want)).catch((e) => { idleAsked = null; if (want) toast(e.message); });
  }
  /** Home screen: the device is closed there, so what its control panel changed (buffer,
   *  safe mode) is read anew when the window comes back (the panel is another window) and
   *  at start: the app opens it for a moment. At most every 4 s. */
  let lastProbe = 0;
  function probeDevice() {
    if (room || $('#modal-settings').classList.contains('open') || backend.getSettings().connection === 'daw') return;
    if (Date.now() - lastProbe < 4000) return;
    lastProbe = Date.now();
    Promise.resolve(backend.probeDevice?.()).catch(() => {});
  }
  window.addEventListener('focus', probeDevice);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) probeDevice(); });
  // no animations while nothing is drawn (see `.page-hidden` in the styles; no meters are
  // asked for then either: see `backend.levelsWanted`)
  const syncHidden = () => {
    document.documentElement.classList.toggle('page-hidden', document.hidden);
  };
  document.addEventListener('visibilitychange', syncHidden);
  syncHidden();
  new ResizeObserver(([e]) => {
    if (e.contentRect.height) document.documentElement.style.setProperty('--topbar-h', Math.round(e.target.getBoundingClientRect().height) + 'px');
  }).observe($('#screen-room .topbar'));
  $$('.modal-backdrop').forEach((bd) => {
    bd.addEventListener('pointerdown', (e) => { if (e.target === bd) closeModal(bd); });
    $$('[data-close]', bd).forEach((b) => b.addEventListener('click', () => closeModal(bd)));
  });

  /* ── input routing: every channel, pair, and mic + pair (e.g. loopback) ── */
  /* The channels of an interface that can be chosen, each with its meter (the engine's
     MAX_INPUT_METERS): more than the biggest have (64 on a MADI or Dante card, near 200 on
     the largest). It was 32 inputs and 64 outputs: on an interface with 56 inputs, those
     from the 33rd on (its digital and virtual ones) were not in the list. Not without end:
     a driver that claimed thousands would make lists of thousands. */
  const MAX_CHANNELS = 256;
  /* (more inputs than this: their meters in a box that scrolls, see `.ch-meters.many`) */
  const METERS_SHOWN = 32;
  function inputCount(s) {
    const dev = backend.getDevices().find((d) => d.id === s.device);
    return Math.max(2, Math.min(MAX_CHANNELS, dev?.inputs || 2));
  }
  /** the driver's channel names (ASIO), e.g. ['Analogue 1', …, 'Loopback 6'] */
  function inputNames(s) {
    return backend.getDevices().find((d) => d.id === s.device)?.inputNames || [];
  }
  const chName = (names, c) => names[c - 1] || tr('input.input_n', { n: c });
  /** "Loopback 1" + "Loopback 2" → "Loopback 1/2" (unnamed: "Input 1/2", or `unnamed`'s) */
  function pairName(names, c, unnamed = 'input.input_n') {
    const a = names[c - 1], b = names[c];
    if (!a || !b) return tr(unnamed, { n: `${c}/${c + 1}` });
    const ma = a.match(/^(.*?)(\d+)\s*([LR]?)$/i), mb = b.match(/^(.*?)(\d+)\s*([LR]?)$/i);
    if (ma && mb && ma[1] === mb[1]) return ma[3] && mb[3] ? `${ma[1]}${ma[2]}` : `${ma[1]}${ma[2]}/${mb[2]}`;
    // a pair named by its sides alone ("MON L", "MON R": a big interface's monitor and
    // digital pairs): "MON L/R", not both names in full
    const la = a.match(/^(.+)\s+L$/i), rb = b.match(/^(.+)\s+R$/i);
    if (la && rb && la[1] === rb[1]) return `${a}/${b.slice(-1)}`;
    // outputs named for two things at once ("Out 1/SPDIF 1", "Out 2/SPDIF 2"): by
    // what they begin with, "Out 1/2" (the picker beside the master fader is narrow)
    if (unnamed !== 'input.input_n') {
      const sa = a.match(/^(\D*?)(\d+)(?!\d)/), sb = b.match(/^(\D*?)(\d+)(?!\d)/);
      if (sa && sb && sa[1] && sa[1] === sb[1] && +sb[2] === +sa[2] + 1) return `${sa[1]}${sa[2]}/${sb[2]}`;
    }
    return `${a} / ${b}`;
  }
  function inputOptions(n, names = []) {
    const mono = [], pairs = [], mixes = [];
    for (let c = 1; c <= n; c++) mono.push([`${c}`, `${chName(names, c)} (${tr('latency.mono')})`]);
    for (let c = 1; c + 1 <= n; c += 2) pairs.push([`${c}-${c + 1}`, `${pairName(names, c)} (${tr('latency.stereo')})`]);
    // a mic on 1 or 2, plus any later stereo pair (an interface's loopback carries PC audio)
    for (const m of [1, 2]) for (let c = 3; c + 1 <= n; c += 2) mixes.push([`${m}+${c}-${c + 1}`, `${chName(names, m)} + ${pairName(names, c)}`]);
    return [[tr('latency.mono'), mono], [tr('latency.stereo'), pairs], [tr('input.mic_stereo_send'), mixes]];
  }
  function fillInputSelect(sel, s) {
    const n = inputCount(s);
    const names = inputNames(s);
    // (and the language: "(stereo)", "Input 3" are words of it)
    const key = `${i18n.lang}|${s.device}|${n}|${names.join(',')}`;
    if (sel.dataset.key !== key) {
      sel.dataset.key = key;
      sel.innerHTML = inputOptions(n, names).filter(([, list]) => list.length)
        .map(([label, list]) => `<optgroup label="${esc(label)}">${list.map(([v, l]) => `<option value="${v}">${esc(l)}</option>`).join('')}</optgroup>`)
        .join('');
    }
    sel.value = s.inputChannel;
    if (sel.value !== s.inputChannel) {
      // a saved routing the device doesn't have (e.g. switched to a 2-channel device)
      const extra = new Option(tr('input.input_n_not', { n: s.inputChannel }), s.inputChannel);
      sel.add(extra); sel.value = s.inputChannel;
    }
  }
  /* ── where the mix is played: a stereo pair of the device's outputs ── */
  function outputCount(s) {
    const dev = backend.getDevices().find((d) => d.id === s.device);
    return Math.max(2, Math.min(MAX_CHANNELS, dev?.outputs || 2));
  }
  /* (`short`: the numbers alone, "3/4": the room's own picker in a narrow window, where the
     driver's names would leave the master fader no room) */
  function fillOutputSelect(sel, s, short = false) {
    const n = outputCount(s);
    const names = backend.getDevices().find((d) => d.id === s.device)?.outputNames || [];
    const now = s.outputChannel || '1-2';
    const key = `${i18n.lang}|${s.device}|${n}|${short}|${names.join(',')}`;
    if (sel.dataset.key !== key) {
      sel.dataset.key = key;
      let html = '';
      for (let c = 1; c + 1 <= n; c += 2) html += `<option value="${c}-${c + 1}">${esc(short ? `${c}/${c + 1}` : pairName(names, c, 'output.output_n'))}</option>`;
      sel.innerHTML = html;
    }
    sel.value = now;
    if (sel.value !== now) {
      // a saved pair the device doesn't have (it plays on the first two meanwhile)
      const extra = new Option(short ? now.replace('-', '/') : tr('output.output_n_not', { n: now.replace('-', '/') }), now);
      sel.add(extra); sel.value = now;
    }
  }
  function usedChannels(v) {
    return new Set(v.split(/[+-]/).map((x) => +x).filter((x) => x > 0));
  }
  /** channel number → its bar (rebuilt with the meters) */
  const chBars = new Map();
  function buildChannelMeters(s) {
    const n = inputCount(s);
    const box = $('#ch-meters');
    box.parentElement.hidden = $('#ch-k').hidden = n <= 2;
    box.classList.toggle('many', n > METERS_SHOWN);
    const names = inputNames(s);
    const key = `${n}|${names.join(',')}`;
    if (box.dataset.n !== key) {
      box.dataset.n = key;
      box.innerHTML = Array.from({ length: n }, (_, i) => `<div class="ch-row" data-c="${i + 1}"><span class="n" title="${esc(chName(names, i + 1))}">${esc(chName(names, i + 1))}</span><div class="bar"><i></i></div></div>`).join('');
    }
    const used = usedChannels(s.inputChannel);
    $$('.ch-row', box).forEach((el) => el.classList.toggle('used', used.has(+el.dataset.c)));
    chBars.clear();
    $$('.ch-row', box).forEach((el) => { const bar = $('i', el); bar._cut = SELF_CUT; chBars.set(+el.dataset.c, bar); });
    if (box.dataset.used !== s.inputChannel) { box.dataset.used = s.inputChannel; revealUsedMeter(); }
  }
  /** Many inputs, their rows in a box that scrolls: the chosen input's row is brought into
      sight (another one chosen, the settings opened), so its level is seen without looking
      for it. Where the box was scrolled to by hand it stays, until then. */
  function revealUsedMeter() {
    const box = $('#ch-meters'), row = $('.ch-row.used', box);
    if (!row || !box.offsetParent) return;
    const r = row.getBoundingClientRect(), b = box.getBoundingClientRect();
    if (r.top < b.top || r.bottom > b.bottom) box.scrollTop += r.top - b.top - (b.height - r.height) / 2;
  }

  /* ── theme: one button flips light/dark ("system" until first flipped) ── */
  const prefersDark = matchMedia('(prefers-color-scheme: dark)');
  const effectiveTheme = () => {
    const t = backend.getSettings().theme;
    return t === 'light' || t === 'dark' ? t : prefersDark.matches ? 'dark' : 'light';
  };
  let themeShown = '';
  function applyTheme() {
    const t = backend.getSettings().theme;
    // (every setting changed comes through here: nothing to do while the look stays)
    const look = t + '|' + effectiveTheme();
    if (look === themeShown) return;
    themeShown = look;
    if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t;
    else delete document.documentElement.dataset.theme;
    try { localStorage.setItem('gachi-theme', t); } catch { /* fine without */ }
    // the button shows what you switch to
    $$('[data-act=theme]').forEach((b) => { b.innerHTML = icon(effectiveTheme() === 'dark' ? 'sun' : 'moon'); });
    $$('#set-theme button').forEach((b) => b.classList.toggle('on', b.dataset.v === effectiveTheme()));
  }
  $('#set-theme').addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (b && b.dataset.v !== effectiveTheme()) backend.updateSettings({ theme: b.dataset.v });
  });
  $$('[data-act=theme]').forEach((b) => b.addEventListener('click', () => {
    const flip = () => backend.updateSettings({ theme: effectiveTheme() === 'dark' ? 'light' : 'dark' });
    const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
    // a soft cross-fade from the old look to the new one (instant where unsupported)
    if (document.startViewTransition && !calm) document.startViewTransition(flip);
    else flip();
  }));
  prefersDark.addEventListener('change', applyTheme);

  /* ── home: my name and instrument ── */
  const homeName = $('#home-name');
  const homeInst = $('#home-inst');
  let homeFocused = false;
  let nameTimer = null;
  function syncHomeProfile() {
    const s = backend.getSettings();
    // (no name yet: a first run. Any name is one's own, "나" too: none is put in for us)
    const first = !s.name;
    if (document.activeElement !== homeName) homeName.value = s.name || '';
    $('#me-row').classList.toggle('first', first && !homeName.value.trim());
    $('#me-row').classList.toggle('loading', !backend.ready);
    put($('#me-hint'), first && !homeName.value.trim() ? tr('home.name_needed') : '');
    // first run: put the cursor in the name box (once the saved name is known)
    if (backend.ready && !homeFocused) {
      homeFocused = true;
      if (first && $('#screen-home').classList.contains('active')) homeName.focus();
    }
    if (document.activeElement !== homeInst) homeInst.value = s.instrument || '';
    roomHint(homeName.value.trim() || s.name);
  }
  /** What a room left unnamed will be called, shown in the empty name field: "<me>의 합주방". */
  function roomHint(me) {
    $('#create-name').placeholder = me ? tr('home.names_room', { name: me }) : tr('home.e_g_friday');
  }
  homeName.addEventListener('input', () => {
    clearTimeout(nameTimer);
    const v = homeName.value.trim();
    $('#me-row').classList.toggle('first', !v);
    put($('#me-hint'), v ? '' : tr('home.name_needed'));
    roomHint(v);
    nameTimer = setTimeout(() => { if (v) backend.updateSettings({ name: v }); }, 400);
  });
  homeName.addEventListener('blur', () => { if (!homeName.value.trim()) syncHomeProfile(); });
  // the instrument: whatever the player writes (a list could never hold them all)
  let instTimer = null;
  homeInst.addEventListener('input', () => {
    clearTimeout(instTimer);
    instTimer = setTimeout(() => backend.updateSettings({ instrument: homeInst.value.trim() }), 400);
  });

  /* ── home: rooms open on the same network ── */
  /** Looked up when the home screen comes up (the app starts, a room is left) and when the
   *  refresh button is pressed, not on a timer: each lookup is a call on the connection
   *  server's free daily allowance, and an app left open on the home screen used thousands
   *  a day. */
  let nearbyBusy = false;
  async function refreshNearby() {
    if (nearbyBusy) return;
    nearbyBusy = true;
    const btn = $('#nearby-refresh');
    btn.disabled = true;
    btn.classList.add('busy');
    let rooms = [];
    try { rooms = await backend.nearbyRooms(); } catch { /* offline: just hide the list */ }
    renderNearby(rooms || []);
    btn.classList.remove('busy');
    // (the server takes 10 lookups a minute from one address)
    setTimeout(() => { nearbyBusy = false; btn.disabled = false; }, 2000);
  }
  $('#nearby-refresh').addEventListener('click', refreshNearby);
  function renderNearby(rooms) {
    // (the room left last is shown above it already)
    lastNearby = rooms;
    rooms = rooms.filter((r) => r.code !== recent?.code);
    $('#nearby-empty').hidden = rooms.length > 0;
    $('#nearby-list').innerHTML = rooms.map((r) => {
      const full = r.members >= r.max_peers;
      return `<button class="nearby-room" data-code="${esc(r.code)}" ${full ? 'disabled' : ''} title="${esc(r.host)}">
        <span class="nr-name">${esc(r.name || tr('home.unnamed_room'))}</span>
        ${r.locked ? '<span class="nr-lock" title="' + esc(tr('home.password')) + '">' + icon('lock') + '</span>' : ''}
        <span class="nr-count">${r.members}/${r.max_peers}${full ? ' · ' + esc(tr('invite.full')) : ''}</span>
        ${full ? '' : `<span class="nr-go">${tr('home.join_2')}</span>`}
      </button>`;
    }).join('');
    hydrateIcons($('#nearby-list'));
  }
  $('#nearby-list').addEventListener('click', (e) => {
    const b = e.target.closest('.nearby-room');
    if (b && !b.disabled) join(b.dataset.code);
  });

  /* ── the room left last: one click back in, while the app runs. Kept in memory only
     (code, name, the password it was entered with): closing the app forgets it ── */
  const ago = (ms) => {
    const m = Math.floor(ms / 60000);
    return m < 1 ? tr('home.just_now') : m < 60 ? tr('home.n_min_ago', { n: m }) : tr('home.n_h_ago', { n: Math.floor(m / 60) });
  };
  function renderRecent() {
    const box = $('#recent');
    clearInterval(recentTimer);
    box.hidden = !recent;
    if (!recent) { renderNearby(lastNearby); return; }
    box.title = tr('home.last_room') + (recent.pw ? ' · ' + tr('home.password_room_rejoins') : '');
    box.innerHTML = `${icon('clock')}
      <span class="rb-text">
        <span class="rb-name">${esc(recent.name || tr('home.unnamed_room'))}</span>
        <span class="rb-code mono">${esc(fmtCode(recent.code))}</span>
        <span class="rb-ago">${tr('home.last_room')} · ${ago(Date.now() - recent.at)}</span>
      </span>
      ${recent.pw ? '<span class="nr-lock">' + icon('lock') + '</span>' : ''}
      <span class="btn primary sm rb-go">${tr('home.rejoin')}</span>`;
    // ("방금" → "3분 전")
    recentTimer = setInterval(() => { if (recent && !room) renderRecent(); }, 30_000);
    renderNearby(lastNearby);
  }
  $('#recent').addEventListener('click', () => { if (recent) join(recent.code, recent.pw || undefined); });

  /* ═══════════════════════ SETTINGS ═══════════════════════ */

  backend.appVersion?.().then((v) => { $('#about-version').textContent = v; $('#update-from').textContent = v; }).catch(() => {});

  /* ── a newer version: asked once at startup (if the setting allows) and from the about
     page. The app only tells; installing it is the user's click ("update now": the app
     downloads the installer, checks its signature, starts it and closes), or the download
     page in the browser. ── */
  let updateAsked = false;
  function showUpdate(u) {
    $('#update-pill').hidden = !u;
    if (!u) return;
    $('#update-pill-v').textContent = u.version;
    $('#update-to').textContent = u.version;
  }
  async function checkUpdate(byHand) {
    const out = $('#update-result'), btn = $('#update-check');
    if (byHand) { btn.disabled = true; out.hidden = false; out.textContent = tr('settings.checking'); }
    try {
      const u = await backend.checkUpdate();
      showUpdate(u);
      if (byHand) {
        out.textContent = u ? tr('settings.version_v_out', { v: u.version }) : tr('settings.have_latest_version');
        if (u) openModal('modal-update');
      }
    } catch (e) {
      // at startup: say nothing (offline is no news)
      if (byHand) out.textContent = String(e?.message || e || tr('settings.couldnt_check'));
    } finally {
      if (byHand) btn.disabled = false;
    }
  }
  function checkUpdateAtStart() {
    if (updateAsked || !backend.ready) return;
    updateAsked = true;
    if (backend.getSettings().checkUpdates !== false) checkUpdate(false);
  }
  backend.on('settings', checkUpdateAtStart);
  checkUpdateAtStart();
  $('#update-pill').addEventListener('click', () => openModal('modal-update'));
  $('#update-check').addEventListener('click', () => checkUpdate(true));
  $('#update-open').addEventListener('click', () => { backend.openRelease(); closeModal($('#modal-update')); });
  let updating = false;
  $('#update-now').addEventListener('click', async () => {
    if (updating) return;
    updating = true;
    const btn = $('#update-now'), bar = $('#update-progress'), msg = $('#update-msg');
    btn.disabled = true;
    bar.hidden = false; bar.style.setProperty('--p', 0);
    msg.hidden = false; msg.classList.remove('err');
    msg.textContent = tr('dialog.downloading_p', { p: 0 });
    try {
      await backend.installUpdate((done, total) => {
        if (!total) return;
        const p = Math.min(1, done / total);
        bar.style.setProperty('--p', p);
        msg.textContent = p >= 1 ? tr('dialog.starting_installer') : tr('dialog.downloading_p', { p: Math.floor(p * 100) });
      });
      // the app closes now; the installer starts the new version
      bar.style.setProperty('--p', 1);
      msg.textContent = tr('dialog.starting_installer');
    } catch (e) {
      bar.hidden = true;
      msg.classList.add('err');
      msg.textContent = String(e?.message || e || tr('settings.couldnt_check'));
      btn.disabled = false;
      updating = false;
    }
  });
  $('#set-updates').addEventListener('change', (e) => backend.updateSettings({ checkUpdates: e.target.checked }));
  $('#set-language').addEventListener('change', (e) => backend.updateSettings({ language: e.target.value }));
  // (folded until opened, except while one of them is changed from what it comes as; once
  // opened or closed by hand, left so)
  let advByHand = false;
  const advChanged = (s) => s.jitterMode !== 'auto' || s.jitterStyle !== 'balanced' || +s.packetSize !== 0 || s.cipher !== 'hardware' || !!s.fixedPort || (s.adaptersOff || []).length > 0;
  $('#net-advanced > summary').addEventListener('click', () => { advByHand = true; });
  $('#net-advanced').addEventListener('toggle', () => {
    i18n.fit($('#net-advanced'));
    if ($('#net-advanced').open) loadAdapters();
  });
  function openSettings(tab = 'audio') {
    if (!advByHand) $('#net-advanced').open = advChanged(backend.getSettings());
    selectTab(tab);
    syncSettings();
    syncRecDir(true);
    loadAdapters();
    openModal('modal-settings');
    revealUsedMeter();
    // outside a room, open the audio device so the input meter and test tone work
    if (!room) { idleAsked = true; Promise.resolve(backend.setPreview?.(true)).catch((e) => { idleAsked = null; toast(e.message); }); }
  }
  const metroVol = $('#set-metro-vol');
  metroVol.addEventListener('input', () => {
    paintRange(metroVol);
    $('#metro-vol-val').textContent = metroVol.value + '%';
    backend.updateSettings({ metronomeVolume: +metroVol.value });
  });
  $$('[data-open=settings]').forEach((b) => b.addEventListener('click', () => openSettings()));

  function selectTab(tab) {
    $$('#settings-tabs button').forEach((b) => b.classList.toggle('on', b.dataset.tab === tab));
    $$('.tab-panel').forEach((p) => p.classList.toggle('on', p.dataset.panel === tab));
    if (tab === 'network' && !netInfo && !netChecking) runNetCheck();
    if (tab === 'display') showRecDirEnd();
  }
  $('#settings-tabs').addEventListener('click', (e) => { const b = e.target.closest('button'); if (b) selectTab(b.dataset.tab); });

  $$('#modal-settings .seg[data-key]').forEach((seg) => seg.addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (!b) return;
    const v = 'num' in seg.dataset ? +b.dataset.v : b.dataset.v;
    backend.updateSettings({ [seg.dataset.key]: v });
  }));
  $('#set-device').addEventListener('change', (e) => backend.updateSettings({ device: e.target.value }));
  $('#open-panel').addEventListener('click', () => {
    Promise.resolve(backend.openControlPanel?.()).catch((e) => toast(e.message));
  });
  $('#set-input').addEventListener('change', (e) => backend.updateSettings({ inputChannel: e.target.value }));
  $('#set-output').addEventListener('change', (e) => backend.updateSettings({ outputChannel: e.target.value }));
  const jbRange = $('[data-key-range=jitterPackets]');
  jbRange.addEventListener('input', () => { paintRange(jbRange); backend.updateSettings({ jitterPackets: +jbRange.value }); });
  $('#set-nearby').addEventListener('change', (e) => backend.updateSettings({ showNearby: e.target.checked }));
  // the fixed port: a number from 1024 to 65535, else back to what it was
  $('#set-fixed-port').addEventListener('change', (e) => {
    backend.updateSettings({ fixedPort: e.target.checked });
    $('#set-port').hidden = !e.target.checked;
  });
  // digits only, never over 65535 (the last port there is) while typing; below 1024 (the
  // system's) is refused when the box is left
  const PORT_MIN = 1024, PORT_MAX = 65535;
  $('#set-port').addEventListener('input', (e) => {
    let d = e.target.value.replace(/\D/g, '').slice(0, 5);
    if (d && +d > PORT_MAX) d = String(PORT_MAX);
    if (d !== e.target.value) e.target.value = d;
  });
  $('#set-port').addEventListener('change', (e) => {
    const v = +e.target.value;
    if (e.target.value && v >= PORT_MIN && v <= PORT_MAX) backend.updateSettings({ port: v });
    else { e.target.value = backend.getSettings().port ?? 24620; toast(tr('settings.ports_go_1024')); }
  });
  $('#set-port').addEventListener('keydown', (e) => { if (e.key === 'Enter') e.target.blur(); });
  /* GPU acceleration: read by the window as it starts, so a change waits for a restart */
  const gpuAtStart = backend.getSettings().gpu !== false;
  function syncGpuRestart() {
    $('#gpu-restart').hidden = (backend.getSettings().gpu !== false) === gpuAtStart;
  }
  $('#set-gpu').addEventListener('change', (e) => { backend.updateSettings({ gpu: e.target.checked }); syncGpuRestart(); });
  $('#set-verbose').addEventListener('change', (e) => backend.updateSettings({ verboseLog: e.target.checked }));
  $('#open-logs').addEventListener('click', () => backend.openLogs());
  $('#open-repo').addEventListener('click', () => backend.openRepo());
  $('#open-features').addEventListener('click', () => backend.openFeatures());
  $('#gpu-restart-btn').addEventListener('click', () => {
    Promise.resolve(backend.restartApp?.()).catch((e) => toast(e.message));
  });
  $('#test-tone').addEventListener('click', () => {
    toast(tr('settings.playing_test_tone'));
    Promise.resolve(backend.playTestTone()).catch((e) => toast(e.message));
  });
  $('#net-recheck').addEventListener('click', () => { runNetCheck(); loadAdapters(); });

  // network adapters (advanced): a list in a box, a check box each, checked as it comes.
  // One unchecked is kept by its name in the settings (adaptersOff) and not connected
  // through. The list is read when the settings or the advanced fold open, with its
  // refresh button or "check again", and every few seconds while it is looked at (a VPN
  // may come up, or an adapter be plugged in, while the app runs): only while the box is
  // on screen, in a window that is shown. An adapter unchecked that is not there
  // now (a VPN not running) stays listed, so that it can be checked again; one that is
  // there without an address (a VPN's, while the VPN is off) is listed as not connected,
  // so that it can be unchecked before the VPN is turned on.
  let adapters = null, adaptersDrawn = '', adaptersAsked = 0;
  async function loadAdapters() {
    const asked = ++adaptersAsked;
    let list;
    // (a reading that failed: the list as it was)
    try { list = (await backend.listAdapters?.()) || []; } catch { list = adapters || []; }
    if (asked !== adaptersAsked) return; // (asked again since: that answer is the one drawn)
    adapters = list;
    drawAdapters();
  }
  // (on screen: the settings open, on the network tab, the fold open and the box not
  // scrolled away; the observer says so for all four)
  const ADAPTERS_EVERY = 3000;
  let adaptersOnScreen = false, adaptersReading = false;
  new IntersectionObserver((seen) => { adaptersOnScreen = seen[seen.length - 1].isIntersecting; })
    .observe($('#set-adapters'));
  const adaptersShown = () => adaptersOnScreen && !document.hidden
    && $('#modal-settings').classList.contains('open') && $('#net-advanced').open;
  setInterval(async () => {
    // (one reading at a time: a slow one is not asked again on top of itself)
    if (adaptersReading || !adaptersShown()) return;
    adaptersReading = true;
    try { await loadAdapters(); } finally { adaptersReading = false; }
  }, ADAPTERS_EVERY);
  function drawAdapters() {
    const box = $('#set-adapters');
    const off = backend.getSettings().adaptersOff || [];
    if (!adapters) {
      adaptersDrawn = '';
      box.innerHTML = `<span class="note">${tr('home.checking')}</span>`;
      $('#adapters-warn').hidden = true;
      return;
    }
    // (the one the internet goes through first, then the others as the system lists them,
    // then the ones without an address, then the ones unchecked that are not there now)
    const here = adapters.map((a) => a.name);
    const rows = [
      ...adapters.filter((a) => a.internet), ...adapters.filter((a) => !a.internet && !a.idle),
      ...adapters.filter((a) => !a.internet && a.idle),
      ...off.filter((n) => !here.includes(n)).map((name) => ({ name, gone: true })),
    ];
    // (the same rows as drawn: only the boxes are set. Other rows: the one in use keeps
    // the focus, by its name)
    const key = JSON.stringify([i18n.lang, rows.map((a) => [a.name, a.description, a.internet, a.idle, a.gone])]);
    if (key !== adaptersDrawn) {
      adaptersDrawn = key;
      const held = box.contains(document.activeElement) ? document.activeElement.dataset.name : null;
      box.innerHTML = rows.length ? rows.map((a) => {
        const what = a.gone ? tr('settings.adapter_gone')
          : a.idle ? [tr('settings.adapter_gone'), a.description].filter(Boolean).join(' · ') : a.description || '';
        const tag = a.internet ? `<span class="adapter-tag">${tr('settings.adapter_internet')}</span>` : '';
        return `<label class="adapter${a.gone ? ' gone' : a.idle ? ' idle' : ''}" title="${esc(what ? `${a.name} · ${what}` : a.name)}"><input type="checkbox" class="cbox" data-name="${esc(a.name)}"><span class="adapter-name">${esc(a.name)}</span><span class="adapter-desc">${esc(what)}</span>${tag}</label>`;
      }).join('') : `<span class="note">${tr('settings.adapters_none')}</span>`;
      if (held != null) $$('.cbox', box).find((c) => c.dataset.name === held)?.focus({ preventScroll: true });
    }
    $$('.cbox', box).forEach((c) => { c.checked = !off.includes(c.dataset.name); });
    // (the adapter the internet goes through is unticked: the app goes out through
    // another ticked one that leads out as well, or, with none, reaches nobody out there)
    const warn = $('#adapters-warn');
    const instead = adapters.find((a) => a.instead && !off.includes(a.name));
    warn.hidden = !adapters.some((a) => a.internet && off.includes(a.name));
    warn.classList.toggle('warn', !instead);
    warn.textContent = instead ? tr('settings.adapters_instead', { name: instead.name }) : tr('settings.adapters_warn');
  }
  let adaptersTicked = 0;
  $('#set-adapters').addEventListener('change', (e) => {
    const name = e.target.dataset?.name;
    if (name == null) return;
    const off = (backend.getSettings().adaptersOff || []).filter((n) => n !== name);
    if (!e.target.checked) off.push(name);
    const saved = Promise.resolve(backend.updateSettings({ adaptersOff: off }));
    // the connection status is looked at through the ticked ones only: once more, when
    // the ticking has stopped and the settings have it
    clearTimeout(adaptersTicked);
    adaptersTicked = setTimeout(() => saved.then(runNetCheck), 500);
  });
  $('#adapters-refresh').addEventListener('click', async (e) => {
    const btn = e.currentTarget;
    if (btn.classList.contains('busy')) return;
    btn.classList.add('busy');
    // (the reading takes a few ms: the button turns long enough to be seen)
    await Promise.all([loadAdapters(), new Promise((r) => setTimeout(r, 500))]);
    btn.classList.remove('busy');
  });

  /** DAW mode: whether the gachi plugin is connected (from the engine, every ~0.5 s). */
  function syncPluginStatus() {
    const daw = backend.getSettings().connection === 'daw';
    const st = $('#daw-status');
    if (!daw) return;
    st.textContent = (backend._plugin ? tr('settings.plugin_connected') : tr('settings.waiting_plugin')) + (backend._pluginWaiting ? ' · ' + tr('settings.1_more_track') : '');
    st.className = backend._plugin && !backend._pluginWaiting ? 'q-good' : 'q-warn';
  }

  /** The others' sound comes back in what we send: they hear themselves again. Said each
   *  time it starts (the engine checks once a second). */
  let feedbackShown = false;
  /** the bar was closed (or timed out) for this time it came on: stays away until the
   *  feedback stops and starts again */
  let feedbackDismissed = false;
  let feedbackTimer = 0;
  const FEEDBACK_BAR_MS = 20000;
  function hideFeedbackBar() {
    feedbackDismissed = true;
    clearTimeout(feedbackTimer);
    $('#feedback-warn')?.toggleAttribute('hidden', true);
  }
  $('#feedback-close')?.addEventListener('click', hideFeedbackBar);
  function noteFeedback(on) {
    if (on && !feedbackShown) {
      toast(backend.getSettings().connection === 'daw'
        ? tr('settings.others_sound_getting')
        : tr('settings.others_sound_getting_back'));
      feedbackDismissed = false;
      clearTimeout(feedbackTimer);
      feedbackTimer = setTimeout(hideFeedbackBar, FEEDBACK_BAR_MS);
    }
    if (!on) {
      feedbackDismissed = false;
      clearTimeout(feedbackTimer);
    }
    feedbackShown = on;
    $('#feedback-warn')?.toggleAttribute('hidden', !on || feedbackDismissed);
  }

  /** DAW mode: a second gachi plugin waits (only one sends). Said once each time it appears. */
  let waitingShown = false;
  function noteWaitingPlugin() {
    const w = !!backend._pluginWaiting && backend.getSettings().connection === 'daw';
    if (w && !waitingShown) {
      toast(tr('settings.gachi_plugin_several'));
    }
    waitingShown = w;
  }

  /** The device's format, as it runs right now (set in the ASIO panel / Windows). */
  /** What follows from the packet size in use (automatic: it follows the device's block,
   *  so this is drawn again as the device's figures come in). */
  function syncPacket(s) {
    const frames = backend.packetFrames();
    const pkt = backend.frameMs(frames);
    $('#pkt-ms').textContent = s.packetSize ? tr('settings.ms_ms_packet', { ms: f1(pkt) }) : tr('latency.auto') + ` · ${frames} · ` + tr('settings.ms_ms_packet', { ms: f1(pkt) });
    // what one stream really costs on the wire: payload + audio header (12) + encryption (28) + IP/UDP (28)
    // (a pair, or mic + pair, is stereo; through the DAW it is stereo whatever the input
    // channel the app had)
    const ch = s.connection === 'daw' || s.inputChannel.includes('-') ? 2 : 1;
    const pps = s.sampleRate / frames;
    const payload = frames * ch * (s.quality === 'pcm16' ? 2 : 3);
    const bw = (payload + 68) * 8 * pps;
    // in a room, also the whole upload: everyone sends to everyone (and twice to whoever
    // told of loss, for as long as the copies are on)
    const { links } = uploadLinks();
    $('#q-bw').textContent = tr('settings.bw_per_person', { bw: bw >= 1e6 ? f1(bw / 1e6) + ' Mbps' : Math.round(bw / 1000) + ' kbps' })
      + (room && links ? ' · ' + tr('settings.bw_now', { mb: f1((bw * links) / 1e6) }) : '');
    $('#jb-val').textContent = `${s.jitterPackets} · ${f1(s.jitterPackets * pkt)}ms`;
  }

  function syncBuffer(s) {
    const rate = backend._sampleRate, frames = backend._bufferFrames;
    $('#fmt-rate').textContent = rate ? `${rate % 1000 ? (rate / 1000).toFixed(1) : rate / 1000} kHz` : '-';
    $('#fmt-buf').textContent = frames && rate ? tr('settings.n_samples', { n: frames }) + ` · ${f1((frames / rate) * 1000)} ms` : '-';
    // the real latency: more than the buffer (USB transfer, the driver's safety margin)
    const lat = backend._latency;
    const daw = s.connection === 'daw';
    $('#fmt-lat-k').textContent = !lat ? tr('settings.device_latency') : daw ? tr('settings.device_latency_estimated') : lat?.reported ? tr('settings.device_latency_driver') : tr('settings.device_latency_buffer');
    $('#fmt-lat-n').textContent = lat ? f1(lat.inMs + lat.outMs) : '-';
    const bar = $('#fmt-lat-bar');
    bar.innerHTML = lat ? `<i style="flex:${lat.inMs};background:var(--seg-in)"></i><i style="flex:${lat.outMs};background:var(--seg-out)"></i>` : '';
    $('#fmt-lat-legend').textContent = lat ? tr('settings.ms_out_b', { a: f1(lat.inMs), b: f1(lat.outMs) }) : '';
    $('#fmt-note').textContent = s.connection === 'daw'
      ? tr('settings.change_daws_audio')
      : tr('settings.change_sample_rate');
  }
  const segValue = (s, key) => String(s[key]);
  function syncSettings() {
    const s = backend.getSettings();
    $$('#modal-settings .seg[data-key]').forEach((seg) => {
      $$('button', seg).forEach((b) => b.classList.toggle('on', segValue(s, seg.dataset.key) === b.dataset.v));
    });
    const daw = s.connection === 'daw';
    $$('#modal-settings [data-device-only]').forEach((el) => { el.hidden = daw; });
    $$('#modal-settings [data-daw-only]').forEach((el) => { el.hidden = !daw; });
    $('#conn-note').innerHTML = daw
      ? tr('settings.daw_uses_audio')
      : tr('settings.gachi_opens_asio');
    $('#plugin-get')?.addEventListener('click', (e) => { e.preventDefault(); backend.openRelease(); });
    syncPluginStatus();
    const devs = backend.getDevices();
    const sel = $('#set-device');
    sel.innerHTML = devs.map((d) => `<option value="${esc(d.id)}">${esc(d.label)}</option>`).join('');
    sel.value = s.device;
    const dev = devs.find((d) => d.id === s.device);
    $('#device-warn').hidden = !dev?.warn;
    $('#device-warn').textContent = dev?.warn || '';
    fillInputSelect($('#set-input'), s);
    fillOutputSelect($('#set-output'), s);
    buildChannelMeters(s);
    metroVol.value = s.metronomeVolume ?? 60; paintRange(metroVol);
    syncMetroVol();
    $('#metro-vol-val').textContent = metroVol.value + '%';
    syncBuffer(s);
    syncPacket(s);
    $('#jb-manual').hidden = s.jitterMode !== 'manual';
    $('#jb-style').hidden = s.jitterMode === 'manual';
    $('#jb-note').textContent = s.jitterMode === 'manual' ? tr('settings.auto_keeps_each') : tr('settings.what_favor_when');
    jbRange.value = s.jitterPackets; paintRange(jbRange);
    $('#set-nearby').checked = s.showNearby !== false;
    $('#set-language').value = !s.language || s.language === 'auto' ? 'auto' : i18n.lang;
    $('#set-fixed-port').checked = !!s.fixedPort;
    $('#set-port').hidden = !s.fixedPort;
    drawAdapters();
    if (document.activeElement !== $('#set-port')) $('#set-port').value = s.port ?? 24620;
    $('#set-gpu').checked = s.gpu !== false;
    $('#set-verbose').checked = s.verboseLog === true;
    $('#set-updates').checked = s.checkUpdates !== false;
    syncGpuRestart();
    syncRecDir();
  }

  // the recordings' folder: where it is comes from the app (the default one is the system's
  // documents folder). Asked again when it changed, and each time the settings open (a
  // picked one may have gone: its drive taken out)
  let recDirShown = null;
  let recDirAsked = 0;
  async function syncRecDir(force = false) {
    const now = backend.getSettings().recDir || '';
    if (!force && recDirShown === now) return;
    recDirShown = now;
    // (only the newest answer is shown: two asked at once may answer in either order)
    const asked = ++recDirAsked;
    const f = await Promise.resolve(backend.recordingsFolder?.()).catch(() => null);
    if (!f || asked !== recDirAsked) return;
    const field = $('#set-rec-dir');
    field.value = f.path || '';
    field.title = f.path || '';
    showRecDirEnd();
    // a folder not there is made when recording starts (a note); its drive not there, it
    // cannot be (a warning)
    field.classList.toggle('warn', !!f.driveMissing);
    const note = $('#rec-dir-missing');
    note.dataset.i18n = f.driveMissing ? 'settings.rec_folder_no_drive_note' : 'settings.rec_folder_missing_note';
    note.textContent = tr(note.dataset.i18n);
    note.classList.toggle('warn', !!f.driveMissing);
    note.hidden = !f.missing;
    $('#rec-dir-reset').parentElement.hidden = !f.picked;
    $('#rec-dir-reset').title = f.defaultPath || '';
  }
  // (a long path, in a narrow window: its end shows, the folder's own name; the whole of it
  // on hover)
  function showRecDirEnd() {
    const field = $('#set-rec-dir');
    requestAnimationFrame(() => { field.scrollLeft = field.scrollWidth; });
  }
  addEventListener('resize', showRecDirEnd);
  $('#rec-dir-pick').addEventListener('click', async () => {
    try { if (await backend.pickRecordingsFolder()) syncRecDir(true); } catch (e) { toast(e.message); }
  });
  $('#rec-dir-open').addEventListener('click', () => Promise.resolve(backend.openRecordings?.()).catch((e) => toast(e.message)));
  $('#rec-dir-reset').addEventListener('click', async () => {
    await backend.updateSettings({ recDir: '' });
    syncRecDir(true);
  });

  /** Looks at the network again (a few requests to the connection server) and shows it. */
  // (asked again while one is under way, as after an adapter is unticked: the last one
  // asked is the one shown)
  async function runNetCheck() {
    const mine = ++netChecks;
    netChecking = true;
    drawNetCheck();
    try {
      const info = await backend.checkNetwork();
      if (mine === netChecks) netInfo = info;
    } finally {
      if (mine === netChecks) netChecking = false;
    }
    if (mine === netChecks) drawNetCheck();
  }

  /** The last check as it came out (or that one is under way), in the language in use. */
  function drawNetCheck() {
    const box = $('#net-checks');
    if (netChecking || !netInfo) {
      box.innerHTML = `<div class="check"><span class="dot pending"></span><span>${tr('home.checking')}</span></div>`;
      return;
    }
    const n = netInfo;
    const LINK = { wired: [tr('netcheck.wired_ethernet'), ''], wifi: ['Wi-Fi', 'warn'], unknown: [tr('netcheck.cant_tell'), 'warn'] };
    const NAT = {
      none: [tr('netcheck.no_router_public'), ''],
      cone: [tr('netcheck.direct_connections_work'), ''],
      symmetric: [tr('netcheck.hard_direct_connections'), 'warn'],
      unknown: [tr('netcheck.cant_tell_whether'), 'warn'],
      offline: [tr('netcheck.cant_reach_server'), 'bad'],
      // the internet is reached through an adapter unticked in the settings: a room
      // gets no public address (people on the ticked ones still connect)
      adapter_off: [tr('netcheck.adapter_off'), 'warn'],
    };
    // straight on the modem / wall jack: no port to open
    const port = n.nat === 'none' ? [tr('netcheck.not_needed_no'), '']
      : n.nat === 'adapter_off' ? [tr('netcheck.cant_tell'), 'warn']
      // the router has another router above it, or a carrier's shared addresses: what
      // it opens is not open to the internet (see `Above` in the app)
      : n.above === 'router' ? [tr('netcheck.two_routers'), 'warn']
      : n.above === 'carrier' ? [tr('netcheck.carrier_shared'), 'warn']
      : n.upnp ? [tr('netcheck.opens_automatically_upnp'), '']
      : backend.getSettings().fixedPort ? [tr('netcheck.fixed_port_port', { port: backend.getSettings().port }), '']
      : [tr('netcheck.not_automatically_forward'), 'warn'];
    const items = [
      [tr('netcheck.link'), ...(LINK[n.link] || LINK.unknown)],
      ['IPv6', n.ipv6 ? tr('netcheck.available') : tr('room.none'), n.ipv6 ? '' : 'warn'],
      ['NAT', ...(NAT[n.nat] || NAT.unknown)],
      [tr('netcheck.port_opening'), ...port],
    ];
    // (what that means, and what helps)
    const above = { router: 'netcheck.two_routers_note', carrier: 'netcheck.carrier_shared_note' }[n.nat === 'none' || n.nat === 'adapter_off' ? '' : n.above];
    box.innerHTML = items.map(([k, v, c]) => `<div class="check"><span class="dot ${c}"></span><span>${k}</span><span class="v ${c}">${v}</span></div>`).join('')
      + (above ? `<p class="note">${tr(above)}</p>` : '');
    renderHomeStatus();
  }

  function renderHomeStatus() {
    const s = backend.getSettings();
    const dev = backend.getDevices().find((d) => d.id === s.device);
    const daw = s.connection === 'daw';
    // (the plugin's state is known while an engine runs: in a room or with settings open)
    $('#st-audio').textContent = daw ? (backend._plugin == null ? tr('settings.vst_link') : tr('settings.vst_link') + ' · ' + (backend._plugin ? tr('netcheck.plugin_connected') : tr('netcheck.waiting_plugin')) + (backend._pluginWaiting ? ' · ' + tr('netcheck.several_tracks') : ''))
      : backend.hasAsio() ? `${dev?.label ?? '-'} · ${tr('settings.n_samples', { n: s.bufferSize })}` : tr('netcheck.no_asio_device');
    // no ASIO driver: the home screen explains what to install instead of the room cards
    // (DAW mode needs none: the DAW owns the interface)
    const noAsio = !daw && !backend.hasAsio();
    $('#no-asio').hidden = !noAsio;
    $('#home-cards').hidden = noAsio;
    $('#st-audio-dot').className = 'dot' + (noAsio ? ' bad' : (daw ? backend._plugin === false : dev?.warn) ? ' warn' : '');
    $('#st-local').textContent = `${f1(backend.localMs())} ms`;
    if (netInfo) {
      const n = netInfo;
      if (n.nat === 'offline') {
        $('#st-net').textContent = tr('netcheck.cant_reach_server');
        $('#st-net-dot').className = 'dot bad';
        return;
      }
      if (n.nat === 'adapter_off') {
        $('#st-net').textContent = tr('netcheck.adapter_off');
        $('#st-net-dot').className = 'dot warn';
        return;
      }
      const link = { wired: tr('latency.wired'), wifi: 'Wi-Fi' }[n.link];
      const direct = n.nat === 'cone' || n.nat === 'none';
      $('#st-net').textContent = [link, n.ipv6 && 'IPv6', direct ? tr('netcheck.p2p_ok') : tr('netcheck.server_connected')].filter(Boolean).join(' · ');
      $('#st-net-dot').className = 'dot' + (n.link === 'wired' && direct ? '' : ' warn');
    }
  }

  /* ═══════════════════════ KEYBOARD ═══════════════════════ */
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      if (menuOpen()) return closeMenus();
      if (colorPopFor) return closeColorPop();
      if (popFor) return closePop();
      const open = topModal();
      if (open) return closeModal(open);
      if ($('#screen-connecting').classList.contains('active')) cancelConnect();
      return;
    }
    if (isTyping() || e.ctrlKey || e.metaKey || e.altKey) return;
    if (room && e.key.toLowerCase() === 'm') toggleMute();
  });

  /* native deep link: gachi://join/CODE → window.gachiJoin('CODE') */
  // (asks first: a link can come from any web page, and joining opens the microphone to the room)
  let linkCode = null;
  window.gachiJoin = (raw) => {
    const { code } = normCode(raw);
    if (code.length !== 6 || room) return;
    linkCode = code;
    $('#link-code').textContent = fmtCode(code);
    openModal('modal-link');
  };
  $('#link-join').addEventListener('click', () => {
    closeModal($('#modal-link'));
    if (linkCode && !room) join(linkCode);
    linkCode = null;
  });

  /* ── it's an app, not a web page: no browser menu or browser shortcuts ── */
  // no right-click menu anywhere: the browser's (back, reload, save as, print, emoji,
  // passwords...) has nothing to do with this app. Ctrl+C / Ctrl+V / Ctrl+X still work on
  // selected text and in the text fields.
  document.addEventListener('contextmenu', (e) => e.preventDefault());
  document.addEventListener('keydown', (e) => {
    const k = e.key.toLowerCase();
    const ctrl = e.ctrlKey || e.metaKey;
    if (k === 'f5' || (ctrl && ['r', 'p', 's', 'f', 'g', 'u', 'j', 'h'].includes(k)) || (ctrl && e.shiftKey && k === 'r')) e.preventDefault();
  }, true);

  /* ── no ASIO driver: look again once one is installed ── */
  $('#no-asio-retry').addEventListener('click', async () => {
    const ok = await backend.refreshDevices();
    toast(ok ? tr('netcheck.found_asio_device') : tr('netcheck.still_no_asio'));
  });

  /** Everything on screen again, in the language just picked. */
  function relocalize() {
    i18n.apply();
    closePop();
    renderCode();
    renderRecent();
    renderNearby(lastNearby);
    syncMetroMenu();
    syncRecMenu();
    if (room) {
      // the cards are rebuilt as they are (levels, controls and all come back with the next update)
      const list = $$('#stage-others .strip').map((s) => peers.get(s.dataset.id)).filter(Boolean);
      $('#stage-me').innerHTML = ''; $('#stage-others').innerHTML = ''; strips.clear(); peers.clear();
      $('#stage-me').append(buildSelfStrip());
      list.forEach((p) => addPeer(p));
      syncRecMenu();
      updateRoomChrome();
    }
    // (the network as last looked at, said anew: no need to ask the server again)
    drawNetCheck();
    renderHomeStatus();
  }

  /* ═══════════════════════ DROP-DOWN LISTS ═══════════════════════ */
  // drawn by the app, not the browser's own: WebView2 shuts its own list at a turn of the
  // mouse wheel anywhere (or one just before it opens). The <select> stays, hidden, as the
  // options and the value: code fills, sets and reads it as before, and a pick fires its
  // 'change'
  const SEL_VALUE = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value');
  const SEL_INDEX = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'selectedIndex');
  let openList = null; // { sel, btn, list, active, timer }

  function enhanceSelect(sel) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = sel.className + ' cselect';
    btn.setAttribute('aria-haspopup', 'listbox');
    btn.setAttribute('aria-expanded', 'false');
    const text = document.createElement('span');
    text.className = 'cselect-text';
    btn.append(text);
    // (before the select: a <label> around them both then clicks the button)
    sel.before(btn);
    sel.hidden = true;
    sel.tabIndex = -1;
    const refresh = () => {
      const o = sel.options[sel.selectedIndex];
      put(text, o ? o.text : '');
      putAttr(btn, 'title', o ? o.text : '');
      const aria = sel.getAttribute('aria-label');
      if (aria) putAttr(btn, 'aria-label', aria);
      btn.disabled = sel.disabled;
      if (openList?.sel === sel) { openList.active = sel.selectedIndex; markList(); }
    };
    sel.refreshList = refresh;
    for (const [prop, base] of [['value', SEL_VALUE], ['selectedIndex', SEL_INDEX]]) {
      Object.defineProperty(sel, prop, {
        configurable: true,
        get() { return base.get.call(sel); },
        set(v) { base.set.call(sel, v); refresh(); },
      });
    }
    // options filled anew (another device, the language): the open list too
    new MutationObserver(() => { refresh(); if (openList?.sel === sel) drawList(); })
      .observe(sel, { childList: true, subtree: true, characterData: true, attributes: true });
    sel.addEventListener('change', refresh);
    btn.addEventListener('click', () => (openList?.sel === sel ? closeList() : openSelectList(sel, btn)));
    btn.addEventListener('keydown', (e) => {
      const open = openList?.sel === sel;
      if (!open) {
        if (['ArrowDown', 'ArrowUp', 'Enter', ' '].includes(e.key)) { e.preventDefault(); openSelectList(sel, btn); }
        return;
      }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); moveActive(e.key === 'ArrowDown' ? 1 : -1); }
      else if (e.key === 'Home' || e.key === 'End') { e.preventDefault(); openList.active = e.key === 'Home' ? -1 : sel.options.length; moveActive(e.key === 'Home' ? 1 : -1); }
      else if (e.key === 'Enter' || (e.key === ' ' && !typing())) { e.preventDefault(); pickOption(openList.active); }
      else if (e.key === 'Tab') closeList();
      else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && !e.isComposing) { e.preventDefault(); typeToFind(e.key); }
    });
    refresh();
  }

  function openSelectList(sel, btn) {
    closeList();
    if (sel.disabled || !sel.options.length) return;
    const list = document.createElement('div');
    list.className = 'cselect-list';
    list.setAttribute('role', 'listbox');
    // (the button keeps the focus: arrows and Enter still reach it)
    list.addEventListener('pointerdown', (e) => e.preventDefault());
    list.addEventListener('click', (e) => {
      const o = e.target.closest('.cselect-opt');
      if (o && !o.classList.contains('off')) pickOption(+o.dataset.i);
    });
    list.addEventListener('pointermove', (e) => {
      const o = e.target.closest('.cselect-opt');
      if (o && !o.classList.contains('off') && openList && openList.active !== +o.dataset.i) { openList.active = +o.dataset.i; markList(false); }
    });
    document.body.append(list);
    openList = { sel, btn, list, active: sel.selectedIndex };
    btn.setAttribute('aria-expanded', 'true');
    btn.classList.add('open');
    drawList();
    // the button gone (the room left, the window shut) or moved: the list goes with it
    let at = btn.getBoundingClientRect();
    openList.timer = setInterval(() => {
      if (!btn.isConnected || !btn.offsetParent) return closeList();
      const r = btn.getBoundingClientRect();
      if (r.left !== at.left || r.top !== at.top || r.width !== at.width) { at = r; placeList(); }
    }, 200);
  }

  function drawList() {
    const { sel, list } = openList;
    const opt = (o) => `<div class="cselect-opt${o.disabled ? ' off' : ''}" role="option" data-i="${o.index}">${esc(o.text)}</div>`;
    list.innerHTML = [...sel.children].map((c) => (c.tagName === 'OPTGROUP'
      ? `<div class="cselect-group">${esc(c.label)}</div>${[...c.children].map(opt).join('')}`
      : opt(c))).join('');
    placeList();
    markList();
  }

  /** the picked one and the one the arrows are on; `reveal`: scrolled into sight */
  function markList(reveal = true) {
    const { sel, list, active } = openList;
    for (const el of list.children) {
      if (!el.dataset.i) continue;
      const i = +el.dataset.i;
      el.classList.toggle('on', i === sel.selectedIndex);
      el.classList.toggle('active', i === active);
      el.setAttribute('aria-selected', String(i === sel.selectedIndex));
      if (reveal && i === active) el.scrollIntoView({ block: 'nearest' });
    }
  }

  function moveActive(step) {
    const { sel } = openList;
    let i = openList.active;
    for (let n = 0; n < sel.options.length; n++) {
      i += step;
      if (i < 0 || i >= sel.options.length) return;
      if (!sel.options[i].disabled) break;
    }
    openList.active = i;
    markList();
  }

  /* Typed while a list is open: to the next choice that has it. A list can be long (an
     interface with 56 inputs: some 140 choices), and the arrows went through it one by one.
     What is typed within a second of the last key adds to it ("4", "3": input 43); a
     number is looked for as a whole one ("4" is not in "14"); one key again goes on to the
     next choice with it. */
  const typing = () => !!openList?.typed && performance.now() - openList.typedAt < 1000;
  function typeToFind(ch) {
    const o = openList;
    o.typed = (typing() ? o.typed : '') + ch.toLowerCase();
    o.typedAt = performance.now();
    const whole = /^\d+$/.test(o.typed) && new RegExp(`(^|\\D)${o.typed}(\\D|$)`);
    const has = (t) => (whole ? whole.test(t) : t.includes(o.typed));
    const opts = o.sel.options;
    // (from the one the arrows are on; a first key: from the one after it)
    const from = Math.max(0, o.active) + (o.typed.length === 1 ? 1 : 0);
    for (let k = 0; k < opts.length; k++) {
      const i = (from + k) % opts.length;
      if (!opts[i].disabled && has(opts[i].text.toLowerCase())) { o.active = i; markList(); return; }
    }
  }

  /** below the button, or above it where there is more room (the bottom bar's list) */
  function placeList() {
    const { btn, list } = openList;
    const r = btn.getBoundingClientRect();
    const gap = 6, edge = 8;
    list.style.minWidth = r.width + 'px';
    list.style.maxWidth = Math.max(r.width, innerWidth - edge * 2) + 'px';
    list.style.maxHeight = 'none';
    const want = list.scrollHeight;
    const below = innerHeight - r.bottom - gap - edge, above = r.top - gap - edge;
    const down = below >= Math.min(want, 240) || below >= above;
    list.style.maxHeight = Math.min(360, down ? below : above) + 'px';
    list.style.top = down ? r.bottom + gap + 'px' : '';
    list.style.bottom = down ? '' : innerHeight - r.top + gap + 'px';
    list.style.left = Math.max(edge, Math.min(r.left, innerWidth - edge - list.offsetWidth)) + 'px';
    list.classList.toggle('up', !down);
  }

  function pickOption(i) {
    if (!openList) return;
    const { sel, btn } = openList;
    closeList();
    btn.focus();
    if (i < 0 || i >= sel.options.length || i === sel.selectedIndex) return;
    SEL_INDEX.set.call(sel, i);
    sel.dispatchEvent(new Event('change', { bubbles: true }));
  }

  function closeList() {
    if (!openList) return;
    clearInterval(openList.timer);
    openList.list.remove();
    openList.btn.setAttribute('aria-expanded', 'false');
    openList.btn.classList.remove('open');
    openList = null;
  }
  // a click anywhere else shuts it; the wheel does not (it scrolls the list when on it),
  // only the page it sits on scrolling away under it
  document.addEventListener('pointerdown', (e) => {
    if (openList && !openList.list.contains(e.target) && !openList.btn.contains(e.target)) closeList();
  }, true);
  document.addEventListener('scroll', (e) => {
    if (openList && e.target !== openList.list && e.target.contains?.(openList.btn)) closeList();
  }, true);
  addEventListener('resize', () => closeList());
  addEventListener('blur', () => closeList());
  // (Escape shuts the list alone, before the window or menu it sits in)
  document.addEventListener('keydown', (e) => {
    if (openList && e.key === 'Escape') { e.preventDefault(); e.stopImmediatePropagation(); const { btn } = openList; closeList(); btn.focus(); }
  }, true);

  /* ═══════════════════════ INIT ═══════════════════════ */
  $$('select.select').forEach(enhanceSelect);
  // the language list: every language file there is, by its own name
  for (const [code, name] of i18n.languages()) $('#set-language').append(new Option(name, code));
  i18n.apply();
  hydrateIcons();
  renderCode();
  applyTheme();
  syncSettings();
  renderHomeStatus();
  syncHomeProfile();
  syncIdleEngine();
  probeDevice();
  refreshNearby();
  runNetCheck();
})();
