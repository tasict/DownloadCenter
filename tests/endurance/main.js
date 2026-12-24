// The endurance run inside the container (see run.sh). HOURS long:
//   - 20 clients download links, of an administrator and of a regular user:
//     fast, slow, from servers without ranges, paused and continued, removed
//     half way. What arrives is compared with what was sent
//   - 50 torrents seed; every five minutes one leaves and another comes, which
//     is downloaded from the client outside or found at its destination. That
//     client also takes some of them back
//   - somebody has the page open, another the event stream, a third a webhook
//   - in the first half one engine after the other is killed, every EVERY
//     seconds. In the second half they are left alone, so that their memory can
//     be compared as well
'use strict';
const fs = require('fs'), http = require('http'), path = require('path'), zlib = require('zlib'), { execFileSync } = require('child_process');
const C = '/contract/lib';
const nas = require(`${C}/nas`), { Dcd } = require(`${C}/dcd`), { Peer } = require(`${C}/peer`), torrents = require(`${C}/torrents`);
const { request, multipart, stream, trace } = require(`${C}/client`), { LAN } = require(`${C}/world`);

const HOURS = Number(process.env.HOURS) || 72, EVERY = (Number(process.env.EVERY) || 3600) * 1000;
const API = '/DownloadCenter/api/v1', PORT = 18780, OUT = '/out', TOTAL = HOURS * 3600e3, born = Date.now(), end = born + TOTAL;
const LINKS = 20, SEEDS = 50, SLOW = 45 * 60e3, GROWTH = 5 * 1024;
const TEMP = [nas.V1, nas.V2].map((v) => `${v}/@DownloadCenterTemp`);
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));
const rnd = (a, b) => a + Math.floor(Math.random() * (b - a + 1)), chance = (p) => Math.random() < p, pick = (l) => l[rnd(0, l.length - 1)];
const running = () => Date.now() < end && !stopped;
const nap = async (ms) => { for (const t = Date.now() + ms; running() && Date.now() < t;) await sleep(Math.min(1000, Math.max(1, t - Date.now()))); };
const count = {}, faults = [], samples = [];
let stopped = false, dcd, signin, peer, n = 0;

const add = (what, by = 1) => { count[what] = (count[what] || 0) + by; };
const say = (text) => fs.appendFileSync(`${OUT}/log.txt`, `${new Date().toISOString()} ${text}\n`);
const fault = (text) => { faults.push(text); add('faults'); say(`FAULT ${text}`); verdict('RUNNING'); };
function verdict(first) {
  const hours = ((Date.now() - born) / 3600e3).toFixed(2);
  fs.writeFileSync(`${OUT}/verdict.txt`, `${first}\nafter ${hours} of ${HOURS} hours\n${JSON.stringify(count, null, 1)}\n${faults.slice(0, 50).join('\n')}\n`);
}

function who(as) {
  return { 'X-DC-Auth': dcd.secret, 'X-DC-Remote': '10.77.0.9', 'X-DC-Scheme': 'https', Cookie: `NAS_SID=sid-${as}`, 'X-Requested-With': 'XMLHttpRequest' };
}
async function call(method, p, { as = 'admin', json, form, headers = {} } = {}) {
  let body, type = {};
  if (json !== undefined) { body = JSON.stringify(json); type = { 'Content-Type': 'application/json' }; }
  if (form) { const f = multipart(form); body = f.body; type = { 'Content-Type': f.type }; }
  const r = await request({ port: PORT, method, path: API + p, headers: { ...who(as), ...type, ...headers }, body, timeout: 60000 });
  add('requests');
  if (r.status >= 500) fault(`${method} ${p}: ${r.status} ${r.text}`);
  return r;
}
const task = async (id, as) => (await call('GET', `/tasks/${id}`, { as })).json.task;
const world = (method, p) => request({ host: LAN, port: 8000, method, path: `/ctl/${p}` }).then((r) => (r.raw.length ? JSON.parse(r.raw.toString()) : null));

