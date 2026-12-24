// Runs the scenarios inside the container (see run.sh).
//   node main.js <bundle> [--record] [--only a,b] [--all] [--trace] [--shard n/m]
'use strict';
const fs = require('fs'), path = require('path'), { execFileSync, spawnSync } = require('child_process');
const http = require('http');
const nas = require('./lib/nas');
const { Dcd } = require('./lib/dcd');
const { request, multipart, stream, trace } = require('./lib/client');
const { Normalizer } = require('./lib/norm');
const torrents = require('./lib/torrents');
const { LAN, WAN } = require('./lib/world');
const { Peer } = require('./lib/peer');

const args = process.argv.slice(2), bundle = args[0], flag = (n) => args.includes(n);
const opt = (n) => { const i = args.indexOf(n); return i < 0 ? '' : args[i + 1]; };
const HERE = __dirname, GOLDEN = path.join(HERE, 'golden'), PKI = '/run/pki', PORT = 18780, API = '/DownloadCenter/api/v1';
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

// Headers a server may word differently without anyone noticing
const SKIP = new Set(['date', 'connection', 'keep-alive', 'transfer-encoding']);

class Run {
  constructor(name, dcd, signin, version) {
    // before: the 1.5.1 build whose data the upgrade scenario starts from
    Object.assign(this, { before: fs.existsSync('/before/bin/dcd') ? '/before' : dcd.bundle, name, dcd, signin, port: PORT, nas, torrents, LAN, WAN, sleep, out: [], used: new Set(), after: [], born: Date.now(), at: {} });
    this.norm = new Normalizer(version);
    this.version = version;
  }

  // Who asks. The proxy headers are the ones the NAS's own web server adds.
  who(as, from = '10.77.0.9') {
    const proxied = { 'X-DC-Auth': this.dcd.secret, 'X-DC-Remote': from, 'X-DC-Scheme': 'https' };
    if (!as || as === 'nobody') return proxied;
    if (as.startsWith('dct_')) return { ...proxied, 'X-DC-Remote': from === '10.77.0.9' ? '127.0.0.1' : from, Authorization: `Bearer ${as}` };
    return { ...proxied, Cookie: `NAS_SID=sid-${as}`, 'X-Requested-With': 'XMLHttpRequest' };
  }

  // call asks without keeping the answer.
  async call(method, p, o = {}) {
    const headers = { ...this.who(o.as === undefined ? 'admin' : o.as, o.from), ...o.headers };
    for (const k of Object.keys(headers)) if (headers[k] === null) delete headers[k];
    let body = o.body;
    if (o.json !== undefined) { body = JSON.stringify(o.json); headers['Content-Type'] = headers['Content-Type'] || 'application/json'; }
    if (o.form) { const f = multipart(o.form); body = f.body; headers['Content-Type'] = f.type; }
    const r = await request({ port: this.port, method, path: p.startsWith('/DownloadCenter') || o.absolute ? p : API + p, headers, body, timeout: o.timeout });
    // Added without being started: it is queued for a moment before it is
    // paused, and what is asked next may see either
    const stopped = o.json ? o.json.start === false : o.form && o.form.some(([k, v]) => k === 'start' && v === 'false');
    if (stopped && method === 'POST' && /^\/tasks(\/torrent)?$/.test(p) && r.status === 200) {
      for (const x of (r.json.results || []).filter((x) => x.id && !x.error && !x.duplicate)) {
        await this.until(`${x.name} to be paused`, async () => { const t = await this.task(x.id); return !t || !['queued', 'metadata'].includes(t.state); });
      }
    }
    return r;
  }

  // req asks and keeps the normalised answer under a label.
  async req(label, method, p, o = {}) {
    const r = await this.call(method, p, o);
    if (o.before) o.before(r);
    const kept = { status: r.status, headers: {} };
    for (const k of Object.keys(r.headers).sort()) {
      if (SKIP.has(k) || (k === 'content-length' && !o.length)) continue;
      // (only files of the package have one: the day it was built)
      kept.headers[k] = k === 'last-modified' && Date.parse(r.headers[k]) ? '<a date>' : this.norm.string(String(r.headers[k]));
    }
    if (r.exact !== undefined) {
      kept.json = this.norm.value(o.pick ? o.pick(r.exact) : r.exact, o.loose);
      if (o.raw) kept.raw = this.norm.text(r.text);
    } else if (r.raw.length) {
      const ct = r.headers['content-type'] || '';
      if (o.bytes || (!o.about && !/^text\/|javascript|json/.test(ct))) kept.bytes = { length: r.raw.length, sha1: torrents.sha1(r.raw).toString('hex') };
      else if (o.about) kept.about = o.about(r.raw.toString());
      else kept.text = this.norm.string(r.raw.toString('utf8'));
    }
    this.keep(label, kept);
    return r;
  }

