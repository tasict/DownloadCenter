// Everything outside the NAS, in a network namespace of its own:
//   10.77.0.2    a machine on the local network
//   11.22.33.44  a machine on the internet (the namespace leads nowhere else)
// Every name of NAMES resolves to one of them; other names do not exist.
//
//   /f/<bytes>/<name>       a file (?bps= ?hold=<bytes> ?norange ?status= ?auth=u:p ?disp=<name>
//                           ?cd=<Content-Disposition> ?type=<Content-Type> ?close ?nolength)
//   /r/<status>?to=<url>    a redirect
//   /s/<name>               what the tests put there: PUT /ctl/s/<name> (X-Hold: 1
//                           answers only at /ctl/release); with ?bps= or ?hold=
//                           it is sent like a file above
//   /announce               a tracker without peers
//   /swarm/announce         a tracker that introduces its callers to each other
//   /hook/...               takes anything, answers what /ctl/hook says
//   /ctl/requests           the requests so far, and forgets them
//   /ctl/open, /ctl/close   ?hold= counts no more, and again
//   /ctl/peak               how many connections sent a file at the same time, by path
//
// 10.77.0.2 is also a proxy: HTTP on 3128 (CONNECT and plain), SOCKS5 on 1080.
// The user name "wrong" is refused by both; what they were asked is among the
// requests.
'use strict';
const http = require('http'), https = require('https'), dgram = require('dgram'), net = require('net'), fs = require('fs');
const { data, sha1 } = require('./torrents');

const LAN = '10.77.0.2', WAN = '11.22.33.44';
const NAMES = {
  'files.lan': LAN, 'hooks.lan': LAN, 'tracker.lan': LAN, 'nas.lan': '10.77.0.1',
  'www.example.com': WAN, 'files.example.com': WAN, 'chain.example.com': WAN, 'selfsigned.example.com': WAN, 'expired.example.com': WAN, 'other.example.com': WAN,
  'api.telegram.org': WAN, 'api.line.me': WAN, 'ntfy.sh': WAN, 'api.day.app': WAN, 'tasict.github.io': WAN, 'github.com': WAN,
  'ifconfig.co': WAN, 'api.ipify.org': WAN,
  '1fichier.com': WAN, 'api.1fichier.com': WAN, 'rapidgator.net': WAN, 'api.real-debrid.com': WAN, 'api.alldebrid.com': WAN, 'drive.google.com': WAN, 'drive.usercontent.google.com': WAN,
  'archive.org': WAN, 'archlinux.org': WAN, 'rebind.example.com': '10.77.0.1',
};

// Not decodeURIComponent: a name may be no UTF-8
const unescape = (s) => Buffer.from(s.replace(/%([0-9a-f]{2})/gi, (_, h) => String.fromCharCode(parseInt(h, 16))), 'latin1').toString();

const store = new Map();    // /s/<name> -> {type, body, status, headers}
let hook = { status: 200, body: 'ok' };
let requests = [];
let telegram = { updates: [], waiting: null };   // PUT /ctl/telegram adds updates
const held = new Set();
let holding = true;
const active = new Map(), peak = {};
let waiting = [];           // answers held back until /ctl/release
const swarm = new Map();    // infohash -> Map("ip:port" -> compact address)

