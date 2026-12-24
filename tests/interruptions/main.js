// The interruptions inside the container (see run.sh). Each round begins with
// downloads of every kind at once:
//   - a torrent of one file, one of many, and one whose name somebody else's
//     file has already
//   - torrents whose data is there: complete, incomplete, and closed to others
//   - links, one of them to be moved to another volume
// for an administrator and for a regular user. Meanwhile dcd, an engine or all
// of them are killed, up to three times, at moments that hurt: when something
// appears in a destination, when a private folder changes, or at any time. Then
// everything has to arrive once, whole, under its name and with its owner, the
// torrents have to seed, and after their removal nothing may be left.
'use strict';
const fs = require('fs'), path = require('path'), { execFileSync } = require('child_process');
const C = '/contract/lib';
const nas = require(`${C}/nas`), { Dcd } = require(`${C}/dcd`), { Peer } = require(`${C}/peer`), torrents = require(`${C}/torrents`);
const { request, multipart } = require(`${C}/client`), { LAN } = require(`${C}/world`);

const ROUNDS = Number(process.env.ROUNDS) || 20, SEED = Number(process.env.SEED) || Date.now() % 1e9, ACL = process.env.ACL;
const API = '/DownloadCenter/api/v1', PORT = 18780, ALICE = 1002;
const TEMP = [nas.V1, nas.V2].map((v) => `${v}/@DownloadCenterTemp`);
const HOME = '/share/homes/alice/Download', ADMIN = '/share/Download', OTHER = '/share/Media';
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));
let state = SEED;
const random = () => { state = (state * 1103515245 + 12345) % 2147483648; return state / 2147483648; };
const rnd = (a, b) => a + Math.floor(random() * (b - a + 1)), pick = (l) => l[rnd(0, l.length - 1)];
let dcd, signin, peer, round = 0;

class Fault extends Error {}
const must = (ok, what, more) => { if (!ok) throw new Fault(`${what}${more === undefined ? '' : `: ${JSON.stringify(more)}`}`); };

async function call(method, p, { as = 'admin', json, form } = {}) {
  let body, type = {};
  if (json !== undefined) { body = JSON.stringify(json); type = { 'Content-Type': 'application/json' }; }
  if (form) { const f = multipart(form); body = f.body; type = { 'Content-Type': f.type }; }
  const headers = { 'X-DC-Auth': dcd.secret, 'X-DC-Remote': '10.77.0.9', 'X-DC-Scheme': 'https', Cookie: `NAS_SID=sid-${as}`, 'X-Requested-With': 'XMLHttpRequest', ...type };
  return request({ port: PORT, method, path: API + p, headers, body, timeout: 60000 });
}
const list = async () => (await call('GET', '/tasks?limit=200')).json.tasks;
const world = (method, p) => request({ host: LAN, port: 8000, method, path: `/ctl/${p}` }).then((r) => (r.raw.length ? JSON.parse(r.raw.toString()) : null));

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

// --- what is downloaded ---

const size = (T) => T.parts.reduce((n, p) => n + p.body.length, 0);
function torrent(what, files) {
  return { what, T: torrents.make({ name: `${what} ${round}`, files, piece: pick([16384, 65536]), announce: 'http://tracker.lan:8000/swarm/announce' }) };
}
// Where a file of a torrent is in a folder
const at = (dir, T, p) => (T.single ? `${dir}/${T.name}` : `${dir}/${T.name}/${p.path}`);

// lay puts files of a user there, and says which ones they are
function lay(x, parts, owner, mode) {
  x.had = parts.map(([p, length]) => {
    const file = at(x.dir, x.T, p);
    for (let d = path.dirname(file), made = []; ; d = path.dirname(d)) { if (fs.existsSync(d)) { for (const m of made.reverse()) { fs.mkdirSync(m); fs.chownSync(m, owner, 100); } break; } made.push(d); }
    fs.writeFileSync(file, p.body.subarray(0, length));
    fs.chownSync(file, owner, 100); fs.chmodSync(file, mode);
    return { file, ino: fs.statSync(file).ino, mode };
  });
}

