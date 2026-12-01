// node stress.mjs <seed> <actions> : the running app (debug port 9333) put through its
// actions in a random order, quickly. Says each one; stops when the app is gone.
// Started by run.sh. It opens rooms on the real server, opens and closes the real audio
// device, and records: the recordings it makes are left in the recordings folder (none
// with --no-rec), and the settings it changes are put back at the end.
const seed0 = +process.argv[2] || 1, N = +process.argv[3] || 200;
let seed = seed0;
const rnd = () => ((seed = (seed * 1664525 + 1013904223) >>> 0) / 2 ** 32);
const pick = (a) => a[Math.floor(rnd() * a.length)];
const pages = await (await fetch('http://127.0.0.1:9333/json')).json();
const ws = new WebSocket(pages.find((p) => p.type === 'page').webSocketDebuggerUrl);
let id = 0, gone = false; const waiting = new Map();
ws.onmessage = (e) => { const m = JSON.parse(e.data); if (waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } };
ws.onclose = () => { gone = true; for (const r of waiting.values()) r({ gone: true }); };
await new Promise((r) => (ws.onopen = r));
const ev = (js) => new Promise((r) => { const i = ++id; waiting.set(i, r); ws.send(JSON.stringify({ id: i, method: 'Runtime.evaluate', params: { expression: js, awaitPromise: true, returnByValue: true } })); setTimeout(() => r({ timeout: true }), 20000); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const W = 'const w=(ms)=>new Promise(r=>setTimeout(r,ms)); const $=(s)=>document.querySelector(s); const inRoom=()=>$(".screen.active")?.id==="screen-room"; const setOpen=()=>$("#modal-settings").classList.contains("open");';
// what can be done; each says what it did (or "-" when it does not apply now)
const A = {
  create: `if(inRoom()) return '-'; $('#btn-create').click(); return 'create'`,
  createWait: `if(inRoom()) return '-'; $('#btn-create').click(); await w(3500); return 'create+wait '+$(".screen.active")?.id`,
  leave: `if(!inRoom()) return '-'; document.querySelectorAll('.modal-backdrop.open').forEach(m=>{ if(m.id!=='modal-settings') m.classList.remove('open') }); const b=$('#btn-leave'); b.click(); await w(250); b.click(); return 'leave'`,
  settings: `if(setOpen()){ $('#modal-settings [data-close]').click(); return 'settings close' } [...document.querySelectorAll('[data-open=settings]')].find(b=>b.offsetParent)?.click(); return 'settings open'`,
  tab: `if(!setOpen()) return '-'; const t=['audio','network','display','about'][Math.floor(Math.random()*4)]; $('[data-tab='+t+']').click(); return 'tab '+t`,
  rec: `if(!inRoom()) return '-'; $('#rec-btn').click(); return 'rec toggle'`,
  metro: `if(!inRoom()) return '-'; $('#metro-toggle').click(); return 'metro toggle'`,
  quality: `const q=backend.getSettings().quality==='pcm16'?'pcm24':'pcm16'; backend.updateSettings({quality:q}); return 'quality '+q`,
  input: `const v=['1','1-2','2','3-4'][Math.floor(Math.random()*4)]; backend.updateSettings({inputChannel:v}); return 'input '+v`,
  packet: `const v=[0,16,32,64][Math.floor(Math.random()*4)]; backend.updateSettings({packetSize:v}); return 'packet '+v`,
  refresh: `backend.refreshDevices(); return 'refresh devices'`,
  tone: `backend.call('play_test_tone').catch(()=>{}); return 'tone'`,
  probe: `backend.probeDevice().catch(()=>{}); return 'probe'`,
  preview: `const on=Math.random()<.5; backend.setPreview(on).catch(()=>{}); return 'preview '+on`,
  mute: `backend.setSelf({muted:!backend.self.muted}); return 'mute'`,
  monitor: `backend.setSelf({monitor:!backend.self.monitor}); return 'monitor'`,
  fader: `backend.setSelf({level:-Math.floor(Math.random()*40), gain: Math.floor(Math.random()*12)}); backend.setMaster(-Math.floor(Math.random()*20)); return 'levels'`,
  jitter: `const m=backend.getSettings().jitterMode==='auto'?'manual':'auto'; backend.updateSettings({jitterMode:m}); return 'jitter '+m`,
  upnp: `backend.updateSettings({upnp:!backend.getSettings().upnp}); return 'upnp toggle'`,
  wait: `await w(1200); return 'wait'`,
  longwait: `await w(4000); return 'long wait'`,
};
const weights = { create: 6, createWait: 9, leave: 6, settings: 8, tab: 3, rec: 5, metro: 3, quality: 4, input: 4, packet: 3, refresh: 3, tone: 3, probe: 4, preview: 4, mute: 2, monitor: 2, fader: 2, jitter: 2, upnp: 1, wait: 6, longwait: 3 };
// --no-rec: nothing is recorded (no folders left in the recordings folder)
if (process.argv.includes('--no-rec')) delete weights.rec;
const bag = Object.entries(weights).flatMap(([k, n]) => Array(n).fill(k));
// (the PC's own settings are put back at the end)
const KEEP = ['quality','inputChannel','packetSize','jitterMode','upnp'];
await ev(`window.__keep = Object.fromEntries(${JSON.stringify(KEEP)}.map(k=>[k, backend.getSettings()[k]])); window.__self = {...backend.self}; 1`);
let done = 0, last = '';
for (let i = 0; i < N && !gone; i++) {
  const a = pick(bag);
  const r = await ev(`(async()=>{${W} ${A[a]} })()`);
  if (r.gone || gone) break;
  last = r.timeout ? a + ' (no answer in 20 s)' : (r.result?.result?.value ?? a + ' ?' + JSON.stringify(r.result?.exceptionDetails?.exception?.description || '').slice(0, 80));
  if (last !== '-') { done++; console.log(i, last); }
  await sleep(pick([30, 80, 200, 500, 900]));
}
console.log(gone ? `GONE after ${done} actions (seed ${seed0}); last: ${last}` : `still up after ${done} actions (seed ${seed0})`);
if (!gone) { await ev(`backend.updateSettings(window.__keep); backend.setSelf({muted: window.__self.muted, monitor: window.__self.monitor, level: 0, gain: 0}); backend.setMaster(0); 1`); await ev(`(async()=>{${W} if(setOpen()) $('#modal-settings [data-close]').click(); if(inRoom()){ document.querySelectorAll('.modal-backdrop.open').forEach(m=>m.classList.remove('open')); const b=$('#btn-leave'); b.click(); await w(250); b.click(); } await w(1500); return 1 })()`); ws.close(); }
process.exit(0);
