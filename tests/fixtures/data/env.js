'use strict'
// The container the data sets are made and tried in: the small QTS and the
// outside world of tests/contract, and a package that can be of any version.
const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { spawn, spawnSync, execFileSync } = require('node:child_process')
const LIB = path.join(__dirname, '../../contract/lib')
const nas = require(LIB + '/nas')
const { request, multipart } = require(LIB + '/client')
const torrents = require(LIB + '/torrents')
const { Peer } = require(LIB + '/peer')

const { V1, V2 } = nas
const ROOT = `${V1}/.qpkg/DownloadCenter`
const DATA = ROOT + '/data'
const PORT = 18780
const API = '/DownloadCenter/api/v1'
const TRACKER = 'http://tracker.lan:8000/swarm/announce'
const QDOWNLOAD = '/home/httpd/cgi-bin/Qdownload'
const sleep = ms => new Promise(ok => setTimeout(ok, ms))

// The contents of every file: blocks that say where they are, so that a data
// set is small when it is packed and a wrong byte still shows.
function text(name, size) {
  const b = Buffer.alloc(size, '.')
  for (let o = 0; o < size; o += 4096) b.write(`${name} ${o}\n`, o)
  return b
}
const torrent = (name, files, more = {}) => torrents.make({ name, files: files.map(([p, n]) => [p, text(`${name}/${p}`, n)]), piece: 16384, announce: TRACKER, ...more })

async function until(what, fn, ms = 60000) {
  const end = Date.now() + ms
  for (;;) {
    const v = await fn()
    if (v) return v
    if (Date.now() > end) throw new Error(`waited ${ms / 1000} s for ${typeof what === 'function' ? await what() : what}`)
    await sleep(100)
  }
}

let signIn
// begin makes the NAS and the world.
async function begin() {
  nas.install()
  nas.reset()
  fs.mkdirSync(path.dirname(QDOWNLOAD), { recursive: true })
  execFileSync('sh', [LIB + '/net.sh', '/run/pki'], { stdio: ['ignore', 'inherit', 'inherit'] })
  // Everybody trusts the authority of the world outside: the old versions
  // know the system's list only
  fs.appendFileSync('/etc/ssl/certs/ca-certificates.crt', '\n' + fs.readFileSync('/run/pki/ca.crt', 'utf8'))
  signIn = new nas.SignIn()
  await signIn.start()
}
function end() { if (signIn) signIn.stop(); try { process.kill(Number(fs.readFileSync('/run/world.pid', 'utf8'))) } catch { /* gone */ } }

const world = async (method, p, body) => (await request({ host: '10.77.0.2', port: 80, method, path: '/ctl/' + p, headers: {}, body })).json
const serve = (name, body) => world('PUT', 's/' + encodeURIComponent(name), body)

class Package {
  constructor(bundle) { this.bundle = bundle }

  // install puts the programs of the bundle in place, as an update does:
  // files of its own only, whatever else is there stays.
  install() {
    fs.mkdirSync(ROOT + '/bin', { recursive: true })
    for (const f of ['arch', 'dcd', 'dc-dl', 'dc-bt']) {
      fs.rmSync(`${ROOT}/bin/${f}`, { force: true })
      fs.copyFileSync(`${this.bundle}/bin/${f}`, `${ROOT}/bin/${f}`)
      fs.chmodSync(`${ROOT}/bin/${f}`, 0o755)
    }
    fs.rmSync(ROOT + '/web', { recursive: true, force: true })
    if (fs.existsSync(this.bundle + '/shared/web')) fs.symlinkSync(this.bundle + '/shared/web', ROOT + '/web')
    fs.mkdirSync(ROOT + '/certs', { recursive: true })
    if (fs.existsSync(this.bundle + '/shared/certs/cacert.pem')) fs.copyFileSync(this.bundle + '/shared/certs/cacert.pem', ROOT + '/certs/cacert.pem')
  }

