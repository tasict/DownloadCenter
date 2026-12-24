'use strict'
// Starts a build on a data set and prints what it makes of it.
//
//   node run.js <set> <archive> <bundle> <log file>
//
// Twice: first with the rest of the world as it was when the set was made
// (servers that stop half way, nobody who has the torrents), so that only
// taking over is seen; then once more on the result, with everything there,
// until all is finished. Times: a set is moved to the present when it is
// restored, by adding the same number of seconds everywhere.
const fs = require('node:fs')
const path = require('node:path')
const E = require('./env')
const { nas, V1, V2, ROOT, DATA, text, torrent, until, world, serve, Package, Peer, database, sleep } = E

const [name, archive, bundle, logFile] = process.argv.slice(2)
const version = E.execFileSync(bundle + '/bin/dcd', ['version'], { encoding: 'utf8' }).trim()
// Sections of lines. The second round prints only what it changed: "-" what
// is gone, "+" what is new.
const out = []
const rounds = []
let section
const head = title => { rounds.at(-1).set(title, section = []) }
const say = l => section.push(l)
function print() {
  const [first, second] = rounds
  for (const [t, l] of first) out.push(`${t}: ${l.length}`, ...l)
  for (const [t, l] of second) {
    const before = first.get(t) || [], count = x => { const m = new Map(); for (const y of x) m.set(y, (m.get(y) || 0) + 1); return m }
    const a = count(before), b = count(l)
    out.push(`${t}: ${l.length}`)
    for (const x of a.keys()) if (!b.has(x)) out.push('- ' + x)
    for (const [x, n] of b) if ((a.get(x) || 0) < n) out.push('+ ' + x)
  }
}
const now = () => Math.floor(Date.now() / 1000)
let set, shift, restored, theirs
const ids = new Set() // the ids the set came with

// ---- the times of a set