  // keep adds something else worth comparing.
  keep(label, value) {
    if (this.used.has(label)) throw new Error(`label used twice: ${label}`);
    this.used.add(label);
    this.at[label] = Date.now() - this.born;
    this.out.push([label, value]);
  }
  note(label, value, loose) { this.keep(label, this.norm.value(value, loose)); }

  // Times are kept in whole seconds, and lists are in their order
  nextSecond() { return sleep(1010 - (Date.now() % 1000)); }

  async until(what, fn, ms = 20000) {
    const end = Date.now() + ms;
    for (;;) {
      const v = await fn();
      if (v) return v;
      if (Date.now() > end) throw new Error(`waited ${ms} ms for: ${typeof what === 'function' ? await what() : what}`);
      await sleep(100);
    }
  }
  task(id, as) { return this.call('GET', `/tasks/${id}`, { as }).then((r) => r.json.task); }
  // An announce that fails is repeated after 17 seconds: more than that
  state(id, ...states) { return this.until(async () => `${states} of ${JSON.stringify(await this.task(id))}`, async () => { const t = await this.task(id); return t && states.includes(t.state) && t; }, 60000); }

  // token makes an access token and answers its value.
  async token(as, body) {
    const r = await this.call('POST', '/tokens', { as, json: { name: 'test', tasks: 'all', scopes: ['tasks:read'], ...body } });
    if (r.status !== 200) throw new Error(`token: ${r.text}`);
    return r.json.value || r.json.token.value;
  }

  // The world: its control port, what it was asked
  async world(method, p, body, headers = {}) {
    const r = await request({ host: LAN, port: 8000, method, path: `/ctl/${p}`, headers, body });
    return r.raw.length ? JSON.parse(r.raw.toString()) : null;
  }
  serve(name, body, type = 'application/octet-stream', status = 200, headers = {}) { return this.world('PUT', `s/${encodeURIComponent(name)}`, typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body), { 'Content-Type': type, 'X-Status': String(status), ...headers }); }
  stream(p, o) { return stream({ port: this.port, path: API + p, headers: this.who(o.as === undefined ? 'admin' : o.as), ...o }); }

  // asked waits until the world was asked for something and answers that
  asked(what, test, ms) {
    let all = [];
    return this.until(`a request: ${what}`, async () => { all = all.concat(await this.world('GET', 'requests')); const l = all.filter(test); return l.length && l; }, ms);
  }
  add(as, json, o) {
    return this.call('POST', '/tasks', { as, json, ...o }).then((r) => { if (!r.json.id) throw new Error(`add: ${r.text}`); return r.json.id; });
  }
  addTorrent(as, bytes, fields = {}, o = {}) {
    return this.call('POST', '/tasks/torrent', { as, form: [['file', bytes, 'x.torrent'], ...Object.entries(fields)], ...o });
  }

  // peer starts a torrent client in the world, 1.5.1's whatever is tested.
  async peer() {
    const p = new Peer(this.before, (infohash) => this.world('GET', `swarm/${infohash}`));
    this.after.push(() => p.stop());
    return p.start();
  }

  // db changes the database while dcd is stopped: only for what would take
  // days otherwise. The tables are those of 1.5.1, which every build opens.
  async db(fn) {
    await this.dcd.stop();
    const { DatabaseSync } = require('node:sqlite'), d = new DatabaseSync(`${this.dcd.data}/dc.db`);
    try { fn(d); } finally { d.close(); }
    await this.dcd.start();
  }

  // settings that keep a scenario quiet: no searching for peers in the world
  quiet(more = {}) {
    return this.call('PUT', '/settings', { json: { torrent: { dht: false, lsd: false, pex: false, upnp: false, public_trackers: false }, ...more } })
      .then(async (r) => {
        if (r.status !== 200) throw new Error(`settings: ${r.text}`);
        // The torrent engine restarts for some of these: once, here
        if (this.dcd.bt) { await this.dcd.stop(); await this.dcd.start(); }
      });
  }
}

function diff(a, b, at = '', out = []) {
  if (JSON.stringify(a) === JSON.stringify(b)) return out;
  const obj = (v) => v && typeof v === 'object';
  if (obj(a) && obj(b) && Array.isArray(a) === Array.isArray(b)) {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) diff(a[k], b[k], `${at}/${k}`, out);
  } else {
    out.push(`${at || '/'}: expected ${a === undefined ? 'nothing' : JSON.stringify(a)}, got ${b === undefined ? 'nothing' : JSON.stringify(b)}`);
  }
  return out;
}