// until waits for a state. A task that fails, or takes far too long, is a fault.
async function until(id, as, want, what) {
  for (const t = Date.now() + SLOW; ;) {
    const x = await task(id, as);
    if (x && want.includes(x.state)) return x;
    if (!x || x.state === 'error' || Date.now() > t) { fault(`${what}: ${want} never came: ${JSON.stringify(x)}`); return null; }
    await sleep(500);
  }
}
async function remove(id, as, files) {
  const r = await call('DELETE', `/tasks/${id}${files ? '?delete_files=true' : ''}`, { as });
  if (r.status !== 200) fault(`remove ${id}: ${r.status} ${r.text}`);
}
// left waits for a file to be gone, which happens after the answer
async function left(file) {
  for (let i = 0; i < 300; i++) { if (!fs.existsSync(file)) return; await sleep(200); }
  fault(`still there after removing: ${file}`);
}
const same = (file, body) => { try { return fs.readFileSync(file).equals(body); } catch { return false; } };

// One client that downloads links, one after the other.
async function links() {
  await nap(rnd(0, 30e3));
  while (running()) {
    const name = `link-${++n}.bin`, size = chance(0.2) ? rnd(0, 5000) : rnd(50e3, 12e6), secs = chance(0.5) ? rnd(1, 20) : rnd(20, 300);
    const as = chance(0.7) ? 'admin' : 'alice', folder = as === 'admin' ? pick(['Download', 'Media']) : '';
    const url = `http://files.lan:8000/f/${size}/${name}?bps=${Math.max(20000, Math.ceil(size / secs))}${chance(0.2) ? '&norange' : ''}`;
    const r = await call('POST', '/tasks', { as, json: { sources: [url], ...(folder ? { folder } : {}) } });
    const id = r.json && r.json.id;
    if (!id) { fault(`add ${url}: ${r.text}`); await nap(60e3); continue; }
    const file = `${folder ? `/share/${folder}` : '/share/homes/alice/Download'}/${name}`;
    if (chance(0.1)) {
      await nap(rnd(0, secs * 1000));
      await remove(id, as, true); await left(file); add('links removed half way');
      continue;
    }
    if (chance(0.2)) {
      await nap(rnd(0, secs * 700));
      const p = await call('POST', `/tasks/${id}/pause`, { as });
      if (p.status !== 200) fault(`pause: ${p.text}`);
      await nap(rnd(1e3, 60e3));
      await call('POST', `/tasks/${id}/resume`, { as }); add('links paused');
    }
    if (await until(id, as, ['done'], `${url} of ${as}`)) {
      if (!same(file, torrents.data(name, size))) fault(`${file} is not what was sent`);
      else if (as === 'alice' && fs.statSync(file).uid !== 1002) fault(`${file} belongs to ${fs.statSync(file).uid}`);
      else { add('links downloaded'); add('bytes of links', size); }
    }
    if (chance(0.5)) { await remove(id, as, true); await left(file); } else { await remove(id, as, false); fs.rmSync(file, { force: true }); }
    await nap(rnd(0, 60e3));
  }
}

// Torrents: `seeds` are the ones that seed now.
const seeds = [];
function another() {
  const k = ++n, name = `Torrent ${k}`, piece = pick([16384, 65536, 262144]);
  const files = pick([
    () => [['', rnd(100e3, 3e6)]],
    () => [['a.bin', rnd(1, 900e3)], ['b.bin', rnd(1, 900e3)], ['sub/c.txt', rnd(1, 100)]],
    () => Array.from({ length: 40 }, (_, i) => [`part/${i}.bin`, rnd(1, 40e3)]),
  ])();
  return torrents.make({ name, files, piece, announce: 'http://tracker.lan:8000/swarm/announce' });
}
const place = (T, p) => (T.single ? `/share/Download/${T.name}` : `/share/Download/${T.name}/${p.path}`);
const forget = (T) => { for (const d of [T.infohash, `${T.infohash}-in`]) fs.rmSync(`/run/peer/data/${d}`, { recursive: true, force: true }); };

