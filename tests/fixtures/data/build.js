'use strict'
// Makes one data set: runs an old version, uses it like two administrators
// and two other accounts would, stops it in the middle and packs what is
// left. What an old version cannot be made to leave here is written by hand
// afterwards (synthetic below).
//
//   node build.js <version> <bundle> <bundle of 1.5.1, for the other torrent client> <archive>
const fs = require('node:fs')
const path = require('node:path')
const E = require('./env')
const official = require('./official')
const { nas, V1, V2, ROOT, DATA, TRACKER, text, torrent, until, world, serve, Package, Peer, database } = E

const [version, bundle, other, out] = process.argv.slice(2)
const since = v => { if (version === 'official') return true; const n = s => s.split('.').reduce((a, x) => a * 100 + Number(x), 0); return n(version) >= n(v) }
const log = m => console.error(`${version}: ${m}`)
const FILES = 'http://files.lan/s/'

const served = {} // name -> size, what files.lan has
const torrents = {} // name -> how to make it, for the runner

async function file(name, size, query = '') {
  served[name] = size
  await serve(name, text(name, size))
  return FILES + name + query
}
function make(name, files, more = {}) {
  torrents[name] = { files, more }
  return torrent(name, files, more)
}

// Another client that has only some of a torrent's files: the download gets
// exactly as far as those, however slow the machine is.
async function some(peer, T, names) {
  const dir = `/run/peer/data/${T.infohash}`
  for (const f of T.parts.filter(x => names.includes(x.path))) {
    fs.mkdirSync(path.dirname(path.join(dir, T.name, f.path)), { recursive: true })
    fs.writeFileSync(path.join(dir, T.name, f.path), f.body)
  }
  fs.mkdirSync(dir, { recursive: true })
  await peer.call('add', { torrent_b64: T.bytes.toString('base64'), save_path: dir, seed_ratio: 0, seed_time: 0, max_up: 0, max_down: 0, check: true })
}

const THREE = [['a.txt', 60000], ['b.txt', 60000], ['sub/c.txt', 60000]]
const act = (p, as, ids, action, more = {}) => p.call('POST', '/tasks/bulk', { as, json: { ids: [ids].flat(), action, ...more } })

