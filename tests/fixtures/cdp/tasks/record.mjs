// Records a read of a page that lists tasks in a table, one form per row.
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
const page = `<!doctype html><html><head><title>Tasks</title></head><body>
<h2>Tasks</h2>
<h3>Identity6</h3>
<table>
  <thead><tr><th>Task</th><th>Title</th><th></th></tr></thead>
  <tbody>
  <tr>
    <td>T-002</td><td><bdi>Check edge DNS</bdi></td>
    <td><form onsubmit="return false"><label>Why <input name="reason"></label> <button>Reassign</button></form></td>
  </tr>
  <tr>
    <td>T-003</td><td><bdi>Rotate signing keys</bdi></td>
    <td><form onsubmit="return false"><label>Why <input name="reason"></label> <button>Reassign</button></form></td>
  </tr>
  <tr>
    <td>T-004</td><td><bdi>Renew the wildcard certificate</bdi></td>
    <td><form onsubmit="return false"><label>Why <input name="reason"></label> <button>Reassign</button></form></td>
  </tr>
  <tr>
    <td>T-005</td><td><bdi>Archive old audit logs</bdi></td>
    <td><form onsubmit="return false"><label>Why <input name="reason"></label> <button>Reassign</button></form></td>
  </tr>
  </tbody>
</table>
<p><a href="#a">Evidence</a> · <a href="#b">Notes</a> · <a href="#c">Graph</a></p>
</body></html>`;
const server = http.createServer((_, res) => { res.setHeader('content-type', 'text/html; charset=utf-8'); res.end(page); });
await new Promise(r => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/tasks`;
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