function file(req, res, u, stored) {
  const size = stored ? stored.length : Number(u.pathname.split('/')[2]), name = unescape(u.pathname.split('/').slice(3).join('/')), q = u.searchParams;
  if (q.has('auth')) {
    const want = 'Basic ' + Buffer.from(q.get('auth')).toString('base64');
    if (req.headers.authorization !== want) { res.writeHead(401, { 'WWW-Authenticate': 'Basic realm="test"' }); res.end('no'); return; }
  }
  if (q.has('status')) { res.writeHead(Number(q.get('status'))); res.end('no such file'); return; }
  const body = stored || data(name, size), h = { 'Content-Type': 'application/octet-stream', ETag: `"${size}"`, 'Last-Modified': 'Thu, 01 Jan 2026 00:00:00 GMT' };
  if (q.has('disp')) h['Content-Disposition'] = `attachment; filename="${q.get('disp')}"`;
  if (q.has('cd')) h['Content-Disposition'] = Buffer.from(q.get('cd')).toString('latin1');
  if (q.has('type')) h['Content-Type'] = q.get('type');
  if (q.has('close')) h.Connection = 'close';
  if (stored) h.ETag = `"${sha1(body).toString('hex').slice(0, 8)}"`;
  let from = 0, to = size - 1, status = 200;
  const m = !q.has('norange') && /^bytes=(\d+)-(\d*)$/.exec(req.headers.range || '');
  if (!q.has('norange')) h['Accept-Ranges'] = 'bytes';
  if (m && (!req.headers['if-range'] || req.headers['if-range'] === h.ETag)) {
    from = Number(m[1]); if (m[2]) to = Math.min(to, Number(m[2]));
    if (from > to) { res.writeHead(416, { 'Content-Range': `bytes */${size}` }); res.end(); return; }
    status = 206; h['Content-Range'] = `bytes ${from}-${to}/${size}`;
  }
  if (!q.has('nolength')) h['Content-Length'] = Math.max(0, to - from + 1);
  res.writeHead(status, h);
  if (req.method === 'HEAD') { res.end(); return; }
  const hold = q.has('hold') && holding ? Number(q.get('hold')) : Infinity, bps = Number(q.get('bps')) || 0;
  let pos = from;
  const n = (active.get(u.pathname) || 0) + 1;
  active.set(u.pathname, n); peak[u.pathname] = Math.max(peak[u.pathname] || 0, n);
  res.on('close', () => active.set(u.pathname, active.get(u.pathname) - 1));
  const more = () => {
    if (res.destroyed) return;
    if (pos >= hold) { held.add(res); res.on('close', () => held.delete(res)); return; }
    const n = Math.min(to + 1 - pos, bps ? Math.max(1024, bps >> 4) : 65536, hold - pos);
    if (n <= 0) { res.end(); return; }
    res.write(body.subarray(pos, pos + n));
    pos += n;
    if (bps) setTimeout(more, 62); else setImmediate(more);
  };
  more();
}

function ctl(req, res, u, body) {
  if (u.pathname === '/ctl/requests') { res.end(JSON.stringify(requests)); requests = []; return; }
  if (u.pathname === '/ctl/hook') { hook = JSON.parse(body.toString()); res.end('{}'); return; }
  if (u.pathname === '/ctl/telegram') {
    telegram.updates.push(...JSON.parse(body.toString()));
    if (telegram.waiting) telegram.waiting();
    res.end('{}'); return;
  }
  if (u.pathname === '/ctl/reset') {
    for (const r of held) r.destroy();
    requests = []; hook = { status: 200, body: 'ok' }; telegram = { updates: [], waiting: null }; waiting = []; holding = true; swarm.clear(); for (const k of Object.keys(peak)) delete peak[k];
    for (const k of [...store.keys()]) if (k !== 'middle.der') store.delete(k);
    res.end('{}'); return;
  }
  if (u.pathname.startsWith('/ctl/swarm/')) { res.end(JSON.stringify([...(swarm.get(u.pathname.slice(11)) || new Map()).keys()])); return; }
  if (u.pathname === '/ctl/peak') { res.end(JSON.stringify(peak)); return; }
  if (u.pathname === '/ctl/open' || u.pathname === '/ctl/close') { holding = u.pathname === '/ctl/close'; res.end('{}'); return; }
  if (u.pathname === '/ctl/release') { for (const r of held) r.destroy(); waiting.splice(0).forEach((f) => f()); res.end('{}'); return; }
  if (u.pathname.startsWith('/ctl/s/')) {
    store.set(decodeURIComponent(u.pathname.slice(7)), { body, type: req.headers['content-type'] || 'application/octet-stream', status: Number(req.headers['x-status'] || 200), location: req.headers['x-location'], disposition: req.headers['x-disposition'], hold: req.headers['x-hold'] === '1' });
    res.end('{}');
    return;
  }
  res.writeHead(404); res.end();
}

// The part of the Telegram bot API that is used
function bot(req, res, u, body) {
  const m = u.pathname.split('/')[2], answer = (r) => { res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ ok: true, result: r })); };
  if (m === 'getUpdates') {
    const offset = JSON.parse(body.toString()).offset;
    const give = () => { telegram.waiting = null; clearTimeout(timer); answer(telegram.updates.filter((x) => x.update_id >= offset)); };
    const timer = setTimeout(give, 20000);
    if (telegram.updates.some((x) => x.update_id >= offset)) give();
    else { telegram.waiting = give; res.on('close', () => { clearTimeout(timer); if (telegram.waiting === give) telegram.waiting = null; }); }
  } else if (m === 'getFile') answer({ file_path: `documents/${JSON.parse(body.toString()).file_id}.torrent` });
  else answer({ message_id: 1 });
}