// A number that is a time around when the set was made, in seconds or
// milliseconds: from two years before to eleven years after (expiry dates).
const near = (v, base) => Number.isInteger(v) && v > base - 2 * 31536000 && v < base + 11 * 31536000
const isTime = (v, base) => near(v, base) ? 1 : near(Math.floor(v / 1000), base) && Number.isInteger(v) ? 1000 : 0
function each(v, fn, key = '') {
  if (Array.isArray(v)) return v.map(x => each(x, fn, key))
  if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, each(x, fn, k)]))
  return fn(v, key)
}
const json = s => { if (typeof s !== 'string' || !/^[[{]/.test(s)) return undefined; try { return JSON.parse(s) } catch { return undefined } }

const sum = f => E.crypto.createHash('sha1').update(fs.readFileSync(f)).digest('hex').slice(0, 10)
// restore unpacks the set and moves its times by the time since.
function restore() {
  fs.rmSync(nas.STATE + '/priv', { recursive: true })
  for (const v of [V1, V2]) for (const n of fs.readdirSync(v)) fs.rmSync(`${v}/${n}`, { recursive: true })
  E.execFileSync('sh', ['-c', 'gzip -dc "$0" | tar -xp --numeric-owner -f - -C /', archive])
  set = JSON.parse(fs.readFileSync('/run/set.json', 'utf8'))
  restored = now()
  shift = restored - set.packed
  const moved = v => { const u = isTime(v, set.packed); return u ? v + shift * u : v }
  const db2 = V1 + '/.torrent/ds.db'
  for (const f of [DATA + '/dc.db', db2]) if (fs.existsSync(f)) database(db => {
    for (const { name: t } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").all()) {
      for (const r of db.prepare(`SELECT rowid AS _id, * FROM ${t}`).all()) {
        for (const [k, v] of Object.entries(r)) {
          if (k === '_id') continue
          if (k === 'id') ids.add(v)
          const j = json(v)
          const w = j !== undefined ? JSON.stringify(each(j, moved)) : typeof v === 'number' ? moved(v) : /^\d{10}$/.test(v) ? String(moved(Number(v))) : v
          if (w !== v && !(j !== undefined && JSON.stringify(j) === w)) db.prepare(`UPDATE ${t} SET ${k} = ? WHERE rowid = ?`).run(w, r._id)
        }
      }
    }
  }, f)
  if (fs.existsSync(db2)) theirs = sum(db2)
  const st = DATA + '/updates/state.json'
  // An update to the version that is started now
  if (fs.existsSync(st)) fs.writeFileSync(st, JSON.stringify({ ...each(JSON.parse(fs.readFileSync(st, 'utf8')), moved), to: version }))
  for (const [d, t] of Object.entries(set.ages)) fs.utimesSync(d, t, t)
  walk((f, s) => { if (!s.isSymbolicLink()) fs.utimesSync(f, s.mtimeMs / 1000 + shift, s.mtimeMs / 1000 + shift) })
}

// walk goes through the volumes, deepest first (a folder's time changes
// with what is in it).
function walk(fn, dirs = [V1, V2]) {
  for (const d of dirs) {
    for (const n of fs.readdirSync(d).sort()) {
      const f = path.join(d, n), s = fs.lstatSync(f)
      if (f === ROOT + '/bin' || f === ROOT + '/web' || f === ROOT + '/certs') continue
      if (s.isDirectory()) walk(fn, [f])
      fn(f, s)
    }
  }
}

// official says what the official package left, with its times: an import only
// reads it. Not what it had of a link: that download goes on in the same file
// and takes it along when it is complete.
function official() {
  const all = {}
  walk((f, s) => {
    if (!/\/(\.torrent|@DownloadStationTempFiles\/[^/]+\/[^/]+\.torrent\.[0-9a-f]{40})(\/|$)/.test(f)) return
    all[f] = `${s.mode} ${s.uid}:${s.gid} ${s.mtimeMs} ` + (s.isDirectory() ? 'folder' : `${s.size} ${s.nlink} ${sum(f)}`)
  })
  return all
}

// ---- what is compared

// show writes a value so that it is the same on every run: times relative
// to when the set was packed, "now" for the ones made here.
function show(v, key = '') {
  if (typeof v === 'number') {
    const u = isTime(v, restored)
    if (!u) return v
    const d = Math.floor(v / u) - restored
    return d >= 0 && d < 86400 / 2 && !/^expires/.test(key) ? '<now>' : `<packed${d < 0 ? '' : '+'}${d}>`
  }
  if (typeof v === 'string') {
    if (/^\d{10}$/.test(v)) return show(Number(v), key)
    if (v === version && /version$|^to$/.test(key)) return '<version>'
    const j = json(v)
    return j !== undefined ? show(j, key) : v
  }
  if (Array.isArray(v)) return v.map(x => show(x, key))
  if (v && typeof v === 'object' && 'host' in v && 'owner' in v && !ids.has(v.id)) v = { ...v, id: '<new>' } // an account made here
  if (v && typeof v === 'object') return Object.fromEntries(Object.keys(v).filter(k => !LEFT_OUT.has(k)).sort().map(k => [k, MOMENT.has(k) || LOOSE.has(k) && v[k] ? '<some>' : show(v[k], k)]))
  return v
}
// What an instant decides, 0 included
const MOMENT = new Set(['active_secs', 'stalled_secs', 'down_rate', 'up_rate', 'eta', 'peers', 'seeds', 'duration_ms', 'duration_s'])
// The same, for what is not there at all while it is 0
const LEFT_OUT = new Set(['last_active', 'incomplete_secs', 'dht_secs'])
// Counters of time and traffic, and what is made at random
const LOOSE = new Set(['free', 'uptime', 'last_connected_at', 'last_data_at', 'last_event_id', 'analytics_id', 'analytics_counts', 'pid', 'delivery'])
const line = o => JSON.stringify(o)
// Half a download by address: how much of the piece under way counts, and
// how much was fetched twice, depends on the moment
function whole(t) {
  // A magnet may be done before dcd has looked at it even once
  if (/^magnet:/.test(t.source) && (!t.started_at || show(t.started_at) === '<now>')) { t = { ...t }; delete t.started_at }
  if (!['http', 'ftp'].includes(t.kind === 'url' ? t.proto : t.kind) || t.state === 'done') return t
  const r = { ...t }
  for (const k of ['done', 'done_bytes']) if (r[k]) r[k] = Math.floor(r[k] / 1048576) * 1048576
  if ('progress' in r && r.size) r.progress = `<${r.done} of ${r.size}>`
  if (r.down_total) r.down_total = '<some>'
  return r
}
const AUTO = { task_log: 1, events: 1, deliveries: 1, audit: 1 } // their numbers depend on what came first
const SILENT = /^(sqlite_)/

function tables() {
  database(db => {
    for (const { name: t } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all()) {
      if (SILENT.test(t)) continue
      let rows = db.prepare(`SELECT * FROM ${t}`).all().map(r => {
        if (AUTO[t]) { delete r.id; delete r.event_id }
        if (t === 'meta' || t === 'settings') return `${r.key} = ${LOOSE.has(r.key) && r.value ? '"<some>"' : line(show(r.value, r.key))}`
        if (t === 'tasks') r = whole(r)
        // Written every 15 seconds while it runs, and not at the end
        if (t === 'task_files' && /\.bin$/.test(r.path)) r.done = '<some>'
        // Columns that say nothing are left out
        return line(show(Object.fromEntries(Object.entries(r).filter(([k, v]) => !MOMENT.has(k) && v !== '' && v !== 0 && v !== '{}' && v !== '[]'))))
      }).sort()
      // What happens in the first moments may come before the channels listen
      if (t === 'deliveries') rows = [...new Set(rows)]
      if (t === 'meta') rows = rows.filter(x => !x.startsWith('update_checked = ')) // two minutes after the start
      if (t === 'events') rows = rows.filter(x => !(x.includes('"kind":"magnet"') && x.includes('"time":"<now>","type":"task.started"'))) // see whole
      head(`## table ${t}`)
      rows.forEach(say)
    }
  })
}

// Files whose contents are the engines' or dcd's own business
const INSIDE = /\/data\/(dc\.db|logs\/|run\/|libtorrent\/|lt\/|bt\/|ssh_|proxy_auth|public_trackers|analytics)|\/\.[0-9a-f]{40}\.parts$/
function files() {
  head('## files')
  const seen = new Map(), list = []
  walk((f, s) => {
    const type = s.isSymbolicLink() ? 'link' : s.isDirectory() ? 'dir' : s.isFile() ? 'file' : 'other'
    if (type === 'other' || /\.(db-wal|db-shm)$/.test(f)) return
    let l = `${type.padEnd(4)} ${(s.mode & 0o7777).toString(8).padStart(4, '0')} ${s.uid}:${s.gid} ${f}`
    if (type === 'link') l += ' -> ' + fs.readlinkSync(f)
    if (f.endsWith('/.torrent/ds.db')) l += sum(f) === theirs ? ' as it was' : ' CHANGED'
    else if (type === 'file' && !INSIDE.test(f)) l += ` ${s.size} bytes ${sum(f)}`
    if (type === 'file' && s.nlink > 1) { const k = `${s.dev}:${s.ino}`; if (!seen.has(k)) seen.set(k, []); seen.get(k).push([f, s.nlink]) }
    list.push([f, l])
  })
  list.sort((a, b) => a[0] < b[0] ? -1 : 1).forEach(x => say(x[1]))
  head('## files with several names')
  for (const g of [...seen.values()].map(g => `${g[0][1]} names: ${g.map(x => x[0]).sort().join(' = ')}`).sort()) say(g)
}

async function answers(p) {
  const get = async (u, as) => { const j = await p.call('GET', u, { as, ok: false }); return j }
  for (const as of ['admin', 'alice', 'bob']) {
    const l = (await p.tasks(as)).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : a.id < b.id ? -1 : 1)
    head(`## GET /tasks as ${as}`)
    for (const t of l) say(line(show(as === 'admin' ? whole(t) : { id: t.id, name: t.name, state: t.state })))
  }
  for (const [u, as] of [['/history', 'admin'], ['/history', 'alice'], ['/me', 'admin'], ['/me', 'alice'], ['/settings', 'admin'], ['/tokens', 'admin'], ['/tokens', 'alice'], ['/accounts', 'admin'], ['/accounts', 'alice'], ['/channels', 'admin'], ['/channels', 'alice'], ['/users', 'admin'], ['/search/sources', 'admin'], ['/search/plugins', 'admin'], ['/import', 'admin']]) {
    const j = show(await get(u, as))
    head(`## GET ${u} as ${as}`)
    for (const [k, v] of Object.entries(j)) {
      if (Array.isArray(v)) { say(`${k}: ${v.length}`); v.map(line).sort().forEach(x => say('  ' + x)) } else say(`${k}: ${line(v)}`)
    }
  }
}

// settled waits until nothing changes any more: not before the first minute
// is over, whose end brings the work done once a minute and once a day. ask:
// a torrent and who has it can miss each other, and would try again only half
// an hour later.
async function settled(p, since, ask) {
  let last = '', at = Date.now(), asked = 0
  await until(() => `an end of changes: ${last.slice(0, 3000)}`, async () => {
    const s = JSON.stringify((await p.tasks()).map(t => [t.name, t.state, t.done, t.error && t.error.message, t.location].join(' | ')).sort()) + database(db => JSON.stringify(db.prepare('SELECT (SELECT COUNT(*) FROM task_log) a, (SELECT COUNT(*) FROM events) b').get()))
    if (s !== last) { last = s; at = Date.now() }
    if (Date.now() - at < 15000 || Date.now() - since < 75000) return false
    const waiting = ask && asked++ < 5 ? (await p.tasks()).filter(t => ['downloading', 'metadata'].includes(t.state)).map(t => t.id) : []
    if (!waiting.length || !(await ask(waiting))) return true
    at = Date.now()
    return false
  }, 400000)
}

const logged = []
async function round(title, p, before, ask) {
  const t0 = Date.now()
  rounds.push(new Map())
  await p.start()
  if (before) await before()
  await settled(p, t0, ask)
  await answers(p)
  await p.stop()
  tables()
  files()
  const l = fs.readFileSync(DATA + '/logs/dcd.log', 'utf8')
  // Each line once: how often it tried something depends on the moment. What
  // runs beside the start comes after it, sorted.
  const lines = [...new Set(l.slice(l.lastIndexOf('\n', l.lastIndexOf(' starting (root ')) + 1).trimEnd().split('\n').filter(x => !/the previous message was repeated| update check: /.test(x)).map(x => x.replace(/^\d{4}\/\d\d\/\d\d \d\d:\d\d:\d\d(\.\d+)? /, '').replace(/\bpid \d+/g, 'pid <pid>').replace(`dcd ${version} `, 'dcd <version> ').replace(`-> ${version}:`, '-> <version>:')))]
  const beside = x => /^(auth|notify|search): /.test(x)
  logged.push(`# ${title}`, ...lines.filter(x => !beside(x)), ...lines.filter(beside).sort())
}

async function main() {
  await E.begin()
  restore()
  const before = official()
  for (const [n, size] of Object.entries(set.served)) await serve(n, text(n, size))
  const p = new Package(bundle)
  p.install()
  fs.mkdirSync(DATA, { recursive: true, mode: 0o700 })
  fs.writeFileSync(DATA + '/memory_profile', 'normal\n', { mode: 0o600 })
  if (set.qdownload) { fs.rmSync(E.QDOWNLOAD, { recursive: true, force: true }); fs.symlinkSync(set.qdownload, E.QDOWNLOAD) }
  // Versions that ran aria2 left it running
  let aria
  if (fs.existsSync(DATA + '/run/aria2.pid')) {
    aria = E.spawn(process.execPath, ['-e', 'setInterval(() => {}, 1e8)'], { argv0: 'aria2c', stdio: 'ignore' })
    fs.writeFileSync(DATA + '/run/aria2.pid', aria.pid + '\n')
  }
  await round('taking over', p, async () => {
    if (name === 'official') {
      head('## POST /import')
      say(line(show(await p.call('POST', '/import', { json: { settings: true, unfinished: true, completed: true, accounts: true } }))))
    }
  })
  head('## QTS')
  if (aria) say(`the aria2 that was running: ${aria.exitCode !== null || aria.signalCode ? 'ended' : 'still there'}`)
  say(`Qdownload: ${(() => { try { return fs.readlinkSync(E.QDOWNLOAD) } catch { return 'gone' } })()}`)
  // Calls of its programs that change something
  ;[...new Set(nas.calls('calls'))].filter(c => !/^appriv (-C|-l|--get_app)/.test(c)).sort().forEach(say)

  await world('POST', 'open')
  // The other client is the engine of 1.5.1: that of 2.0 is only started by dcd
  const peer = await new Peer(fs.existsSync('/before/bin/dc-bt') ? '/before' : bundle).start()
  const has = new Set()
  for (const [n, t] of Object.entries(set.torrents)) if (!n.includes('#')) { const x = torrent(n, t.files, t.more); await peer.seed(x); has.add(x.infohash) }
  await round('finishing', p, async () => {
    const l = await p.tasks()
    for (const [action, which] of [['resume', t => t.state === 'paused'], ['retry', t => t.state === 'error']]) {
      const ids = l.filter(which).map(t => t.id)
      if (ids.length) await p.call('POST', '/tasks/bulk', { json: { ids, action } })
    }
  }, async ids => {
    const missed = ids.filter(id => has.has(id))
    for (const infohash of missed) await peer.call('refresh_peers', { infohash })
    return missed.length > 0
  })
  await peer.stop()
  const after = official(), changed = Object.keys({ ...before, ...after }).filter(f => before[f] !== after[f])
  if (changed.length) throw new Error('the data of the official package is not as it was:\n' + changed.map(f => `${f}\n  ${before[f]}\n  ${after[f]}`).join('\n'))
  if (name === 'official' && Object.keys(before).length < 10) throw new Error('there is no data of the official package')
}

main().then(() => {
  E.end()
  print()
  fs.writeFileSync(logFile, logged.join('\n') + '\n')
  process.stdout.write(out.join('\n') + '\n', () => process.exit(0))
}, e => {
  console.error(e.stack)
  try { console.error(fs.readFileSync(DATA + '/logs/dcd.log', 'utf8').slice(-4000)) } catch { /* none */ }
  process.exit(1)
})