  async start() {
    fs.mkdirSync(DATA + '/logs', { recursive: true, mode: 0o700 })
    const log = fs.openSync(DATA + '/logs/dcd.log', 'a', 0o600)
    this.proc = spawn(ROOT + '/bin/dcd', ['serve', '-root', ROOT, '-port', String(PORT)], { stdio: ['ignore', log, log], cwd: ROOT, env: { PATH: '/usr/sbin:/usr/bin:/sbin:/bin', TZ: process.env.TZ } })
    fs.closeSync(log)
    let gone = ''
    this.proc.on('exit', (code, sig) => { gone = `dcd ended (${sig || code})` })
    await until(() => `dcd; its log ends with ${fs.readFileSync(DATA + '/logs/dcd.log', 'utf8').slice(-1500)}`, async () => {
      if (gone) throw new Error(`${gone}: ${fs.readFileSync(DATA + '/logs/dcd.log', 'utf8').slice(-1500)}`)
      try { return (await request({ port: PORT, path: '/DownloadCenter/healthz', timeout: 2000 })).status === 200 } catch { return false }
    })
    try { this.secret = fs.readFileSync(DATA + '/proxy_auth', 'utf8').trim() } catch { this.secret = '' }
  }

  async stop() {
    if (!this.proc || this.proc.exitCode !== null) return
    const done = new Promise(ok => this.proc.once('exit', ok))
    this.proc.kill('SIGTERM')
    const t = setTimeout(() => { this.proc.kill('SIGKILL'); this.killed = true }, 60000)
    await done
    clearTimeout(t)
    if (this.killed) throw new Error('dcd did not stop within 60 s')
    // dc-bt and dc-dl go with it
    await until('the engines to end', () => !fs.readdirSync('/proc').some(p => { try { return /^\d+$/.test(p) && fs.readFileSync(`/proc/${p}/cmdline`, 'latin1').startsWith(ROOT + '/bin/') && !/^State:\s+Z/m.test(fs.readFileSync(`/proc/${p}/status`, 'latin1')) } catch { return false } }), 30000)
  }

  async call(method, p, { as = 'admin', json, form, ok = true } = {}) {
    const headers = { 'X-DC-Auth': this.secret, 'X-DC-Remote': '10.77.0.9', 'X-DC-Scheme': 'https', 'X-Forwarded-For': '10.77.0.9' }
    if (as.startsWith('dct_')) headers.Authorization = `Bearer ${as}`
    else Object.assign(headers, { Cookie: `NAS_SID=sid-${as}`, 'X-Requested-With': 'XMLHttpRequest' })
    let body
    if (json !== undefined) { body = JSON.stringify(json); headers['Content-Type'] = 'application/json' }
    if (form) { const f = multipart(form); body = f.body; headers['Content-Type'] = f.type }
    const r = await request({ port: PORT, method, path: API + p, headers, body, timeout: 30000 })
    if (ok && r.status >= 300) throw new Error(`${method} ${p} as ${as}: ${r.status} ${r.text}`)
    return r.json
  }

  // legacy: an application written for Download Station (versions up to 1.4.5
  // answered those) asks once
  legacy() { return request({ port: PORT, method: 'POST', path: '/DownloadCenter/downloadstation/V4/Misc/Env', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: 'sid=sid-admin' }) }

  async add(as, body) { return (await this.call('POST', '/tasks', { as, json: body })).id }
  async addTorrent(as, T, fields = {}) { return (await this.call('POST', '/tasks/torrent', { as, form: [['file', T.bytes, 'x.torrent'], ...Object.entries(fields)] })).id }
  async tasks(as = 'admin') { return (await this.call('GET', '/tasks', { as })).tasks || [] }
  async task(id, as = 'admin') { return (await this.tasks(as)).find(t => t.id === id) }
  // state waits until a task is in one of these states and fn holds
  state(id, states, as = 'admin', fn = () => true) {
    let x
    return until(() => `${id} to be ${states}: ${JSON.stringify(x)}`, async () => { x = await this.task(id, as); return x && states.split(' ').includes(x.state) && fn(x) && x })
  }
}

// The database of a stopped dcd.
function database(fn, file = DATA + '/dc.db') {
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(file)
  try { return fn(db) } finally { db.close() }
}

module.exports = { nas, V1, V2, ROOT, DATA, PORT, QDOWNLOAD, TRACKER, sleep, text, torrent, until, begin, end, world, serve, Package, Peer, database, crypto, execFileSync, spawn, spawnSync }
