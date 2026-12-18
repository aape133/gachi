/*
 * gachi — backend bridge
 *
 * The UI (app.js) talks ONLY to `window.backend`. Two implementations:
 *  - TauriBackend: the desktop app. Methods are Tauri commands (app/src/commands.rs),
 *    events are emitted from Rust (app/src/session/).
 *  - MockBackend: simulates the audio engine + network so the UI can be designed and
 *    tested in a plain browser.
 *
 * Events:
 *   levels       { self:[l,r], master:[l,r], peers:{ id:[l,r] } }   ~30 Hz, while
 *                `backend.levelsWanted()` says the page shows them (the app is asked)
 *   stats        { peers:[PeerView] }                                1 Hz (+ on change)
 *   peer-joined  { peer:PeerView, silent:boolean }
 *   peer-left    { id, name }
 *   chat         { from:'id', text }
 *   settings     Settings
 */
(() => {
  'use strict';

  // No 0/O, 1/I/L — easy to read aloud and type.
  const CODE_ALPHABET = 'ABCDEFGHJKMNPQRSTUVWXYZ23456789';
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));

  class Emitter {
    constructor() { this._h = {}; }
    on(ev, fn) { (this._h[ev] ||= []).push(fn); return () => this.off(ev, fn); }
    off(ev, fn) { this._h[ev] = (this._h[ev] || []).filter((f) => f !== fn); }
    emit(ev, data) { (this._h[ev] || []).forEach((f) => f(data)); }
  }

  const DEVICES = {
    ASIO: [
      { id: 'focusrite', label: 'Focusrite USB ASIO', outputs: 6, outputNames: ['Monitor 1', 'Monitor 2', 'Line 3', 'Line 4', 'Headphones 1', 'Headphones 2'], inputs: 10, inputNames: ['Analogue 1', 'Analogue 2', 'Mobile 1', 'Mobile 2', 'Loopback 1', 'Loopback 2', 'Loopback 3', 'Loopback 4', 'Loopback 5', 'Loopback 6'] },
      { id: 'volt', label: 'UA Volt ASIO' },
    ],
  };
  // ?channels=56: the demo interface as a big one, with that many inputs and outputs (lines,
  // digital ones, virtual ones, and from the 43rd on none its driver gives a name): to look
  // at how the lists and the channel meters take it
  const BIG = Math.min(512, +new URLSearchParams(location.search).get('channels') || 0);
  if (BIG > 2) {
    const named = (c) => (c <= 16 ? `LINE ${c}` : c <= 18 ? `AES/EBU ${c === 17 ? 'L' : 'R'}` : c <= 34 ? `ADAT ${c - 18}` : c <= 42 ? `VIRTUAL ${c - 34}` : '');
    const names = Array.from({ length: BIG }, (_, i) => named(i + 1));
    DEVICES.ASIO[0] = { id: 'focusrite', label: 'Big Interface ASIO', inputs: BIG, inputNames: names, outputs: BIG, outputNames: names };
  }

  /** The made-up people and words of the browser preview (and the website's demo), in the
   *  preview's language (?lang=, else the browser's): names, instruments, chat. */
  const DEMO_WORDS = {
    ko: {
      me: '나', inst: '기타', room: '새 합주실', jam: '금요일 합주',
      names: ['지민', '현우', '서연', '도윤', '하은', '준서', '수아', '민재', '예린', '태오', '유나', '시우', '채원', '건우', '다인'],
      insts: ['보컬', '베이스', '드럼', '기타', '건반', '색소폰', '바이올린', '코러스'],
      hello: '다들 들려요? 한 곡 가볼까요', welcome: '왔구나! 소리 잘 들려요?',
      wrongPw: '비밀번호가 맞지 않아요.', needPw: '비밀번호가 있는 방이에요.', noRoom: '방을 찾을 수 없어요. 코드를 다시 확인해 주세요.',
      steps: ['후보 5개', 'IPv6 직접 연결', '평균 10.4 ms'], recDir: '문서/gachi/녹음',
      nearby: [['금요일 밤 합주', '지민'], ['밴드 연습', '현우']],
    },
    en: {
      me: 'Me', inst: 'Guitar', room: 'New room', jam: 'Friday jam',
      names: ['Mia', 'Leo', 'Chloe', 'Noah', 'Emma', 'Liam', 'Ava', 'Ethan', 'Zoe', 'Owen', 'Lily', 'Jack', 'Ruby', 'Max', 'Nora'],
      insts: ['Vocals', 'Bass', 'Drums', 'Guitar', 'Keys', 'Sax', 'Violin', 'Backing vocals'],
      hello: 'Can everyone hear me? Shall we play one?', welcome: 'You made it! Can you hear me okay?',
      wrongPw: 'That password is not right.', needPw: 'This room has a password.', noRoom: 'No room with that code. Please check it again.',
      steps: ['5 candidates', 'IPv6 direct', 'average 10.4 ms'], recDir: 'Documents/gachi/Recordings',
      nearby: [['Friday night jam', 'Mia'], ['Band practice', 'Leo']],
    },
    ja: {
      me: '自分', inst: 'ギター', room: '新しいルーム', jam: '金曜セッション',
      names: ['ゆい', 'はると', 'さくら', 'そうた', 'ひな', 'れん', 'あおい', 'ゆうと', 'めい', 'かいと', 'りこ', 'はやと', 'ことね', 'そら', 'みお'],
      insts: ['ボーカル', 'ベース', 'ドラム', 'ギター', 'キーボード', 'サックス', 'バイオリン', 'コーラス'],
      hello: 'みんな聞こえてる?一曲やってみよう', welcome: '来たね!音、ちゃんと聞こえる?',
      wrongPw: 'パスワードが違います。', needPw: 'パスワードのあるルームです。', noRoom: 'ルームが見つかりません。コードをもう一度確認してください。',
      steps: ['候補 5 件', 'IPv6 直結', '平均 10.4 ms'], recDir: 'ドキュメント/gachi/録音',
      nearby: [['金曜夜のセッション', 'ゆい'], ['バンド練習', 'はると']],
    },
  };
  // (`let`: the website's demo changes language in place, see demoRoom)
  let WORDS = (() => {
    const want = String(new URLSearchParams(location.search).get('lang') || navigator.language || 'ko').slice(0, 2).toLowerCase();
    return DEMO_WORDS[want] || DEMO_WORDS.en;
  })();

  /** The website's demo (?show): no waiting, no one coming in one by one. */
  const SHOW = new URLSearchParams(location.search).has('show');

  const DEMO_PEERS = [
    { id: 'p1', name: WORDS.names[0], instrument: WORDS.insts[0], hue: 320, conn: { type: 'p2p', ipv6: true, link: 'wired', encrypted: true, cipher: 'AES-256-GCM', pq: true }, netMs: 4.8, jitterMs: 0.35, loss: 0.0 },
    { id: 'p2', name: WORDS.names[1], instrument: WORDS.insts[1], hue: 190, conn: { type: 'p2p', ipv6: false, link: 'wifi', encrypted: true, cipher: 'AES-256-GCM', pq: true }, netMs: 6.2, jitterMs: 2.3, loss: 0.4 },
    { id: 'p3', name: WORDS.names[2], instrument: WORDS.insts[2], hue: 48, conn: { type: 'p2p', ipv6: false, link: 'wired', encrypted: true, cipher: 'AES-256-GCM', pq: true }, netMs: 15.5, jitterMs: 0.9, loss: 0.1 },
  ];

  /** Latency math shared by both backends (ms). */
  class BaseBackend extends Emitter {
    frameMs(n) { return (n / this.settings.sampleRate) * 1000; }
    /** Frames per packet we send. Setting 0 = automatic: what the engine uses now, else
     *  what fits the device buffer (the same rule as the engine's auto_packet_frames: the
     *  buffer itself up to 64, else its largest equal part that is not bigger). */
    packetFrames() {
      const s = this.settings;
      if (s.packetSize) return s.packetSize;
      if (this._packetFrames) return this._packetFrames;
      const b = s.bufferSize || 64;
      if (b <= 64) return Math.max(8, b);
      for (let d = 64; d >= 16; d--) if (b % d === 0) return d;
      return 64;
    }
    localMs() { return this.frameMs(this.settings.bufferSize) * 2; }
  }

  /* ═══════════════════ Native (Tauri) ═══════════════════ */
  /** The app's events the page hears for as long as it is open (the others: `listen` of
   *  their own). Every event the app sends must be heard: a test in the app (page_events)
   *  reads this list. 'close-wait' was missing from it: the window closed in a recording
   *  stayed open, and the recording and our sound to the room went on */
  const APP_EVENTS = ['stats', 'peer-joined', 'peer-left', 'chat', 'settings', 'notice', 'room', 'room-lost', 'kicked', 'metronome', 'recording', 'close-wait', 'network-changed'];

  class TauriBackend extends BaseBackend {
    constructor() {
      super();
      const { invoke } = window.__TAURI__.core;
      const { listen } = window.__TAURI__.event;
      this._invoke = invoke;
      this._listen = listen;
      this.settings = {
        device: '', sampleRate: 48000, bufferSize: 64, inputChannel: '1-2', outputChannel: '1-2',
        quality: 'pcm16', packetSize: 0, jitterMode: 'auto', jitterStyle: 'balanced', jitterPackets: 3, name: '나', instrument: '기타',
        metronomeVolume: 60, upnp: true, fixedPort: false, port: 24620, theme: 'system', showNearby: true, connection: 'device', recFormat: 'wav', recBits: 16, recMix: true, recDir: '', cipher: 'hardware', adaptersOff: [],
        // (the saved language: the app hands it to the page before it runs)
        language: window.GACHI_LANG || 'auto',
      };
      this.self = { gain: 0, level: 0, muted: false, monitor: false, monitorDb: 0, own: true, rec: true };
      this._devices = { devices: [], hasAsio: true };
      this.devicesLoaded = false;
      APP_EVENTS.forEach((ev) =>
        listen(ev, (e) => {
          if (ev === 'settings') this.settings = e.payload;
          // in a room: our real input+output buffer (the driver may differ from the setting)
          if (ev === 'stats' && typeof e.payload.localMs === 'number') this._localMs = e.payload.localMs;
          // the device's real format (it decides: ASIO panel / Windows settings)
          if (ev === 'stats' && e.payload.bufferFrames) this._bufferFrames = this.settings.bufferSize = e.payload.bufferFrames;
          if (ev === 'stats' && e.payload.packetFrames) this._packetFrames = e.payload.packetFrames;
          if (ev === 'stats' && e.payload.sampleRate) this._sampleRate = this.settings.sampleRate = e.payload.sampleRate;
          // the device's real input/output latency (the driver's report, or block-based)
          if (ev === 'stats' && e.payload.latency) this._latency = e.payload.latency;
          // DAW mode: the gachi plugin is connected (null: not in DAW mode)
          if (ev === 'stats' && 'plugin' in e.payload) this._plugin = !!e.payload.plugin;
          // another gachi plugin (a second track) waits: only one sends at a time
          if (ev === 'stats' && 'pluginWaiting' in e.payload) this._pluginWaiting = !!e.payload.pluginWaiting;
          // the others' sound comes back in what we send
          if (ev === 'stats' && 'feedback' in e.payload) this._feedback = !!e.payload.feedback;
          this.emit(ev, e.payload);
        }));
      // the steps of the joins under way, to the one each is for (see `joinRoom`). One ear
      // for as long as the page is open: one per join, made before the join was asked for,
      // let a cancel reach the app before the join it cancelled (which then went ahead),
      // and a join asked for later reach it first (and be taken over by the earlier one)
      this._joins = new Set();
      listen('connect-step', (e) => {
        const { id, state, detail, req } = e.payload;
        for (const j of this._joins) {
          if (j.req != null && req != null && j.req !== req) continue;
          j.onStep?.(id, state, detail);
        }
      });
      // settings first (instant): the home screen shows the saved name right away;
      // the device list (slower: ASIO drivers load) follows
      this.ready = false;
      invoke('get_settings').then((s) => {
        this.settings = s;
        this.ready = true;
        this.emit('settings', this.getSettings());
        // the page now shows the saved name, theme and colour: let the window appear
        // (after the next paint, so the first thing seen is the finished page)
        requestAnimationFrame(() => requestAnimationFrame(() => invoke('window_ready')));
        // the app may have been opened by an invite link
        invoke('take_pending_join').then((code) => code && window.gachiJoin?.(code));
      });
      // (none found: asked once more, a moment later, before the home screen says to install
      // a driver; see `refreshDevices`)
      this.refreshDevices({ again: true });
      this._pollLevels();
      listen('join-link', (e) => {
        invoke('take_pending_join');
        window.gachiJoin?.(e.payload.code);
      });
    }
    /** The meters, asked for ~30 times a second while the page shows them (`levelsWanted`,
     *  set by the page: a room or the settings on screen), and given out as 'levels'. Asked
     *  for, not listened to: every event is a script run in the page, and WebView2 kept
     *  something of each (the page grew by ~30 KB a second in a room). One question at a
     *  time: the next is asked when the last is answered. */
    _pollLevels() {
      const EVERY = 33, IDLE = 150;
      const ask = async () => {
        const t0 = performance.now();
        let wanted = false;
        try {
          wanted = !document.hidden && !!this.levelsWanted?.();
          if (wanted) {
            const lv = await this._invoke('take_levels');
            if (lv) this.emit('levels', lv);
          }
        } catch { /* the next one may do better */ }
        setTimeout(ask, wanted ? Math.max(0, EVERY - (performance.now() - t0)) : IDLE);
      };
      ask();
    }
    async call(cmd, args) {
      try { return await this._invoke(cmd, args); }
      catch (e) {
        const err = new Error(typeof e === 'string' ? e : e?.message || String(e));
        if (e && typeof e === 'object' && e.kind) err.kind = e.kind; // e.g. password_required
        throw err;
      }
    }
    getSettings() { return { ...this.settings }; }
    getDevices() { return this._devices.devices || []; }
    /** an ASIO driver is installed (else the home screen says how to get one) */
    hasAsio() { return !this.devicesLoaded || this._devices.hasAsio; }
    /** lists the ASIO drivers again (after installing one). `again`: none found, asked once
     *  more 2 s later first. Right after an install, the gachi the installer had just closed
     *  could still hold the driver: the first listing found nothing, the device opened fine
     *  a moment later, and the home screen asked to install a driver (and the settings had
     *  no device) until "check again" was pressed. */
    async refreshDevices({ again = false } = {}) {
      let found = await this._invoke('list_devices');
      if (again && !found?.hasAsio) {
        await wait(2000);
        found = await this._invoke('list_devices');
      }
      this._devices = found;
      this.devicesLoaded = true;
      this.emit('settings', this.getSettings());
      return this._devices.hasAsio;
    }
    /** → once the app has it (callers that need it applied first wait for it) */
    updateSettings(patch) {
      Object.assign(this.settings, patch);
      this.emit('settings', this.getSettings());
      return this.call('update_settings', { patch }).catch((e) => console.error(e));
    }
    checkNetwork() { return this.call('check_network'); }
    /** This PC's network adapters: `[{ name, description, internet, instead, idle }]`
     *  (`instead`: the app goes out through it in place of the one the internet goes
     *  through, which is unticked; `idle`: up without an address, as a VPN's is while the
     *  VPN is off). */
    listAdapters() { return this.call('list_adapters'); }
    /** rooms open on this network: [{code, name, host, locked, members, max_peers}] */
    nearbyRooms() { return this.call('nearby_rooms'); }
    /** open a connection to the server ahead of time (fast "방 만들기") */
    /** `req`: the page's number for the request (see `joinRoom`) */
    createRoom(opts, req) { return this.call('create_room', { opts, req: req ?? null }); }
    /** `req`: the page's number for the request: the steps of another one, still under way
     *  in the app, are not shown for this one */
    async joinRoom(code, onStep, password, req) {
      // (asked for at once, in the order the page asks: nothing waited for before it)
      const j = { req: req ?? null, onStep };
      this._joins.add(j);
      try { return await this.call('join_room', { code, password: password || null, req: req ?? null }); } finally { this._joins.delete(j); }
    }
    cancelJoin() { this.call('cancel_join'); }
    /** leaving: → true once nothing more of our sound goes to the room. `session`: only
     *  that room (`room.session`), not one entered since */
    stopSending(session) { return this.call('stop_sending', { session: session ?? null }); }
    /** → what came of a recording under way (as `setRecording(false)`), or null.
     *  `session`: only that room (`room.session`) */
    leaveRoom(session) { this._localMs = null; return this.call('leave_room', { session: session ?? null }); }
    localMs() { return this._localMs ?? super.localMs(); }
    // host: code on/off, size, new code → the app answers with a 'room' event
    setRoom({ open, maxPeers, newCode } = {}) {
      return this.call('set_room', { open: open ?? null, maxPeers: maxPeers ?? null, newCode: !!newCode });
    }
    /** the page is in the room: → a 'room' event with the room as it is now (who is in it:
     *  what was said of them before the page was in the room, it did not hear).
     *  `session`: only that room (`room.session`) */
    roomNow(session) { return this.call('room_now', { session: session ?? null }).catch(() => {}); }
    setPeer(id, patch) { this.call('set_peer', { id, patch }); }
    /** host: put a member out of the room (they cannot come back in) */
    kickPeer(id) { this.call('kick_peer', { id }).catch((e) => this.emit('notice', { text: e.message })); }
    setSelf(patch) { Object.assign(this.self, patch); this.call('set_self', { patch }); }
    setMaster(db) { this.call('set_master', { db }); }
    sendChat(text) { this.call('send_chat', { text }); }
    // the server answers everyone (us too) with a shared start time → 'metronome' event
    setMetronome({ on, bpm, beats, countIn = 0 }) { this.call('set_metronome', { on, bpm, beats, countIn }).catch((e) => console.error(e)); }
    // settings screen outside a room: open the device for the input meter / test tone
    setPreview(on) { return this.call('set_preview', { on }); }
    probeDevice() { return this.call('probe_device'); }
    restartApp() { return this.call('restart_app'); }
    /** the window was closed with a recording to write out ('close-wait'): → true once
     *  every one is, false if one could not be */
    waitSaving() { return this.call('wait_saving'); }
    closeApp() { return this.call('close_app'); }
    stayOpen() { return this.call('stay_open'); }
    /** the ASIO driver's own settings window */
    openControlPanel() { return this.call('open_control_panel'); }
    /** `session`: only that room (`room.session`), not one entered since */
    setRecording(on, session) { return this.call('set_recording', { on, session: session ?? null }); }
    playTestTone() { return this.call('play_test_tone'); }
    /** `dir`: a recording's own folder, as its "saved" message says it (else the
     *  recordings folder of the settings) */
    openRecordings(dir) { return this.call('open_recordings', { dir: dir ?? null }); }
    /** the recordings' folder: { path, picked, missing, defaultPath } */
    recordingsFolder() { return this.call('recordings_folder'); }
    /** Windows' folder picker: → the folder picked (kept already), or null (cancelled) */
    pickRecordingsFolder() { return this.call('pick_recordings_folder'); }
    openLogs() { this.call('open_logs').catch(() => {}); }
    openRepo() { this.call('open_repo').catch(() => {}); }
    /** the feature guide (FEATURES.md on GitHub, in the app's language) */
    openFeatures() { this.call('open_features').catch(() => {}); }
    appVersion() { return this.call('app_version'); }
    /** a newer version, if one is out: { version } or null */
    checkUpdate() { return this.call('check_update'); }
    /** downloads, checks and starts the installer; the app then closes. onProgress(done, total) */
    async installUpdate(onProgress) {
      const un = await this._listen('update-progress', (e) => onProgress?.(e.payload.done, e.payload.total));
      try { return await this.call('install_update'); } finally { un(); }
    }
    openRelease() { this.call('open_release').catch(() => {}); }
    qrSvg(text) { return this.call('qr_svg', { text }); }
  }

  /* ═══════════════════ Mock (browser preview) ═══════════════════ */
  class MockBackend extends BaseBackend {
    constructor() {
      super();
      this.ready = true;
      this._sampleRate = 48000; this._bufferFrames = 64;
      this.settings = {
        device: 'focusrite', sampleRate: 48000, bufferSize: 64, inputChannel: '1-2', outputChannel: '1-2',
        quality: 'pcm16', packetSize: 0, jitterMode: 'auto', jitterStyle: 'balanced', jitterPackets: 3,
        name: WORDS.me, instrument: WORDS.inst, metronomeVolume: 60, upnp: true, fixedPort: false, port: 24620,
        // ?theme=dark|light: the preview (and the website's demo) in that look
        theme: new URLSearchParams(location.search).get('theme') || 'system', showNearby: true, connection: 'device', recFormat: 'wav', recBits: 16, recMix: true, recDir: '', cipher: 'hardware', adaptersOff: [],
        // ?lang=en / ?lang=ja: the preview in another language
        language: new URLSearchParams(location.search).get('lang') || 'auto',
      };
      this.self = { gain: 0, level: 0, muted: false, monitor: false, monitorDb: 0, own: true, rec: true };
      this.master = 0;
      this.room = null;
      this.peers = new Map();
      this._timers = [];
      this._joinToken = 0;
      this._levels = {};
      this._t0 = performance.now();
      setInterval(() => this._tick(), 33);
      setInterval(() => this._drift(), 1000);
    }

    /* ── settings ── */
    getSettings() { return { ...this.settings }; }
    getDevices() { return DEVICES.ASIO; }
    hasAsio() { return !/[?&]noasio/.test(location.search); }
    async refreshDevices() { this.emit('settings', this.getSettings()); return this.hasAsio(); }
    updateSettings(patch) {
      Object.assign(this.settings, patch);
      this.emit('settings', this.getSettings());
      this._emitStats();
    }
    async checkNetwork() {
      await wait(900);
      // (as the app: not looked at through an adapter unticked in the settings. With the
      // cable unticked: through Wi-Fi, which leads to the same router, and no port opened)
      const off = this.settings.adaptersOff || [];
      if (off.includes('Ethernet') && off.includes('Wi-Fi')) return { link: 'wired', ipv6: false, nat: 'adapter_off', upnp: false };
      if (off.includes('Ethernet')) return { link: 'wifi', ipv6: false, nat: 'cone', upnp: false, above: 'none', serverRtt: 9 };
      return { link: 'wired', ipv6: true, nat: 'cone', upnp: true, above: 'none', serverRtt: 7 };
    }
    async listAdapters() {
      await wait(200);
      const off = this.settings.adaptersOff || [];
      return [
        { name: 'Ethernet', description: 'Intel(R) Ethernet Controller I225-V', internet: true },
        { name: 'Wi-Fi', description: 'Intel(R) Wi-Fi 6 AX200 160MHz', internet: false, instead: off.includes('Ethernet') && !off.includes('Wi-Fi') },
        { name: 'Tailscale', description: 'Tailscale Tunnel', internet: false },
        { name: 'WireGuard Tunnel', description: 'WireGuard Tunnel', internet: false, idle: true },
      ];
    }

    /* ── latency model (ms) ── */
    autoPackets(p) {
      const pkt = this.frameMs(this.packetFrames());
      return Math.min(12, Math.max(1, Math.ceil((p.jitterMs * 2.5) / pkt)));
    }
    _view(p) {
      const s = this.settings;
      const packets = p.jitterAuto
        ? (s.jitterMode === 'manual' ? s.jitterPackets : this.autoPackets(p))
        : p.jitterPackets;
      const b = {
        inBuf: (64 / 48000) * 1000, // peer's own input buffer (reported by peer)
        net: p.netNow,
        jitter: packets * this.frameMs(this.packetFrames()),
        outBuf: this.frameMs(s.bufferSize),
      };
      const total = Object.values(b).reduce((a, v) => a + v, 0);
      const { speed, base, netNow, ...rest } = p;
      const stream = { bits: 24, channels: 2, sampleRate: 48000, packetFrames: 64 };
      const jitterMode = !p.jitterAuto ? 'peer' : s.jitterMode === 'manual' ? 'room' : 'auto';
      return { ...rest, stream, packets, autoPackets: this.autoPackets(p), jitterMode, rateFar: false, ourRate: s.sampleRate, breakdown: b, total, rtt: netNow * 2 };
    }

    /* ── rooms ── */
    getRoom() { return this.room && { ...this.room, peers: [...this.peers.values()].map((p) => this._view(p)) }; }

    async createRoom({ name, maxPeers = 4, password = '' } = {}) {
      await wait(SHOW ? 0 : 350);
      // (a picture for the website: the same made-up code in every one)
      let code = new URLSearchParams(location.search).get('shot') ? 'K7MQ2X' : '';
      for (let i = code.length; i < 6; i++) code += CODE_ALPHABET[Math.floor(Math.random() * CODE_ALPHABET.length)];
      this._openRoom({ code, name: name || WORDS.room, maxPeers, isHost: true, hasPassword: !!password });
      // ?peers=15: a full room at once (to look at big rooms); ?peers=0: alone
      const asked = new URLSearchParams(location.search).get('peers');
      if (asked !== null) {
        const many = Math.min(15, +asked || 0);
        for (let i = 0; i < many; i++) {
          // (the website's demo: everyone there at once; the preview: coming in one by one)
          if (SHOW) this._addPeer(this._demoPeer(i), { silent: true });
          else this._later(300 + i * 120, () => this._addPeer(this._demoPeer(i)));
        }
        return this.getRoom();
      }
      this._later(3000, () => this._addPeer(DEMO_PEERS[0]));
      this._later(6500, () => this._addPeer(DEMO_PEERS[1]));
      this._later(10000, () => this.emit('chat', { from: 'p1', text: WORDS.hello }));
      return this.getRoom();
    }

    /** The made-up person number `i` of a room full of them, in the words of now. */
    _demoPeer(i) {
      const { names, insts } = WORDS;
      return { ...DEMO_PEERS[i % DEMO_PEERS.length], id: 'p' + (i + 1), name: names[i % names.length], instrument: insts[i % insts.length], hue: (i * 47 + 20) % 360 };
    }

    /** The website's demo (worker/demo/demo.js), at once: the made-up words in `lang`, and
     *  `peers` others in the room (the first ones of the list: added or let go). */
    demoRoom({ lang, peers } = {}) {
      if (lang) WORDS = DEMO_WORDS[lang] || DEMO_WORDS.en;
      if (!this.room) return;
      const want = Math.max(0, Math.min(15, peers ?? this.peers.size));
      for (const id of [...this.peers.keys()].slice(want)) this.kickPeer(id);
      for (let i = this.peers.size; i < want; i++) this._addPeer(this._demoPeer(i), { silent: true });
      [...this.peers.values()].forEach((p, i) => { p.name = WORDS.names[i % WORDS.names.length]; p.instrument = WORDS.insts[i % WORDS.insts.length]; });
      this.room.name = WORDS.jam;
      this.emit('room', this.getRoom());
    }

    async joinRoom(code, onStep, password) {
      // demo: code PWPW22 is a password room (password 1234)
      if (code === 'PWPW22' && password !== '1234') {
        const err = new Error(password ? WORDS.wrongPw : WORDS.needPw);
        err.kind = password ? 'wrong_password' : 'password_required';
        throw err;
      }
      const token = ++this._joinToken;
      const steps = [
        ['signal', 420, '7 ms'],
        ['exchange', 480, WORDS.steps[0]],
        ['punch', 700, WORDS.steps[1]],
        ['measure', 650, WORDS.steps[2]],
      ];
      for (const [id, ms, detail] of steps) {
        onStep?.(id, 'doing');
        await wait(ms);
        if (token !== this._joinToken) throw new Error('cancelled');
        if (id === 'signal' && code === 'ZZZZZZ') throw new Error(WORDS.noRoom);
        onStep?.(id, 'done', detail);
      }
      await wait(250);
      if (token !== this._joinToken) throw new Error('cancelled');
      this._openRoom({ code, name: WORDS.jam, maxPeers: 4, isHost: false });
      this._addPeer(DEMO_PEERS[0], { isHost: true, silent: true });
      this._addPeer(DEMO_PEERS[1], { silent: true });
      this._later(4000, () => this.emit('chat', { from: 'p1', text: WORDS.welcome }));
      this._later(8000, () => this._addPeer(DEMO_PEERS[2]));
      return this.getRoom();
    }
    cancelJoin() { this._joinToken++; }

    stopSending() { return Promise.resolve(true); }
    leaveRoom(session) {
      if (session != null && this.room?.session !== session) return Promise.resolve(null);
      this._timers.forEach(clearTimeout);
      this._timers = [];
      const rec = this.recording ? { recording: false, files: this.peers.size + 1, seconds: (Date.now() - this._recStart) / 1000, dir: WORDS.recDir } : null;
      this.peers.clear();
      this.room = null;
      this.recording = false;
      return Promise.resolve(rec);
    }

    _openRoom(r) {
      this.leaveRoom();
      this._sessions = (this._sessions || 0) + 1;
      this.room = { open: true, ...r, session: this._sessions, startedAt: Date.now(), safetyCode: '4829 1305 7716 0042', safetyBehind: [] };
    }
    _later(ms, fn) { this._timers.push(setTimeout(fn, ms)); }
    _addPeer(def, { isHost = false, silent = false } = {}) {
      if (!this.room || this.peers.size + 1 >= this.room.maxPeers) return;
      const p = {
        ...def, isHost, volume: 0, pan: 0, mute: false, solo: false, rec: true, copies: !!def.copies,
        jitterAuto: true, jitterPackets: 3, netNow: def.netMs,
        speed: 1.2 + Math.random() * 2, base: 0.5 + Math.random() * 0.3,
      };
      this.peers.set(p.id, p);
      this.emit('peer-joined', { peer: this._view(p), silent });
    }

    kickPeer(id) { if (this.peers.delete(id)) { delete this._levels[id]; this.emit('peer-left', { id }); } }
    /* ── mixer ── */
    setPeer(id, patch) {
      const p = this.peers.get(id);
      if (!p) return;
      if ('jitterPackets' in patch) patch.jitterPackets = Math.min(512, Math.max(1, patch.jitterPackets));
      Object.assign(p, patch);
      this._emitStats();
    }
    setSelf(patch) { Object.assign(this.self, patch); }
    setMaster(db) { this.master = db; }
    sendChat(_text) { /* would go over the data channel */ }
    setMetronome(m) { this.metronome = m; }
    async setRecording(on, _session) {
      this.recording = on;
      if (on) { this._recStart = Date.now(); return { recording: true }; }
      return { recording: false, files: this.peers.size + 1, seconds: (Date.now() - this._recStart) / 1000, dir: WORDS.recDir };
    }
    async playTestTone() { /* native: plays a 1 kHz sine on the output */ }
    async openRecordings(_dir) {}
    async recordingsFolder() {
      const def = 'C:\\Users\\me\\Documents\\gachi\\Recordings';
      const picked = this.settings.recDir || '';
      return { path: picked || def, picked: !!picked, missing: /missing|nodrive/i.test(picked), driveMissing: /nodrive/i.test(picked), defaultPath: def };
    }
    async pickRecordingsFolder() {
      await wait(300);
      this.settings.recDir = 'D:\\Jam\\Recordings';
      this.emit('settings', this.getSettings());
      return this.settings.recDir;
    }
    openLogs() {}
    openRepo() {}
    openFeatures() {}
    async appVersion() { return '0.13.1'; }
    // (preview: add ?update to the address to see a newer version announced; ?update=fail
    // to see an update stop on a bad signature)
    async checkUpdate() {
      await new Promise((r) => setTimeout(r, 300));
      if (!new URLSearchParams(location.search).has('update')) return null;
      // (always one above this one's, whatever this one's is)
      const [major, minor] = (await this.appVersion()).split('.');
      return { version: `${major}.${+minor + 1}.0` };
    }
    async installUpdate(onProgress) {
      const total = 11_230_267;
      for (let done = 0; done < total; done += 180_000) {
        onProgress?.(done, total);
        await new Promise((r) => setTimeout(r, 80));
      }
      if (new URLSearchParams(location.search).get('update') === 'fail') {
        throw new Error(window.tr ? window.tr('update.bad_signature') : 'bad signature');
      }
      onProgress?.(total, total);
      await new Promise(() => {}); // (the real app closes here)
    }
    openRelease() {}
    async setPreview() {}
    async probeDevice() {}
    async restartApp() { location.reload(); }
    waitSaving() { return Promise.resolve(true); }
    closeApp() { return Promise.resolve(); }
    stayOpen() { return Promise.resolve(); }
    roomNow(session) {
      if (this.room && (session == null || this.room.session === session)) this.emit('room', this.getRoom());
      return Promise.resolve();
    }
    async setRoom({ open, maxPeers, newCode } = {}) {
      if (!this.room) return;
      const count = this.peers.size + 1;
      if (maxPeers != null) this.room.maxPeers = Math.min(16, Math.max(count, 2, maxPeers));
      if (open != null) this.room.open = open;
      if (newCode) this.room.code = Array.from({ length: 6 }, () => 'ABCDEFGHJKMNPQRSTUVWXYZ23456789'[Math.floor(Math.random() * 31)]).join('');
      this.emit('room', this.getRoom());
    }
    async nearbyRooms() {
      return [{ code: 'K7MQ2X', name: WORDS.nearby[0][0], host: WORDS.nearby[0][1], locked: false, members: 2, max_peers: 4 },
        { code: 'P3RT8W', name: WORDS.nearby[1][0], host: WORDS.nearby[1][1], locked: true, members: 4, max_peers: 4 }];
    }
    async qrSvg() { return null; } // browser preview draws it with qrcode.js instead

    /* ── simulation ── */
    _drift() {
      for (const p of this.peers.values()) {
        const target = p.netMs + (Math.random() - 0.5) * p.jitterMs * 0.6;
        p.netNow += (target - p.netNow) * 0.5;
        p.loss = Math.max(0, +(p.loss + (Math.random() - 0.5) * 0.1).toFixed(2));
      }
      this._emitStats();
    }
    _emitStats() {
      if (!this.room) return;
      this.emit('stats', { peers: [...this.peers.values()].map((p) => this._view(p)) });
    }
    _tick() {
      const t = (performance.now() - this._t0) / 1000;
      const gen = (key, active, speed, base, phase) => {
        const prev = this._levels[key] || [0, 0];
        let target = 0;
        if (active) {
          const env = Math.sin(t * speed + phase) * 0.5 + 0.5;
          target = base * (0.45 + 0.55 * env) * (0.8 + Math.random() * 0.2);
          if (Math.sin(t * speed * 0.21 + phase) < -0.75) target *= 0.15; // phrase rests
        }
        const step = (cur, tgt) => cur + (tgt - cur) * (tgt > cur ? 0.6 : 0.12);
        const lv = [step(prev[0], target), step(prev[1], target * (0.9 + Math.random() * 0.1))];
        this._levels[key] = lv;
        return lv;
      };
      const lvl = this.self.level ?? 0;
      const gain = lvl <= -60 ? 0 : Math.min(1.6, Math.pow(10, (this.self.gain + lvl) / 20));
      const self = gen('self', !this.self.muted, 2.3, Math.min(0.98, 0.6 * gain), 0);
      const peers = {};
      let i = 1;
      // (as the app shows them: after the volume, mute and solo set here)
      const anySolo = [...this.peers.values()].some((p) => p.solo);
      for (const p of this.peers.values()) {
        const heard = !p.mute && (!anySolo || p.solo) && p.volume > -60;
        // (turned up, someone goes over full scale, as in the app: the bar and its figure show it)
        peers[p.id] = gen(p.id, heard, p.speed, Math.min(p.volume > 0 ? 2 : 0.99, p.base * Math.pow(10, p.volume / 20)), i++ * 1.7);
      }
      const all = [self, ...Object.values(peers)];
      const m = Math.pow(10, this.master / 20);
      const master = [0, 1].map((c) => Math.max(...all.map((l) => l[c])) * m);
      // demo interface: mic on input 1, PC audio on the loopback pair 5/6
      const bg = gen('loop', true, 1.1, 0.45, 3.3);
      // (a big one, see `BIG`: something on its last two inputs as well)
      const n = DEVICES.ASIO[0].inputs, last = BIG > 2 ? n - 2 : -1;
      const inputs = Array.from({ length: n }, (_, c) => (c === 0 ? self[0] : c === 4 || c === last ? bg[0] : c === 5 || c === last + 1 ? bg[1] : 0));
      this.emit('levels', { self, peers, master, inputs });
    }
  }

  // Inside the desktop app Tauri injects window.__TAURI__ (withGlobalTauri); in a plain browser use the mock.
  window.backend = window.__TAURI__ ? new TauriBackend() : new MockBackend();
  window.CODE_ALPHABET = CODE_ALPHABET;
})();