async function come(from) {
  const T = another();
  if (from === 'peer') await peer.seed(T, { up: rnd(100e3, 1e6) });
  else for (const p of T.parts) { fs.mkdirSync(path.dirname(place(T, p)), { recursive: true }); fs.writeFileSync(place(T, p), p.body); }
  const r = await call('POST', '/tasks/torrent', { form: [['file', T.bytes, 'x.torrent']] });
  if (!r.json || !r.json.id) { fault(`add ${T.name}: ${r.text}`); return; }
  T.id = r.json.id;
  if (await until(T.id, 'admin', ['seeding'], `${T.name} from ${from}`)) {
    const wrong = T.parts.filter((p) => !same(place(T, p), p.body)).map((p) => p.path);
    if (wrong.length) fault(`${T.name} from ${from}: wrong or missing: ${wrong}`); else add(`torrents from ${from}`);
  }
  if (from === 'peer') { await peer.remove(T); forget(T); }
  seeds.push(T);
}
async function leave() {
  const [T] = seeds.splice(rnd(0, seeds.length - 1), 1), files = chance(0.5);
  await remove(T.id, 'admin', files);
  if (files) await left(`/share/Download/${T.name}`); else fs.rmSync(`/share/Download/${T.name}`, { recursive: true, force: true });
}
// The client outside takes one back
async function back() {
  const T = pick(seeds), dir = `/run/peer/data/${T.infohash}-in`;
  fs.mkdirSync(dir, { recursive: true });
  await peer.call('add', { torrent_b64: T.bytes.toString('base64'), save_path: dir, seed_ratio: 0, seed_time: 0, max_up: 0, max_down: 0 });
  const right = () => T.parts.every((p) => same(path.join(dir, T.name, p.path), p.body));
  for (const t = Date.now() + 20 * 60e3; !right();) {
    if (Date.now() > t) { fault(`${T.name} was not seeded: ${JSON.stringify({ ...(await peer.call('status', { infohash: T.infohash })), pieces: undefined })} ${JSON.stringify(await task(T.id))}`); break; }
    await sleep(1000);
  }
  if (right()) add('torrents seeded to the client outside');
  await peer.remove(T); forget(T);
}
async function swarm() {
  while (running()) {
    await nap(Math.min(300e3, TOTAL / 40));
    if (!running()) return;
    await leave(); await come(pick(['peer', 'destination']));
    if (chance(0.4)) await back();
  }
}

// The list as a browser asks for it: compressed, and only when it changed
function list(tag) {
  return new Promise((ok, no) => {
    const headers = { ...who('admin'), 'Accept-Encoding': 'gzip', ...(tag ? { 'If-None-Match': tag } : {}) };
    http.get({ host: '127.0.0.1', port: PORT, path: `${API}/tasks?limit=200`, headers, agent: false, timeout: 60000 }, (res) => {
      const got = [];
      res.on('data', (c) => got.push(c)).on('error', no).on('end', () => {
        const raw = Buffer.concat(got);
        try { ok({ status: res.statusCode, tag: res.headers.etag, tasks: raw.length ? JSON.parse(res.headers['content-encoding'] === 'gzip' ? zlib.gunzipSync(raw) : raw).tasks : null }); } catch (e) { no(e); }
      });
    }).on('timeout', function late() { this.destroy(new Error('the list did not come')); }).on('error', no);
  });
}

// Somebody who has the page open, and one who listens
async function page() {
  let tag = '';
  for (let i = 0; running(); i++) {
    const r = await list(tag);
    if (r.status === 304) add('lists that had not changed');
    else if (r.status !== 200 || r.tasks.length < SEEDS - 2) fault(`the list: ${r.status}, ${r.tasks && r.tasks.length} tasks`);
    else add('lists');
    tag = r.tag || '';
    if (i % 3 === 0) await call('GET', '/stats');
    if (i % 30 === 0 && seeds.length) { const T = pick(seeds); await call('GET', `/tasks/${T.id}/files`); await call('GET', `/tasks/${T.id}/peers`); await call('GET', '/events?limit=100'); }
    await sleep(2000);
  }
}
async function listener() {
  while (running()) {
    const s = await stream({ port: PORT, path: `${API}/events/stream`, headers: who('admin') });
    if (s.status !== 200) { fault(`the event stream: ${s.status}`); await nap(60e3); continue; }
    for (const t = Date.now() + EVERY; running() && !s.ended && Date.now() < t;) { await sleep(1000); const i = s.body.lastIndexOf('\n\n'); add('events heard', (s.body.slice(0, i + 1).match(/^event:/gm) || []).length); s.body = s.body.slice(i + 1); }
    s.close(); add('event streams');
  }
}