async function populate(p, peer) {
  if (!since('1.0.0')) {
    await p.call('POST', '/users', { json: { names: ['alice', 'bob'], role: 'user' } })
    await p.call('POST', '/users', { json: { name: 'carol', role: 'admin' } })
  }
  for (const u of ['admin', 'carol', 'alice', 'bob']) await p.call('GET', '/me', { as: u })
  await p.call('PUT', '/settings', { json: {
    temp_dir: 'Download', history_days: 30, disk_low_mb: 64,
    http: { max_num: 20, max_down: 9000 }, ftp: { max_num: 3 }, bt: { max_num: 20, max_up: 800 },
    schedule: { enabled: true, days: Array(7).fill('1'.repeat(24)) },
    torrent: { lt_port_from: 27401, lt_port_to: 27404, dht: false, lsd: false, pex: false, upnp: false, encrypt: false, seed_ratio: 0, seed_time: 0, torrent_max_conn: 60, stall_minutes: 30 },
    proxy: { profiles: [{ id: 'px1', name: 'Office', type: 'http', host: 'files.lan', port: 3128, user: 'office', sites: 'proxied.example.com', for_users: true }], apply_trackers: true },
    proxy_passwords: { px1: 'px-secret' },
    external_url: 'https://nas.example.com/DownloadCenter',
  } })
  await p.call('PUT', '/me/prefs', { as: 'alice', json: { theme: 'dark', lang: 'JPN' }, ok: false })

  // Accounts, tokens, channels
  await p.call('POST', '/accounts', { as: 'alice', json: { kind: 'site', host: 'files.lan', username: 'alice', secret: 'site-secret' } })
  await p.call('POST', '/accounts', { json: { kind: 'realdebrid', username: 'someone@example.com', secret: 'RD-KEY' } })
  await p.call('POST', '/accounts', { as: 'alice', json: { kind: 'cookies', username: 'jar', secret: '# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tFALSE\t4102444800\tsession\tabc\n', enabled: false } })
  await p.call('POST', '/tokens', { json: { name: 'script', tasks: 'all', scopes: ['tasks:read', 'tasks:add', 'tasks:control', 'events:read', 'settings:read'], expires_days: 90, rate_limit: 60 } })
  await p.call('POST', '/tokens', { as: 'alice', json: { name: 'phone', scopes: ['tasks:read', 'tasks:add'], sources: ['url', 'magnet'], ip_allow: ['10.77.0.0/24'] } })
  await p.call('POST', '/webhooks', { json: { name: 'Hook', url: 'http://hooks.lan/hook', events: ['task.completed', 'task.failed'] } })
  await p.call('POST', '/channels', { as: 'alice', json: { service: 'ntfy', name: 'Phone', config: { server: 'https://ntfy.sh', topic: 'alice-topic' }, events: ['task.completed'], quiet: '22:00-07:00', enabled: false } })
  const bot = await p.call('POST', '/channels', { json: { service: 'telegram', name: 'Bot', config: { bot_token: '123:abc' }, operate: true, events: [] } })
  await world('PUT', 'telegram', JSON.stringify([{ update_id: 41, message: { message_id: 1, from: { id: 77, username: 'someone' }, chat: { id: 77 }, text: `/link ${bot.pair.code}` } }]))
  await until('the chat to be linked', () => database(db => db.prepare('SELECT * FROM chat_links').all().length === 1))
  if (since('1.0.0')) {
    await p.call('PUT', '/analytics', { json: { enabled: true } })
    await p.call('POST', '/analytics/ui', { json: { counts: { open: 1 } } })
  }
  if (since('1.4.0')) await search(p)

  // Downloads by address. hold: the server stops there, in the second MiB
  const HOLD = '?hold=1300000', BIG = 2600000, id = {}
  id.down = await p.add('admin', { source: await file('url-down.bin', BIG, HOLD) })
  id.downMove = await p.add('admin', { source: await file('url-down-move.bin', BIG, HOLD), move_to: 'Media' })
  id.downAlice = await p.add('alice', { source: await file('url-down-alice.bin', BIG, HOLD) })
  id.downBob = await p.add('bob', { source: await file('url-down-bob.bin', BIG, HOLD), auto_remove: 'completed' })
  id.pause = await p.add('admin', { source: await file('url-pause.bin', BIG, HOLD) })
  id.pauseAlice = await p.add('alice', { source: await file('url-pause-alice.bin', BIG, HOLD) })
  // Her temporary folder becomes a link later (tamper)
  if (!since('1.4.0')) id.linked = await p.add('alice', { source: await file('url-linked-alice.bin', BIG, HOLD) })
  id.done = await p.add('admin', { source: await file('url-done.bin', 50000), move_to: 'Media' })
  id.doneAlice = await p.add('alice', { source: await file('url-done-alice.bin', 50000) })
  id.doneBob = await p.add('bob', { source: await file('url-done-bob.bin', 50000) })
  id.fail = await p.add('admin', { source: FILES + 'url-missing.bin' })
  id.failAlice = await p.add('alice', { source: FILES + 'url-missing-alice.bin' })
  id.ftp = await p.add('admin', { source: 'ftp://ftp:secret@files.lan/20000/ftp-done.bin' })
  if (since('1.4.5')) id.tls = await p.add('admin', { source: (await file('url-tls.bin', BIG, HOLD)).replace('http://files.lan', 'https://selfsigned.example.com'), skip_cert_check: true })
  const half = x => x.done >= 1048576
  for (const k of ['down', 'downMove', 'pause', 'tls']) if (id[k]) await p.state(id[k], 'downloading', 'admin', half)
  await p.state(id.downAlice, 'downloading', 'alice', half)
  await p.state(id.pauseAlice, 'downloading', 'alice', half)
  if (id.linked) await p.state(id.linked, 'downloading', 'alice', half)
  await p.state(id.downBob, 'downloading', 'bob', half)
  await p.state(id.done, 'done')
  await p.state(id.ftp, 'done')
  await p.state(id.doneAlice, 'done', 'alice')
  await p.state(id.doneBob, 'done', 'bob')
  await p.state(id.fail, 'error')
  await p.state(id.failAlice, 'error', 'alice')
  await act(p, 'admin', id.pause, 'pause')
  await act(p, 'alice', id.pauseAlice, 'pause', { minutes: 600 })
  log('downloads by address are ready')

  // Torrents. One whose seeding is over first
  const T = {}
  await p.call('PUT', '/settings', { json: { torrent: { seed_time: -1 } } })
  T.ended = make('bt-ended', [['a.txt', 40000]])
  await peer.seed(T.ended)
  await p.addTorrent('admin', T.ended)
  await p.state(T.ended.infohash, 'done')
  await p.call('PUT', '/settings', { json: { torrent: { seed_time: 0 } } })
  // Seeding
  const seed = [['seed', 'admin', {}], ['seed-alice', 'alice', {}], ['seed-move', 'admin', { move_to: 'Web' }], ['seed-pause', 'admin', {}], ['seed-single', 'admin', {}],
    ...(since('1.2.0') ? [['seed-changed', 'admin', {}], ['seed-linked', 'alice', {}], ['seed-gone', 'admin', {}], ['seed-far', 'admin', { move_to: 'Media' }]] : [['seed-far', 'admin', { move_to: 'Media' }]])]
  for (const [k, as, o] of seed) {
    T[k] = k === 'seed-single' ? make('bt-seed-single.txt', [['', 50000]]) : make('bt-' + k, [['a.txt', 30000], ['sub/b.txt', 30000]])
    await peer.seed(T[k])
    await p.addTorrent(as, T[k], o)
  }
  for (const [k, as] of seed) await p.state(T[k].infohash, 'seeding', as)
  await act(p, 'admin', T['seed-pause'].infohash, 'pause')
  // Downloading: one file and a bit
  const part = [['down', 'admin', {}], ['down-alice', 'alice', {}], ['down-move', 'admin', { move_to: 'Web' }], ['down-pause', 'admin', {}], ['down-picked', 'admin', { files: '0,2' }]]
  for (const [k, as, o] of part) {
    T[k] = make('bt-' + k, THREE)
    await some(peer, T[k], ['a.txt'])
    await p.addTorrent(as, T[k], o)
  }
  T['down-single'] = make('bt-down-single.txt', [['', 60000]])
  await p.addTorrent('alice', T['down-single'])
  for (const [k, as] of part) {
    const there = () => p.state(T[k].infohash, 'downloading', as, x => x.done >= 49152)
    // The two may miss each other at the first announce; the next is half an
    // hour later, or when the task goes on after a pause
    for (let i = 0; ; i++) {
      try { await there(); break } catch (e) { if (i === 2) throw e }
      await act(p, as, T[k].infohash, 'pause')
      await p.state(T[k].infohash, 'paused', as)
      await act(p, as, T[k].infohash, 'resume')
    }
  }
  await p.state(T['down-single'].infohash, 'downloading', 'alice')
  await act(p, 'admin', T['down-pause'].infohash, 'pause')
  // The same content under another infohash, folded into the first task
  T.twin = make('bt-down', THREE, { source: 'twin' })
  torrents['bt-down#twin'] = torrents['bt-down']
  torrents['bt-down'] = { files: THREE, more: {} }
  await p.addTorrent('admin', T.twin, { content_of: T.down.infohash })
  // The data was in the folder before the torrent came
  T.found = make('bt-found', [['a.txt', 30000], ['b.txt', 30000]])
  T.foundPart = make('bt-found-part', [['a.txt', 40000], ['b.txt', 40000]])
  for (const [t, n] of [[T.found, 2], [T.foundPart, 1]]) {
    for (const f of t.parts.slice(0, n)) { const to = path.join('/share/CACHEDEV1_DATA/Download', t.name, f.path); fs.mkdirSync(path.dirname(to), { recursive: true }); fs.writeFileSync(to, f.body) }
    await p.addTorrent('admin', t)
  }
  await p.state(T.found.infohash, 'seeding')
  await p.state(T.foundPart.infohash, 'downloading')
  // No list of files yet
  T.magnet = make('bt-magnet', [['a.txt', 30000]])
  await p.add('alice', { source: `magnet:?xt=urn:btih:${T.magnet.infohash}&dn=bt-magnet&tr=${encodeURIComponent(TRACKER)}` })
  log('torrents are ready')

  // What people did to the files afterwards
  const at = `${V1}/Download`, home = `${V1}/homes/alice/Download`
  if (T['seed-changed']) {
    const f = `${at}/bt-seed-changed/a.txt`, b = fs.readFileSync(f)
    b.write('changed', 5000)
    fs.writeFileSync(f, b)
    fs.linkSync(`${home}/bt-seed-linked/a.txt`, `${home}/another name.txt`)
    fs.rmSync(`${at}/bt-seed-gone/a.txt`)
  }
  return { id, T }
}