// The answer of a tracker with the other peers of the torrent. info_hash is
// not text, so it is taken from the address as it is
function announce(req) {
  const u = new URL(req.url, 'http://x'), hash = /[?&]info_hash=([^&]*)/.exec(req.url)[1].replace(/%(..)|(.)/g, (_, h, c) => (h ? h.toLowerCase() : c.charCodeAt(0).toString(16).padStart(2, '0'))), port = Number(u.searchParams.get('port'));
  const ip = req.socket.remoteAddress.replace(/^::ffff:/, ''), me = `${ip}:${port}`;
  let peers = swarm.get(hash);
  if (!peers) swarm.set(hash, peers = new Map());
  if (u.searchParams.get('event') === 'stopped') peers.delete(me);
  else peers.set(me, Buffer.from([...ip.split('.').map(Number), port >> 8, port & 255]));
  const list = Buffer.concat([...peers].filter(([k]) => k !== me).map(([, b]) => b));
  return Buffer.concat([Buffer.from(`d8:completei1e10:incompletei1e8:intervali1800e5:peers${list.length}:`), list, Buffer.from('e')]);
}

function handle(scheme, req, res) {
  const chunks = [];
  req.on('data', (c) => chunks.push(c)).on('error', () => {}).on('end', () => {
    const body = Buffer.concat(chunks), u = new URL(req.url, `${scheme}://${req.headers.host || 'x'}`);
    if (u.pathname.startsWith('/ctl/')) { ctl(req, res, u, body); return; }
    if (u.hostname === 'api.telegram.org' && /\/getUpdates$/.test(u.pathname)) { bot(req, res, u, body); return; }
    requests.push({ scheme, host: req.headers.host, method: req.method, url: req.url, headers: req.headers, body: body.toString('utf8') });
    if (u.hostname === 'api.telegram.org' && /^\/bot[^/]+\/\w+$/.test(u.pathname)) { bot(req, res, u, body); return; }
    if (u.hostname === 'api.line.me') { res.setHeader('Content-Type', 'application/json'); res.end('{}'); return; }
    if (/^\/f\/\d+\//.test(u.pathname)) { file(req, res, u); return; }
    const r = /^\/r\/(\d+)$/.exec(u.pathname);
    if (r) { res.writeHead(Number(r[1]), { Location: u.searchParams.get('to') }); res.end(); return; }
    if (u.pathname === '/announce') { res.end(Buffer.from('d8:completei0e10:incompletei0e8:intervali1800e5:peers0:e')); return; }
    if (u.pathname === '/swarm/announce') { res.end(announce(req)); return; }
    if (u.pathname.startsWith('/hook')) { res.writeHead(hook.status, { 'Content-Type': hook.type || 'text/plain' }); res.end(hook.body || ''); return; }
    // Other hosts' paths (api.telegram.org, a search site) are looked up with
    // the host in front, without the query
    const s = store.get(u.pathname.replace(/^\/s\//, '')) || store.get(`${u.hostname}${u.pathname}`) || store.get(`${u.hostname}/*`);
    if (s && s.status === 200 && (u.searchParams.has('bps') || u.searchParams.has('hold'))) { file(req, res, u, s.body); return; }
    if (s && s.hold) {
      waiting.push(() => { res.writeHead(s.status, { 'Content-Type': s.type }); res.end(s.body); });
      return;
    }
    // Pages are made on the way: servers send them whole whatever is asked for
    const part = s && s.status === 200 && !/^text\/html/.test(s.type) && /^bytes=(\d+)-(\d*)$/.exec(req.headers.range || '');
    const more = s ? { ...(s.location ? { Location: s.location } : {}), ...(s.disposition ? { 'Content-Disposition': s.disposition } : {}) } : {};
    if (part) {
      const from = Number(part[1]), to = Math.min(s.body.length - 1, part[2] ? Number(part[2]) : Infinity);
      res.writeHead(206, { 'Content-Type': s.type, 'Content-Length': to - from + 1, 'Content-Range': `bytes ${from}-${to}/${s.body.length}`, ...more });
      res.end(s.body.subarray(from, to + 1));
      return;
    }
    if (s) { res.writeHead(s.status, { 'Content-Type': s.type, 'Content-Length': s.body.length, ...more }); res.end(req.method === 'HEAD' ? '' : s.body); return; }
    res.writeHead(404, { 'Content-Type': 'text/plain' }); res.end('not found');
  });
}

function dns() {
  const s = dgram.createSocket('udp4');
  s.on('message', (m, from) => {
    let i = 12; const labels = [];
    while (m[i]) { labels.push(m.subarray(i + 1, i + 1 + m[i]).toString('latin1')); i += m[i] + 1; }
    const type = m.readUInt16BE(i + 1), name = labels.join('.').toLowerCase(), ip = NAMES[name];
    const q = m.subarray(12, i + 5), head = Buffer.from(m.subarray(0, 12));
    head.writeUInt16BE(ip ? 0x8180 : 0x8183, 2); head.writeUInt16BE(1, 4); head.writeUInt16BE(0, 8); head.writeUInt16BE(0, 10);
    let answer = Buffer.alloc(0);
    if (ip && type === 1) answer = Buffer.from([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, ...ip.split('.').map(Number)]);
    head.writeUInt16BE(answer.length ? 1 : 0, 6);
    s.send(Buffer.concat([head, q, answer]), from.port, from.address);
  });
  s.bind(53, LAN);
}

// A read-only FTP server: user "ftp", password "secret", files /<bytes>/<name>
function ftp(port) {
  net.createServer((c) => {
    let pasv = null, rest = 0, user = '', cwd = '/';
    const say = (t) => c.write(`${t}\r\n`);
    const open = (then) => { const srv = net.createServer((d) => { srv.close(); d.on('error', () => {}); then.sock ? then.sock(d) : (then.wait = d); }); srv.listen(0, LAN, () => then.ready(srv.address().port)); };
    const body = (p) => { const m = /^\/(\d+)\/(.+)$/.exec(p[0] === '/' ? p : cwd + p); return m && data(m[2], Number(m[1])); };
    say('220 test'); c.on('error', () => {});
    let buf = '';
    c.on('data', (b) => {
      buf += b.toString('latin1');
      for (let n; (n = buf.indexOf('\r\n')) >= 0;) {
        const line = buf.slice(0, n); buf = buf.slice(n + 2);
        const [cmd] = line.split(' '), arg = line.slice(cmd.length + 1);
        switch (cmd.toUpperCase()) {
          case 'USER': user = arg; say('331 password'); break;
          case 'PASS': user === 'ftp' && arg === 'secret' ? say('230 in') : say('530 no'); break;
          case 'PWD': say('257 "/"'); break;
          case 'TYPE': case 'NOOP': say('200 ok'); break;
          case 'CWD': cwd = `${(arg[0] === '/' ? '' : cwd) + arg}/`.replace(/\/+/g, '/'); say('250 ok'); break;
          case 'SIZE': { const d = body(arg); say(d ? `213 ${d.length}` : '550 no'); break; }
          case 'MDTM': say('213 20260101000000'); break;
          case 'EPSV': pasv = { ready: (p) => say(`229 ok (|||${p}|)`) }; open(pasv); break;
          case 'PASV': pasv = { ready: (p) => say(`227 ok (${LAN.split('.').join(',')},${p >> 8},${p & 255})`) }; open(pasv); break;
          case 'REST': rest = Number(arg); say('350 ok'); break;
          case 'RETR': { const d = body(arg); if (!d) { say('550 no such file'); break; }
            const go = (sock) => { say('150 data'); sock.end(d.subarray(rest), () => { rest = 0; say('226 done'); }); };
            if (pasv.wait) go(pasv.wait); else pasv.sock = go; break; }
          case 'QUIT': say('221 bye'); c.end(); break;
          default: say('500 what');
        }
      }
    });
  }).listen(port, LAN);
}

const login = (h) => Buffer.from(String(h || '').replace(/^Basic /, ''), 'base64').toString();

function httpProxy(port) {
  const s = http.createServer((req, res) => {
    const auth = login(req.headers['proxy-authorization']);
    if (/^wrong:/.test(auth)) { res.writeHead(407, { 'Proxy-Authenticate': 'Basic realm="proxy"' }); res.end(); return; }
    requests.push({ proxy: 'http', method: req.method, target: req.url, auth });
    handle('http', req, res);
  });
  s.on('connect', (req, sock) => {
    const auth = login(req.headers['proxy-authorization']), [host, p] = req.url.split(/:(?=\d+$)/);
    sock.on('error', () => {});
    if (/^wrong:/.test(auth)) { sock.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="proxy"\r\n\r\n'); return; }
    requests.push({ proxy: 'http', method: 'CONNECT', target: req.url, auth });
    const to = net.connect(Number(p), NAMES[host] || host, () => { sock.write('HTTP/1.1 200 Connection established\r\n\r\n'); to.pipe(sock); sock.pipe(to); });
    to.on('error', () => { sock.end('HTTP/1.1 502 Bad Gateway\r\n\r\n'); });
    sock.on('close', () => to.destroy());
  });
  s.on('clientError', (e, sock) => sock.destroy());
  s.listen(port, LAN);
}

// SOCKS5 with and without a password. CONNECT works, UDP ASSOCIATE only says so
function socks(port) {
  net.createServer((c) => {
    let buf = Buffer.alloc(0), step = 'hello', auth = '';
    c.on('error', () => {});
    c.on('data', function data(b) {
      buf = Buffer.concat([buf, b]);
      if (step === 'hello' && buf.length >= 2 && buf.length >= 2 + buf[1]) {
        const user = buf.subarray(2, 2 + buf[1]).includes(2);
        buf = buf.subarray(2 + buf[1]); step = user ? 'login' : 'ask'; c.write(Buffer.from([5, user ? 2 : 0]));
      }
      if (step === 'login' && buf.length > 2 && buf.length >= 3 + buf[1] + buf[2 + buf[1]]) {
        const n = buf[1], m = buf[2 + n];
        auth = `${buf.subarray(2, 2 + n)}:${buf.subarray(3 + n, 3 + n + m)}`;
        buf = buf.subarray(3 + n + m);
        const bad = auth.startsWith('wrong:'); c.write(Buffer.from([1, bad ? 1 : 0]));
        if (bad) { c.end(); return; }
        step = 'ask';
      }
      if (step === 'ask' && buf.length >= 10) {
        const type = buf[3], n = type === 3 ? 1 + buf[4] : type === 4 ? 16 : 4;
        if (buf.length < 6 + n) return;
        const host = type === 3 ? buf.subarray(5, 5 + buf[4]).toString() : type === 4 ? 'ipv6' : [...buf.subarray(4, 8)].join('.'), p = buf.readUInt16BE(4 + n), rest = buf.subarray(6 + n);
        requests.push({ proxy: 'socks5', method: buf[1] === 3 ? 'UDP' : 'CONNECT', target: `${host}:${p}`, auth });
        c.removeListener('data', data);
        if (buf[1] === 3) { c.write(Buffer.from([5, 0, 0, 1, 0, 0, 0, 0, 4, 56])); return; }
        const to = net.connect(p, NAMES[host] || host, () => { c.write(Buffer.from([5, 0, 0, 1, 0, 0, 0, 0, 0, 0])); if (rest.length) to.write(rest); to.pipe(c); c.pipe(to); });
        to.on('error', () => { c.end(Buffer.from([5, 5, 0, 1, 0, 0, 0, 0, 0, 0])); });
        c.on('close', () => to.destroy());
      }
    });
  }).listen(port, LAN);
}

function start(pki) {
  const key = (n) => ({ key: fs.readFileSync(`${pki}/${n}.key`), cert: fs.readFileSync(`${pki}/${n}.crt`) });
  const good = key('good'), byName = { 'chain.example.com': key('leaf'), 'selfsigned.example.com': key('selfsigned'), 'expired.example.com': key('expired'), 'other.example.com': key('good') };
  store.set('middle.der', { body: fs.readFileSync(`${pki}/middle.der`), type: 'application/pkix-cert', status: 200 });
  const tls = require('tls');
  const ctx = Object.fromEntries(Object.entries(byName).map(([n, k]) => [n, tls.createSecureContext(k)]));
  const plain = http.createServer((q, r) => handle('http', q, r));
  const secure = https.createServer({ ...good, SNICallback: (n, cb) => cb(null, ctx[n] || null) }, (q, r) => handle('https', q, r));
  for (const s of [plain, secure]) { s.keepAliveTimeout = 1000; s.on('clientError', (e, sock) => sock.destroy()); s.on('tlsClientError', () => {}); }
  plain.listen(80, '0.0.0.0'); secure.listen(443, '0.0.0.0');
  http.createServer((q, r) => handle('http', q, r)).listen(8000, '0.0.0.0', () => { fs.writeFileSync('/run/world.ready', ''); });
  ftp(21); dns(); httpProxy(3128); socks(1080);
}

module.exports = { LAN, WAN, NAMES };
if (require.main === module) start(process.argv[2]);