// The processes of the instance, by name
function pids() {
  const out = {};
  for (const d of fs.readdirSync('/proc')) {
    if (!/^\d+$/.test(d)) continue;
    let exe; try { exe = fs.readlinkSync(`/proc/${d}/exe`); } catch { continue; }
    if (exe.startsWith(`${dcd.root}/bin/`)) out[path.basename(exe)] = Number(d);
  }
  return out;
}
async function killer() {
  for (let i = 0; running() && Date.now() + EVERY < born + TOTAL / 2; i++) {
    await nap(EVERY);
    const name = i % 2 ? 'dc-dl' : 'dc-bt', pid = pids()[name];
    if (!pid || !running()) continue;
    process.kill(pid, 'SIGKILL'); add(`${name} killed`); say(`killed ${name} (${pid})`);
    if (name === 'dc-bt') { let now; for (let s = 0; s < 120 && (!(now = pids()[name]) || now === pid); s++) await sleep(1000); if (!now || now === pid) fault('dc-bt did not come back within two minutes'); }
  }
  say('the engines are left alone from now on');
}

function measure() {
  const at = (Date.now() - born) / TOTAL, p = pids(), row = { at };
  for (const name of ['dcd', 'dc-dl', 'dc-bt']) {
    const v = {};
    try {
      const st = fs.readFileSync(`/proc/${p[name]}/status`, 'utf8'), f = fs.readFileSync(`/proc/${p[name]}/stat`, 'utf8').replace(/^.*\) /s, '').split(' ');
      for (const [k, key] of [['anon', 'RssAnon'], ['rss', 'VmRSS'], ['threads', 'Threads']]) v[k] = Number(new RegExp(`^${key}:\\s+(\\d+)`, 'm').exec(st)[1]);
      v.fds = fs.readdirSync(`/proc/${p[name]}/fd`).length; v.cpu = (Number(f[11]) + Number(f[12])) / 100;
    } catch { /* not there now */ }
    row[name] = v;
  }
  row.pid = p.dcd;
  let db = 0; for (const f of ['dc.db', 'dc.db-wal']) try { db += fs.statSync(`${dcd.data}/${f}`).size; } catch { /* no log now */ }
  samples.push(row);
  const cells = ['dcd', 'dc-dl', 'dc-bt'].flatMap((x) => ['anon', 'rss', 'threads', 'fds', 'cpu'].map((k) => row[x][k] ?? ''));
  fs.appendFileSync(`${OUT}/samples.csv`, `${((Date.now() - born) / 60e3).toFixed(1)},${cells},${db},${seeds.length}\n`);
}
async function keeper() {
  fs.writeFileSync(`${OUT}/samples.csv`, `minute,${['dcd', 'dc-dl', 'dc-bt'].flatMap((x) => ['anon kB', 'rss kB', 'threads', 'fds', 'cpu s'].map((k) => `${x} ${k}`))},database,seeds\n`);
  while (running()) {
    measure();
    // What the test's own side collects would fill its memory in days
    trace.length = 0; signin.asked.length = 0; fs.writeFileSync(`${nas.STATE}/calls`, '');
    for (const x of await world('GET', 'requests')) if (x.url.startsWith('/hook')) add(`webhook ${x.headers['x-dc-event']}`);
    if (dcd.proc.exitCode !== null || dcd.proc.signalCode) { fault(`dcd ended: ${dcd.proc.signalCode || dcd.proc.exitCode}`); stopped = true; }
    verdict('RUNNING');
    await nap(Math.min(60e3, TOTAL / 200));
  }
}

// grown compares the middle value of two spans of the run
function grown(name, what, from, to) {
  const mid = (a, b) => { const l = samples.filter((s) => s.at >= a && s.at < b && s[name][what] !== undefined).map((s) => s[name][what]).sort((x, y) => x - y); return l.length ? l[l.length >> 1] : null; };
  const a = mid(from, to), b = mid(0.95, 2);
  if (a === null || b === null) { say(`${name}: ${what}: not there to be measured (${a}, ${b})`); return null; }
  say(`${name}: ${what} ${a} -> ${b}`); count[`${name} ${what}`] = `${a} -> ${b}`;
  return b - a;
}

