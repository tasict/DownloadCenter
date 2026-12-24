// Another torrent client, out in the world: the torrent engine of 1.5.1,
// spoken to over its socket (dcbt/PROTOCOL.md), in the second namespace.
'use strict';
const fs = require('fs'), net = require('net'), path = require('path'), { spawn } = require('child_process');

const DIR = '/run/peer', PORT = 27411;
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

class Peer {
  // announced(infohash) answers whom the tracker knows
  constructor(bundle, announced) { this.bin = `${bundle}/bin/dc-bt`; this.announced = announced; this.waiting = new Map(); this.id = 0; this.buf = ''; }

  async start() {
    fs.rmSync(DIR, { recursive: true, force: true });
    for (const d of ['state', 'torrents', 'data']) fs.mkdirSync(`${DIR}/${d}`, { recursive: true });
    fs.writeFileSync(`${DIR}/settings.json`, JSON.stringify({ listen_from: PORT, listen_to: PORT, dht: false, lsd: false, pex: false, upnp: false, encrypt: false, connections_limit: 50, max_down: 0, max_up: 0,
      peer_id_prefix: '-XX1000-', user_agent: 'outside/1.0', memory_profile: 'normal', proxy: { type: 'none' } }));
    const world = fs.readFileSync('/run/world.pid', 'utf8').trim(), log = fs.openSync(`${DIR}/log`, 'w');
    this.proc = spawn('nsenter', ['-t', world, '-n', this.bin, '--socket', `${DIR}/sock`, '--state', `${DIR}/state`, '--torrents', `${DIR}/torrents`, '--settings', `${DIR}/settings.json`], { stdio: ['ignore', log, log] });
    fs.closeSync(log);
    for (let i = 0; !fs.existsSync(`${DIR}/sock`); i++) { if (i > 200 || this.proc.exitCode !== null) throw new Error(`the peer did not start\n${fs.readFileSync(`${DIR}/log`)}`); await sleep(50); }
    this.sock = net.connect(`${DIR}/sock`);
    this.sock.setEncoding('utf8');
    this.sock.on('error', () => {});
    this.sock.on('data', (d) => {
      this.buf += d;
      for (let n; (n = this.buf.indexOf('\n')) >= 0;) {
        const m = JSON.parse(this.buf.slice(0, n)); this.buf = this.buf.slice(n + 1);
        const w = this.waiting.get(m.id);
        if (w) { this.waiting.delete(m.id); if (m.ok) w[0](m.result); else w[1](new Error(`the peer: ${m.error}`)); }
      }
    });
    return this;
  }
  call(cmd, args = {}) {
    return new Promise((ok, no) => { const id = ++this.id; this.waiting.set(id, [ok, no]); this.sock.write(`${JSON.stringify({ id, cmd, ...args })}\n`); });
  }
  async until(what, infohash, fn) {
    for (let i = 0; i < 600; i++) { const s = await this.call('status', { infohash }); if (fn(s)) return s; await sleep(50); }
    throw new Error(`the peer: waited for ${what}: ${JSON.stringify({ ...await this.call('status', { infohash }), pieces: undefined })}`);
  }

  // seed has a torrent complete and announces it. up: bytes a second. An
  // announce that fails is repeated after 17 seconds, and who asks before that
  // finds nobody
  async seed(torrent, { up = 0 } = {}) {
    const dir = `${DIR}/data/${torrent.infohash}`;
    for (const p of torrent.parts) {
      const f = path.join(dir, torrent.name, p.path);
      fs.mkdirSync(path.dirname(f), { recursive: true });
      fs.writeFileSync(f, p.body);
    }
    await this.call('add', { torrent_b64: torrent.bytes.toString('base64'), save_path: dir, seed_ratio: 0, seed_time: 0, max_up: up, max_down: 0, check: true });
    await this.until('seeding', torrent.infohash, (s) => s.state === 'seeding');
    if (!this.announced) return;
    for (let i = 0; !(await this.announced(torrent.infohash)).some((x) => x.endsWith(`:${PORT}`)); i++) { if (i > 600) throw new Error('the peer: the tracker does not know it'); await sleep(50); }
  }
  // fetch downloads a torrent and answers whether what came is right
  async fetch(torrent) {
    const dir = `${DIR}/data/${torrent.infohash}-in`;
    fs.mkdirSync(dir, { recursive: true });
    await this.call('add', { torrent_b64: torrent.bytes.toString('base64'), save_path: dir, seed_ratio: 0, seed_time: 0, max_up: 0, max_down: 0 });
    await this.until('complete', torrent.infohash, (s) => s.total_wanted > 0 && s.total_wanted_done === s.total_wanted);
    await this.call('save_state');
    // The pieces are there before the files are written
    const right = (p) => { const f = path.join(dir, torrent.name, p.path); return fs.existsSync(f) && fs.readFileSync(f).equals(p.body); };
    for (let i = 0; i < 200 && !torrent.parts.every(right); i++) await sleep(50);
    return torrent.parts.every(right);
  }
  remove(torrent) { return this.call('remove', { infohash: torrent.infohash }); }

  async stop() {
    if (this.sock) this.sock.destroy();
    if (!this.proc || this.proc.exitCode !== null) return;
    const done = new Promise((ok) => this.proc.once('exit', ok)), t = setTimeout(() => this.proc.kill('SIGKILL'), 15000);
    this.proc.kill('SIGTERM');
    await done;
    clearTimeout(t);
  }
}

module.exports = { Peer, PORT };