// A source of one's own, one with a key, and a built-in one switched
async function search(p) {
  const P = { schema: 1, id: 'example', name: 'Example', version: '2', type: 'json', request: { url: 'https://www.example.com/search?q={query}&n={limit}', headers: { 'X-Key': '{setting:key}' } }, settings: [{ id: 'key', label: 'Key', secret: true, required: true }], test_query: 'x',
    response: { items: 'list', fields: { title: 'name', infohash: 'hash', size: 'bytes' } } }
  await p.call('POST', '/search/plugins', { json: { json: JSON.stringify(P), settings: { key: 'example-key' } } })
  await p.call('PUT', '/search/plugins/fosstorrents', { json: { enabled: true, audience: 'admins' } })
}

// Now and in the past: rows no version can be asked for
const now = Math.floor(Date.now() / 1000)
const NONE = { user_paused: 0, options: '{}', caller: 'Web' }
let place = 90
function row(db, r) {
  const c = { ...NONE, created_at: now - 7200, started_at: now - 7100, position: place++, engine: 'builtin', kind: 'http', owner: 'admin', temp_dir: `${V1}/Download`, name: '', ...r }
  if (typeof c.options !== 'string') c.options = JSON.stringify(c.options)
  db.prepare(`INSERT INTO tasks (${Object.keys(c).join(',')}) VALUES (${Object.keys(c).map(() => '?').join(',')})`).run(...Object.values(c))
}
const hashOf = url => E.crypto.createHash('sha1').update(url).digest('hex')
const put = (f, b, own = [0, 0], mode = 0o664) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, b); fs.chmodSync(f, mode); fs.chownSync(f, ...own) }

