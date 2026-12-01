// node cycle.mjs <times> : the running app (debug port 9333) opens a room and leaves it,
// that many times. For soak.sh.
const times = +process.argv[2] || 3;
const pages = await (await fetch('http://127.0.0.1:9333/json')).json();
const ws = new WebSocket(pages.find((p) => p.type === 'page').webSocketDebuggerUrl);
await new Promise((r, no) => { ws.onopen = r; ws.onerror = no; });
const js = `(async () => {
  const w = (ms) => new Promise((r) => setTimeout(r, ms));
  const inRoom = () => document.querySelector('.screen.active')?.id === 'screen-room';
  let opened = 0;
  for (let i = 0; i < ${times}; i++) {
    document.querySelector('#btn-create').click();
    for (let k = 0; k < 80 && !inRoom(); k++) await w(100);
    if (!inRoom()) continue;
    opened++;
    await w(1200);
    document.querySelectorAll('.modal-backdrop.open [data-close]').forEach((b) => b.click());
    await w(200);
    const b = document.querySelector('#btn-leave');
    b.click(); await w(250); b.click();
    for (let k = 0; k < 60 && inRoom(); k++) await w(100);
    await w(700);
  }
  return opened;
})()`;
const done = new Promise((r) => {
  ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id === 1) r(m.result?.result?.value); };
});
ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression: js, awaitPromise: true, returnByValue: true } }));
const opened = await Promise.race([done, new Promise((r) => setTimeout(() => r(-1), 60000))]);
ws.close();
console.log(opened);
process.exit(opened === times ? 0 : 1);