async function begin() {
  const many = Array.from({ length: 200 }, (_, i) => [`${i % 7}/${i}.bin`, rnd(1, 9000)]);
  const three = () => [['a.bin', rnd(300e3, 900e3)], ['b.bin', rnd(300e3, 900e3)], ['sub/c.txt', rnd(1, 100)]];
  const all = [torrent('One', [['', rnd(500e3, 2e6)]]), torrent('Many', many), torrent('Taken', three()), torrent('Complete', three()), torrent('Incomplete', three()), torrent('Closed', three())];
  for (const x of all) {
    x.as = pick(['admin', 'alice']);
    x.dir = x.as === 'admin' ? ADMIN : HOME;
    x.name = x.T.name;
    const [first, second] = x.T.parts, owner = x.as === 'admin' ? fs.statSync(ADMIN).uid : ALICE;
    x.owner = owner;
    if (x.what === 'Taken') { fs.writeFileSync(`${x.dir}/${x.T.name}`, 'something else'); fs.chownSync(`${x.dir}/${x.T.name}`, owner, 100); x.name += ' (1)'; }
    const usual = ACL === '1' ? 0o660 : 0o664; // see run.sh
    if (x.what === 'Complete') lay(x, x.T.parts.map((p) => [p, p.body.length]), owner, usual);
    if (x.what === 'Incomplete') lay(x, [[first, first.body.length], [second, rnd(150e3, 290e3)]], owner, usual);
    if (x.what === 'Closed') lay(x, [[first, first.body.length]], owner, 0o600);
  }
  await Promise.all(all.map((x) => peer.seed(x.T, { up: rnd(300e3, 3e6) })));
  const links = [['link', 'admin', ADMIN, {}], ['moved', 'admin', OTHER, { folder: 'Download', move_to: 'Media' }], ['hers', 'alice', HOME, {}]].map(([what, as, dir, more]) => {
    const n = rnd(300e3, 4e6), name = `${what}-${round}.bin`;
    return { what, as, dir, name, more, body: torrents.data(name, n), url: `http://files.lan:8000/f/${n}/${name}?bps=${rnd(500e3, 4e6)}` };
  });
  return { all, links };
}

async function add(some) {
  for (const x of some) {
    const r = x.T
      ? await call('POST', '/tasks/torrent', { as: x.as, form: [['file', x.T.bytes, 'x.torrent']] })
      : await call('POST', '/tasks', { as: x.as, json: { sources: [x.url], ...x.more } });
    must(r.json && r.json.id, `add ${x.what}`, r.text);
    x.id = r.json.id;
  }
}

// --- the interruptions ---

// moment waits for something that is worth to be cut off
async function moment() {
  const aim = pick(['delivery', 'delivery', 'private', 'private', 'any']), watched = [];
  let seen;
  const happens = new Promise((ok) => { seen = ok; });
  if (aim !== 'any') for (const d of aim === 'delivery' ? [ADMIN, OTHER, HOME] : TEMP) if (fs.existsSync(d)) watched.push(fs.watch(d, () => seen(true)));
  const came = await Promise.race([happens, sleep(aim === 'any' ? rnd(0, 3000) : 3000)]);
  for (const w of watched) w.close();
  const wait = came ? pick([0, 0, 1, 2, 5, 10, 30, 100]) : 0;
  if (wait) await sleep(wait);
  return `${aim}${came ? ` +${wait} ms` : ''}`;
}

async function interrupt() {
  const when = await moment(), now = pids(), whom = pick(['dcd', 'dcd', 'dc-bt', 'dc-bt', 'dc-dl', 'all']);
  if (whom === 'dc-bt' || whom === 'dc-dl') { if (now[whom]) try { process.kill(now[whom], 'SIGKILL'); } catch { /* it has just ended */ } }
  else {
    if (whom === 'all') for (const p of ['dc-bt', 'dc-dl']) if (now[p]) try { process.kill(now[p], 'SIGKILL'); } catch { /* the same */ }
    await dcd.kill();
    if (random() < 0.3) await sleep(rnd(0, 1000));
    await dcd.start();
  }
  return `${whom} (${when})`;
}

// --- what has to come of it ---