// Moves that were under way when the NAS went down: not started, done, lost,
// and one from before moves were written down
async function moving() {
  const dst = `${V2}/Media`, work = h => since('1.4.0') ? `${V2}/@DownloadCenterTemp/${h}` : `${V1}/Download/@DownloadCenterTemp/${h}`
  const list = [['url-moving.bin', true, false], ['url-moved.bin', false, true], ['url-lost.bin', false, false], ['url-old-move.bin', true, false]]
  for (const [n, there, arrived] of list) {
    await file(n, 30000)
    const h = hashOf(FILES + n), src = work(h)
    if (there) put(`${src}/${n}`, text(n, 30000))
    if (arrived) put(`${dst}/${n}`, text(n, 30000))
    if (since('1.4.0') && there) for (const d of [path.dirname(src), src]) fs.chmodSync(d, 0o700)
    database(db => row(db, { hash: h, source: FILES + n, name: n, state: 'moving', move_dir: dst, work_dir: src, size: 30000, done_bytes: 30000, finished_at: now - 60, options: n === 'url-old-move.bin' ? {} : { out: n, move_src: src, move_dst: dst } }))
  }
}

// Up to 1.3 the temporary folders of a user were in her own home: what she
// may have done there. Only regular files of root with one name are carried
// into the private folder, and a folder that became a link is not used.
function tamper(id, T) {
  const work = h => database(db => db.prepare('SELECT work_dir FROM tasks WHERE hash = ?').get(h).work_dir)
  const down = work(id.downAlice), linked = work(id.linked), alice = [1002, 100], home = `${V1}/homes/alice`
  put(down + '/hers.txt', 'not the download', alice)
  fs.symlinkSync('/etc/passwd', down + '/link')
  fs.renameSync(linked, home + '/taken away')
  fs.symlinkSync(home + '/taken away', linked)
  const bt = work(T['down-alice'].infohash) || home + '/Download'
  fs.linkSync(`${bt}/${T['down-alice'].name}/a.txt`, home + '/a second name.txt')
}

