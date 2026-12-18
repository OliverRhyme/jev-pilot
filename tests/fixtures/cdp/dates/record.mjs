// Records a read of a form with date, time, month and week inputs.
// usage: node record.mjs <chrome binary> <out dir> [extra browser flags]
// (--no-sandbox, say, on a Linux that turns off unprivileged user namespaces)
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, existsSync, writeFileSync, rmSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import http from 'node:http';

const [chrome, out, ...extra] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const profile = mkdtempSync(join(process.env.SCRATCH || tmpdir(), 'profile-'));
const page = `<!doctype html><html><head><title>Grant</title></head><body>
<h2>Grant access</h2>
<form method="post" action="/grant" onsubmit="return false">
  <label>Person <input name="person" required></label>
  <label>Until (UTC) <input type="datetime-local" name="until"></label>
  <label>Day <input type="date" name="day" value="2030-01-02"></label>
  <label>At <input type="time" name="at"></label>
  <label>Month <input type="month" name="month"></label>
  <label>Week <input type="week" name="week"></label>
  <label>Why <input name="reason" required></label>
  <button>Grant</button>
</form>
</body></html>`;
const server = http.createServer((_, res) => { res.setHeader('content-type', 'text/html; charset=utf-8'); res.end(page); });
await new Promise(r => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/grant`;
const proc = spawn(chrome, ['--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run',
  '--no-default-browser-check', '--headless', '--window-size=1280,800', ...extra, 'about:blank'], { stdio: 'ignore' });
const portFile = join(profile, 'DevToolsActivePort');
for (let i = 0; i < 100 && !existsSync(portFile); i++) await new Promise(r => setTimeout(r, 100));
const [port, path] = readFileSync(portFile, 'utf8').split('\n');
const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
await new Promise(r => ws.addEventListener('open', r));
let id = 0; const pending = new Map();
ws.addEventListener('message', m => { const msg = JSON.parse(m.data);
  if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } });
const call = (method, params = {}, sessionId) => new Promise(resolve => {
  const i = ++id; pending.set(i, resolve); ws.send(JSON.stringify({ id: i, method, params, sessionId })); });
const save = (name, value) => writeFileSync(join(out, name), JSON.stringify(value, null, 1) + '\n');

try {
  save('version.json', (await call('Browser.getVersion')).result);
  const created = (await call('Target.createTarget', { url: 'about:blank' })).result;
  const session = (await call('Target.attachToTarget', { targetId: created.targetId, flatten: true })).result.sessionId;
  await call('Page.enable', {}, session);
  await call('Page.navigate', { url }, session);
  await new Promise(r => setTimeout(r, 1500));
  const tree = (await call('Page.getFrameTree', {}, session)).result;
  save('frame-tree.json', tree);
  save('ax-0.json', (await call('Accessibility.getFullAXTree', { frameId: tree.frameTree.frame.id }, session)).result);
  save('snapshot.json', (await call('DOMSnapshot.captureSnapshot', { computedStyles: [], includePaintOrder: true, includeDOMRects: true }, session)).result);
  save('layout-metrics.json', (await call('Page.getLayoutMetrics', {}, session)).result);
  save('targets.json', (await call('Target.getTargets')).result);
} finally {
  try { await call('Browser.close'); } catch {}
  ws.close(); server.close(); proc.kill();
  await new Promise(r => setTimeout(r, 500));
  rmSync(profile, { recursive: true, force: true });
}