async function arrive({ all, links }) {
  let last;
  for (const t = Date.now() + 120000; ;) {
    last = await list();
    const of = (x) => last.find((y) => y.id === x.id) || {};
    const failed = last.filter((y) => y.state === 'error');
    must(!failed.length, 'a task failed', failed.map((y) => [y.name, y.error]));
    if (all.every((x) => of(x).state === 'seeding' && of(x).done === size(x.T)) && links.every((x) => of(x).state === 'done')) return;
    must(Date.now() < t, 'not everything arrives', last.map((y) => [y.name, y.state, y.done, y.size]));
    await sleep(100);
  }
}

function tree(dir) {
  const out = [];
  const walk = (d) => { for (const n of fs.readdirSync(d)) { const f = `${d}/${n}`, s = fs.lstatSync(f); if (s.isDirectory()) walk(f); else out.push(f.slice(dir.length + 1)); } };
  if (fs.lstatSync(dir).isDirectory()) walk(dir); else out.push('');
  return out.sort();
}

function look({ all, links }) {
  const expected = { [ADMIN]: [], [OTHER]: [], [HOME]: [] };
  for (const x of all) {
    const top = `${x.dir}/${x.name}`, named = { ...x.T, name: x.name };
    expected[x.dir].push(x.name);
    if (x.what === 'Taken') { expected[x.dir].push(x.T.name); must(fs.readFileSync(`${x.dir}/${x.T.name}`, 'utf8') === 'something else', 'the file that had the name'); }
    must(fs.existsSync(top), `${x.what} is not there`, fs.readdirSync(x.dir));
    const names = tree(top), wanted = x.T.parts.map((p) => (x.T.single ? '' : p.path)).sort();
    must(JSON.stringify(names) === JSON.stringify(wanted), `other files in ${x.what}`, names.filter((n) => !wanted.includes(n)).concat(wanted.filter((n) => !names.includes(n)).map((n) => `missing ${n}`)));
    for (const p of x.T.parts) {
      const file = at(x.dir, named, p), s = fs.statSync(file);
      must(fs.readFileSync(file).equals(p.body), `${file} is not right`);
      must(s.uid === x.owner, `${file} belongs to ${s.uid}`);
    }
    for (const h of x.had || []) { const s = fs.statSync(h.file); must(s.ino === h.ino && (s.mode & 0o777) === h.mode, `${h.file} is not the user's own file any more`, [s.ino, h.ino, s.mode & 0o777]); }
  }
  for (const x of links) {
    expected[x.dir].push(x.name);
    must(fs.existsSync(`${x.dir}/${x.name}`) && fs.readFileSync(`${x.dir}/${x.name}`).equals(x.body), `${x.dir}/${x.name} is not right`);
    if (x.as === 'alice') must(fs.statSync(`${x.dir}/${x.name}`).uid === ALICE, `${x.name} is not alice's`);
  }
  for (const [dir, names] of Object.entries(expected)) must(JSON.stringify(fs.readdirSync(dir).sort()) === JSON.stringify(names.sort()), `what is in ${dir}`, fs.readdirSync(dir).filter((n) => !names.includes(n)));
  const private_ = TEMP.filter(fs.existsSync).flatMap((d) => fs.readdirSync(d)).sort(), seeds = all.map((x) => `${x.T.infohash}.seed`);
  // Data that was there before is seeded from the folder it was put in
  must(private_.length === all.length && private_.every((n) => seeds.includes(n) || seeds.includes(`${n}.seed`)), 'other private folders', private_);
}

async function end({ all, links }) {
  for (const x of all) {
    await peer.remove(x.T);
    must(await peer.fetch(x.T), `${x.what} is not seeded to others`);
  }
  for (const y of [...all, ...links]) {
    y.gone = random() < 0.5;
    const r = await call('DELETE', `/tasks/${y.id}${y.gone ? '?delete_files=true' : ''}`, { as: y.as });
    must(r.status === 200, `remove ${y.what}`, r.text);
  }
  const files = (y) => `${y.dir}/${y.name}`;
  for (const t = Date.now() + 60000; ;) {
    const left = TEMP.filter(fs.existsSync).flatMap((d) => fs.readdirSync(d)), kept = [...all, ...links].filter((y) => y.gone && fs.existsSync(files(y))).map(files);
    if (!left.length && !kept.length) break;
    must(Date.now() < t, 'left after the removal', { left, kept });
    await sleep(100);
  }
  for (const y of [...all, ...links]) if (!y.gone) must(fs.existsSync(files(y)), `${files(y)} was to stay`);
  for (const y of all) { await peer.remove(y.T).catch(() => {}); for (const d of ['', '-in']) fs.rmSync(`/run/peer/data/${y.T.infohash}${d}`, { recursive: true, force: true }); }
  for (const d of [ADMIN, OTHER, HOME]) for (const n of fs.readdirSync(d)) fs.rmSync(`${d}/${n}`, { recursive: true, force: true });
}