// Things past their time: history older than history_days, records older
// than they are kept, temporary folders without a task
function old() {
  const day = 86400, h = hashOf(FILES + 'url-forgotten.bin'), base = since('1.4.0') ? V1 : V1 + '/Download'
  database(db => {
    row(db, { hash: h, source: FILES + 'url-forgotten.bin', name: 'url-forgotten.bin', state: 'done', size: 5, done_bytes: 5, created_at: now - 41 * day, started_at: now - 41 * day, finished_at: now - 41 * day, removed_at: now - 40 * day, data_path: `${V1}/Download/url-forgotten.bin` })
    db.prepare('INSERT INTO task_files (hash, idx, path, size, done) VALUES (?, 1, ?, 5, 5)').run(h, 'url-forgotten.bin')
    db.prepare('INSERT INTO task_log (hash, time, msg) VALUES (?, ?, ?)').run(h, now - 41 * day, 'Added')
    for (const d of [31, 29]) db.prepare("INSERT INTO events (type, time, owner, task_hash, data) VALUES ('task.completed', ?, 'admin', ?, '{}')").run(now - d * day, h)
    const token = db.prepare("SELECT id FROM tokens WHERE owner = 'admin'").get().id
    for (const d of [91, 89]) db.prepare("INSERT INTO audit (time, token_id, owner, ip, method, path, status) VALUES (?, ?, 'admin', '10.77.0.9', 'POST', '/tasks', 200)").run(now - d * day, token)
  })
  for (const [n, d] of [['a', 10], ['b', 1]]) {
    const f = `${base}/@DownloadCenterTemp/${n.repeat(40)}`
    put(f + '/rest.bin', 'rest')
    // Versions since 1.4 close theirs, at the root of the volume
    if (base === V1) fs.chmodSync(f, 0o700)
    fs.utimesSync(f, now - d * day, now - d * day)
  }
}

// What versions before 0.9.1 left: they ran aria2 for addresses
async function aria2() {
  put(`${DATA}/run/aria2.pid`, '4194000\n')
  for (const f of ['data/aria2.conf', 'data/aria2.secret', 'data/aria2_port', 'data/aria2.dht', 'data/logs/aria2.log', 'data/logs/aria2.out', 'bin/aria2c']) put(`${ROOT}/${f}`, 'left behind\n', [0, 0], 0o600)
  // Half a download with aria2's own record: version 1, pieces 0 and 2 of 3
  const n = 'url-aria2.bin', size = 2600000, url = await file(n, size, '?hold=2097152')
  const h = hashOf(url), work = `${V1}/Download/@DownloadCenterTemp/${h}`
  const b = text(n, size), ctl = Buffer.alloc(6 + 4 + 4 + 8 + 8 + 4 + 1 + 4)
  b.fill(0, 1048576, 2097152)
  ctl.writeUInt16BE(1, 0); ctl.writeUInt32BE(1048576, 10); ctl.writeBigUInt64BE(BigInt(size), 14); ctl.writeUInt32BE(1, 30); ctl[34] = 0b10100000
  put(`${work}/${n}`, b)
  put(`${work}/${n}.aria2`, ctl)
  const T = make('bt-aria2', [['a.txt', 30000]])
  const mag = `magnet:?xt=urn:btih:${T.infohash}&dn=bt-aria2`
  database(db => {
    row(db, { hash: h, source: url, name: n, state: 'downloading', work_dir: work, size, done_bytes: size - 1048576, engine: 'aria2', engine_ref: h.slice(0, 16) })
    row(db, { hash: hashOf(FILES + 'aria2-failed.bin'), source: FILES + 'aria2-failed.bin', name: 'aria2-failed.bin', state: 'error', engine: 'aria2', error_code: 'aria2_3', error_msg: '找不到檔案（404）' })
    row(db, { hash: T.infohash, kind: 'bt', source: mag, name: 'bt-aria2', state: 'metadata', engine: 'aria2', engine_ref: 'abcdef0123456789', options: { magnet: mag } })
    // The one proxy before profiles
    const c = JSON.parse(db.prepare("SELECT value FROM settings WHERE key = 'config'").get().value)
    c.proxy = { type: 'socks5', host: 'files.lan', port: 1080, user: 'office', remote_dns: true, apply_url: false, no_proxy: 'files.lan', notify: true, apply_trackers: false, apply_peers: false }
    db.prepare("UPDATE settings SET value = ? WHERE key = 'config'").run(JSON.stringify(c))
    db.prepare("DELETE FROM secrets WHERE key LIKE 'proxy:%'").run()
    db.prepare("INSERT INTO secrets (key, value) VALUES ('proxy:password', 'px-secret')").run()
  })
}

// The .parts file versions up to 1.0.2 forgot beside a finished torrent
function partFile(T) {
  const h = T.ended.infohash
  put(`${V1}/Download/.${h}.parts`, 'left behind')
}