async function main() {
  execFileSync('sh', [path.join(HERE, 'lib/net.sh'), PKI], { stdio: 'inherit' });
  nas.install();
  // Another service of the NAS, on every address: what guarded tasks must not reach
  http.createServer((q, r) => { r.end('inside the NAS'); }).listen(8899, '::');
  const version = spawnSync(`${bundle}/bin/dcd`, ['version'], { encoding: 'utf8' }).stdout.trim();
  let names = fs.readdirSync(path.join(HERE, 'scenarios')).filter((f) => f.endsWith('.js')).map((f) => f.slice(0, -3)).sort();
  if (opt('--only')) names = opt('--only').split(',');
  if (opt('--shard')) { const [n, m] = opt('--shard').split('/').map(Number); names = names.filter((_, i) => i % m === n - 1); }
  const exceptions = require('./exceptions');
  let bad = 0;
  for (const name of names) {
    const sc = require(`./scenarios/${name}`), t0 = Date.now(), signin = new nas.SignIn();
    nas.reset();
    const dcd = new Dcd(bundle, PORT);
    dcd.install(`${PKI}/ca.crt`, { bt: sc.bt !== false });
    await signin.start();
    await request({ host: LAN, port: 8000, path: '/ctl/reset' });
    const t = new Run(name, dcd, signin, version);
    trace.length = 0;
    let error = null;
    try {
      if (sc.prepare) await sc.prepare(t);
      await dcd.start();
      await sc.run(t);
    } catch (e) { error = e; }
    await dcd.stop();
    for (const f of t.after) await f();
    signin.stop();
    if (dcd.killed) error = error || new Error('dcd did not stop within 40 s');
    if (/panic|DATA RACE/.test(dcd.log())) error = error || new Error('dcd.log has a panic');
    if (flag('--trace')) {
      fs.mkdirSync(path.join(HERE, '.trace'), { recursive: true });
      fs.writeFileSync(path.join(HERE, '.trace', `${name}.json`), JSON.stringify({ requests: trace.filter((x) => x.path.startsWith('/DownloadCenter')), out: t.out, at: t.at }));
    }
    const got = Object.fromEntries(t.out), file = path.join(GOLDEN, `${name}.json`), secs = ((Date.now() - t0) / 1000).toFixed(1);
    if (error) {
      bad++;
      console.log(`FAIL ${name} (${secs} s): ${error.stack}\n--- the last answers\n${t.out.slice(-6).map(([k, v]) => `${k}: ${JSON.stringify(v)}`.slice(0, 600)).join('\n')}\n--- end of dcd.log\n${dcd.log().split('\n').slice(-25).join('\n')}`);
      continue;
    }
    if (flag('--record')) {
      fs.writeFileSync(file, JSON.stringify(got, null, 1) + '\n');
      console.log(`recorded ${name}: ${t.out.length} answers (${secs} s)`);
      continue;
    }
    if (!fs.existsSync(file)) { bad++; console.log(`FAIL ${name}: no golden file`); continue; }
    const want = JSON.parse(fs.readFileSync(file, 'utf8')), allowed = exceptions[name] || {}, lines = [];
    let agreed = 0;
    for (const label of new Set([...Object.keys(want), ...Object.keys(got)])) {
      const rules = allowed[label] || [];
      // What no longer comes would make everything after it in a list differ
      for (const { at } of rules.filter((x) => x.without)) {
        const path = at.split('/').slice(1), last = path.pop();
        const list = path.reduce((x, key) => x && x[key], want[label]);
        if (Array.isArray(list) && list.length > last) { list.splice(last, 1); agreed++; }
      }
      const d = diff(want[label], got[label]);
      for (const l of d) {
        const rule = rules.find((x) => x.at === l.slice(0, l.indexOf(':')) || x.at === '*');
        if (rule) agreed++; else lines.push(`  ${label} ${l}`);
      }
    }
    if (lines.length) bad++;
    console.log(`${lines.length ? 'FAIL' : 'ok  '} ${name}: ${t.out.length} answers${agreed ? `, ${agreed} agreed differences` : ''} (${secs} s)`);
    lines.slice(0, flag('--all') ? Infinity : 40).forEach((l) => console.log(l.slice(0, 600)));
    if (lines.length > 40 && !flag('--all')) console.log(`  ... ${lines.length - 40} more (--all shows them)`);
  }
  console.log(bad ? `${bad} of ${names.length} scenarios failed` : `all ${names.length} scenarios agree`);
  process.exit(bad ? 1 : 0);
}

main().catch((e) => { console.error(e); process.exit(2); });