async function main() {
  execFileSync('sh', [`${C}/net.sh`, '/run/pki'], { stdio: 'inherit' });
  nas.install(); nas.reset();
  signin = new nas.SignIn(); await signin.start();
  dcd = new Dcd('/bundle', PORT); dcd.install('/run/pki/ca.crt');
  await dcd.start();
  const s = await call('PUT', '/settings', { json: { http: { max_num: 8 }, ftp: { max_num: 2 }, bt: { max_num: 20 }, torrent: { dht: false, lsd: false, pex: false, upnp: false, public_trackers: false, max_seeding: 0, seed_ratio: 0, seed_time: 0 } } });
  must(s.status === 200, 'settings', s.text);
  await dcd.stop(); await dcd.start();
  fs.mkdirSync(HOME, { recursive: true }); fs.chownSync(HOME, ALICE, 100);
  // The top folders of the volumes too: what is made there must not inherit rights
  if (ACL) for (const d of [ADMIN, OTHER, HOME, nas.V1, nas.V2]) for (const kind of [nas.V1, nas.V2].includes(d) ? ['d:'] : ['', 'd:']) execFileSync('setfacl', ['-m', ['u::rwx', `u:${ALICE}:rwx`, 'g::---', 'g:100:r-x', 'm::rwx', ACL === '1' ? 'o::---' : 'o::rwx'].map((x) => kind + x).join(), `${d}/`]);
  peer = await new Peer('/before', (infohash) => world('GET', `swarm/${infohash}`)).start();
  console.log(`seed ${SEED}`);
  for (round = 1; round <= ROUNDS; round++) {
    const what = await begin(), done = [];
    try {
      const order = [...what.all, ...what.links].map((x) => [random(), x]).sort((a, b) => a[0] - b[0]).map(([, x]) => x);
      // Sometimes the last ones are added after the first interruption
      const first = random() < 0.3 ? rnd(1, order.length) : order.length;
      await add(order.slice(0, first));
      done.push(await interrupt());
      await add(order.slice(first));
      for (let k = rnd(0, 2); k; k--) done.push(await interrupt());
      await arrive(what);
      look(what);
      await end(what);
      must(!/panicked|panic:/.test(dcd.log()), 'a panic in dcd.log');
      console.log(`round ${round}: ${done.join(', ')}`);
    } catch (e) {
      console.log(`FAILED in round ${round} (seed ${SEED}) after ${done.join(', ')}\n${e instanceof Fault ? e.message : e.stack}`);
      for (const f of ['dcd', 'dc-bt']) { const log = `${dcd.data}/logs/${f}.log`; if (!fs.existsSync(log)) continue; if (fs.existsSync('/out')) fs.copyFileSync(log, `/out/${f}.log`); console.log(`--- the end of ${f}.log\n${fs.readFileSync(log, 'utf8').split('\n').slice(-25).join('\n')}`); }
      for (const d of TEMP.filter(fs.existsSync)) console.log(`--- ${d}\n${execFileSync(ACL ? 'getfacl' : 'ls', [ACL ? '-Rn' : '-laRn', d], { encoding: 'utf8', maxBuffer: 1 << 26 }).slice(0, 60000)}`);
      process.exit(1);
    }
  }
  await dcd.stop(); await peer.stop(); signin.stop();
  console.log(`${ROUNDS} rounds, everything arrived`);
  process.exit(0);
}

main().catch((e) => { console.log(`the test itself: ${e.stack}`); process.exit(2); });