async function main() {
  if (version === 'official') return theirs()
  await E.begin()
  if (!since('1.0.0')) {
    // Before QTS knew the application; the official package had been in use
    fs.rmSync(`${nas.STATE}/priv/DownloadCenter`)
    fs.writeFileSync(`${nas.STATE}/priv/DownloadStation`, 'mallory:1004:1:1\n')
    nas.official({ enabled: false })
    official.make(['half', 'ended'])
  }
  const p = new Package(bundle)
  p.install()
  fs.mkdirSync(DATA, { recursive: true, mode: 0o700 })
  fs.writeFileSync(DATA + '/memory_profile', 'normal\n')
  const peer = await new Peer(other).start()
  await p.start()
  log('is running')
  const { id, T } = await populate(p, peer)
  if (!since('1.0.0')) {
    const r = await p.call('POST', '/import', { json: { unfinished: true, completed: true, accounts: false, settings: false } })
    log(`imported ${JSON.stringify(r)}`)
    for (const [n, t] of Object.entries(official.torrents())) if (n === 'half') { torrents[t.name] = { files: t.parts.map(f => [f.path, f.body.length]), more: {} }; await p.state(t.infohash, 'downloading') }
  }
  if (since('1.0.2') && !since('1.5.0')) {
    if (since('1.4.0')) { fs.rmSync(E.QDOWNLOAD, { recursive: true, force: true }); await p.call('POST', '/v4', { json: { enable: true } }); await p.legacy() }
  }
  await peer.stop()
  log(`states: ${(await p.tasks()).map(t => `${t.name} ${t.state}`).join(', ')}`)
  await p.stop()
  await moving()
  old()
  if (!since('1.4.0')) tamper(id, T)
  if (!since('1.0.0')) { await aria2(); partFile(T) }
  if (version === '1.4.5') {
    // The update to 1.5.1 that brings the next version
    put(DATA + '/updates/state.json', JSON.stringify({ from: '1.4.5', to: '1.5.1', started: now }), [0, 0], 0o600)
  }
  pack()
}

// Only the official package's files: what the import finds
async function theirs() {
  await E.begin()
  nas.official({ enabled: false })
  official.make()
  Object.assign(served, official.served)
  for (const t of Object.values(official.torrents())) torrents[t.name] = { files: t.parts.map(f => [f.path, f.body.length]), more: {} }
  pack()
}

// pack: data/ as it is after the end of dcd, the shared folders and what QTS
// knows about the package. The programs are the bundle's, not ours to store.
function pack() {
  // The unpacking in the container leaves folders with the time it ran
  const packed = Math.floor(Date.now() / 1000), ages = {}
  const look = d => { for (const n of fs.readdirSync(d)) { const f = `${d}/${n}`, s = fs.lstatSync(f); if (!s.isDirectory()) continue; look(f); if (packed - s.mtimeMs / 1000 > 3600) ages[f] = Math.floor(s.mtimeMs / 1000) } }
  for (const v of [V1, V2]) look(v)
  fs.writeFileSync('/run/set.json', JSON.stringify({ version, packed, ages, qdownload: link(E.QDOWNLOAD), served, torrents }, null, 1))
  // The system's certificates and the package's in one file: made again at
  // every start, and by far the largest files
  for (const f of ['bt/ca.pem', 'run/dc-dl-ca.pem']) fs.rmSync(`${DATA}/${f}`, { force: true })
  const list = ['run/set.json', 'etc/config/qpkg.conf', 'run/qts/priv']
  for (const f of ['etc/config/ds.conf']) if (fs.existsSync('/' + f)) list.push(f)
  for (const v of [V1, V2]) for (const n of fs.readdirSync(v).sort()) if (n !== '.qpkg') list.push(`${v.slice(1)}/${n}`)
  if (fs.existsSync(ROOT)) for (const n of fs.readdirSync(ROOT).sort()) if (!['web', 'certs', 'bin'].includes(n)) list.push(`${ROOT.slice(1)}/${n}`)
  if (fs.existsSync(ROOT + '/bin/aria2c')) list.push(ROOT.slice(1) + '/bin/aria2c')
  E.execFileSync('sh', ['-c', 'cd / && tar -cf - "$@" | gzip -9 > "$0"', out, ...list], { stdio: ['ignore', 'inherit', 'inherit'] })
  log(`packed ${fs.statSync(out).size} bytes`)
}
const link = f => { try { return fs.readlinkSync(f) } catch { return '' } }

main().then(() => { E.end(); process.exit(0) }, e => { console.error(e.stack); try { console.error(fs.readFileSync(DATA + '/logs/dcd.log', 'utf8').slice(-3000)) } catch { /* none */ } process.exit(1) })