async function main() {
  execFileSync('sh', [`${C}/net.sh`, '/run/pki'], { stdio: 'inherit' });
  nas.install(); nas.reset();
  signin = new nas.SignIn(); await signin.start();
  dcd = new Dcd('/bundle', PORT); dcd.install('/run/pki/ca.crt');
  verdict('RUNNING');
  await dcd.start();
  const s = await call('PUT', '/settings', { json: { http: { max_num: 8 }, bt: { max_num: 3 }, torrent: { dht: false, lsd: false, pex: false, upnp: false, public_trackers: false, max_seeding: 0, seed_ratio: 0, seed_time: 0 } } });
  if (s.status !== 200) throw new Error(`settings: ${s.text}`);
  await dcd.stop(); await dcd.start();
  const first = dcd.proc.pid;
  const w = await call('POST', '/webhooks', { json: { url: 'http://hooks.lan:8000/hook/all', events: ['*'] } });
  if (w.status !== 200) throw new Error(`webhook: ${w.text}`);
  peer = await new Peer('/before', (infohash) => world('GET', `swarm/${infohash}`)).start();
  process.on('SIGTERM', () => { stopped = true; });
  const all = [keeper()];
  while (seeds.length < SEEDS && running()) await come(seeds.length % 5 ? 'destination' : 'peer');
  say(`${seeds.length} torrents seed`);
  await Promise.all([...all, page(), listener(), killer(), swarm(), ...Array.from({ length: LINKS }, links)]);
  const cut = stopped;

  // Everything goes, and nothing may be left
  while (seeds.length) await leave();
  await sleep(5000);
  const l = (await call('GET', '/tasks?limit=200')).json;
  if (l.tasks.length) fault(`tasks that nobody added: ${JSON.stringify(l.tasks.map((x) => [x.name, x.state]))}`);
  for (const d of TEMP) if (fs.existsSync(d) && fs.readdirSync(d).length) fault(`left in ${d}: ${fs.readdirSync(d)}`);
  for (const d of ['Download', 'Media', 'homes/alice/Download']) { const x = fs.existsSync(`/share/${d}`) ? fs.readdirSync(`/share/${d}`).filter((f) => /^(link-|Torrent )/.test(f)) : []; if (x.length) fault(`left in ${d}: ${x}`); }
  if (dcd.proc && dcd.proc.pid !== first) fault('dcd is another process than at the start');
  await dcd.stop(); if (dcd.killed) fault('dcd did not stop within 40 s');
  await peer.stop(); signin.stop();
  if (/panicked|panic:/.test(dcd.log())) fault('dcd.log has a panic');
  fs.copyFileSync(`${dcd.data}/logs/dcd.log`, `${OUT}/dcd.log`);
  const { DatabaseSync } = require('node:sqlite'), db = new DatabaseSync(`${dcd.data}/dc.db`), sound = JSON.stringify(db.prepare('PRAGMA integrity_check').all());
  if (sound !== '[{"integrity_check":"ok"}]') fault(`the database: ${sound}`);
  // dcd over the whole run after it warmed up, the engines while nobody killed them
  const warm = Math.max(0.03, 5 / 60 / HOURS);
  for (const [name, from, to] of [['dcd', warm, warm + 0.05], ['dc-dl', 0.53, 0.58], ['dc-bt', 0.53, 0.58]]) {
    if (grown(name, 'anon', from, to) > GROWTH) fault(`${name}: its memory grew: ${count[`${name} anon`]} kB`);
    for (const what of ['threads', 'fds']) if (grown(name, what, from, to) > 20) fault(`${name}: more ${what}: ${count[`${name} ${what}`]}`);
  }
  if (!cut) for (const what of ['links downloaded', 'links paused', 'torrents from peer', 'torrents from destination', 'torrents seeded to the client outside', 'events heard', 'webhook task.completed']) if (!count[what]) fault(`nothing was counted as: ${what}`);
  verdict(faults.length ? 'FAIL' : cut ? 'STOPPED early, without a fault' : 'PASS');
  process.exit(faults.length ? 1 : 0);
}

main().catch((e) => { fault(`the test itself: ${e.stack}`); if (dcd) try { fs.copyFileSync(`${dcd.data}/logs/dcd.log`, `${OUT}/dcd.log`); } catch { /* none yet */ } verdict('FAIL'); process.exit(2); });
