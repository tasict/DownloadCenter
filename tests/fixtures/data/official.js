'use strict'
// What the official Download Station leaves on a volume, as far as the
// import reads it: ds.db, the .torrent files, the temporary folders and
// ds.conf. Written from the import's own code, not copied from a NAS.
const fs = require('node:fs')
const path = require('node:path')
const { V1, text, torrent, database } = require('./env')

const HTTP = 'http://files.lan/s/'
const T0 = 1764547200 // 2025-12-01 00:00 UTC

// torrents of the official installation
const torrents = () => ({
  half: torrent('official-half', [['a.txt', 60000], ['b.txt', 60000], ['sub/c.txt', 60000]]),
  fresh: torrent('official-fresh', [['a.txt', 40000]]),
  picked: torrent('official-picked', [['a.txt', 40000], ['b.txt', 40000], ['c.txt', 40000]]),
  seeding: torrent('official-seeding', [['a.txt', 40000], ['b.txt', 40000]]),
  ended: torrent('official-ended', [['a.txt', 20000]]),
  lost: torrent('official-lost', [['a.txt', 20000]]),
  magnet: torrent('official-magnet', [['a.txt', 20000]]),
})
const served = { 'official-part.bin': 2600000, 'official-new.bin': 70000, 'official-thunder.bin': 30000 }

const write = (f, b, mode = 0o644, own) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, b, { mode }); fs.chmodSync(f, mode); if (own) fs.chownSync(f, ...own) }
const hash = n => n.toString(16).padStart(2, '0').repeat(20)

// only: the names of the tasks to make (all when left out)
function make(only) {
  const T = torrents(), dir = V1 + '/.torrent', temp = V1 + '/Download/@DownloadStationTempFiles'
  const user = { admin: 0, alice: 1002, ghost: 1099 }
  // name, hash, owner, type (0 torrent, 1 FTP, 2 HTTP, 3 QQDL, 4 Thunder), source, size, state (5 finished, 100 seeding), temp, move
  const rows = [
    ['half', T.half.infohash.toUpperCase(), 'admin', 0, 'official-half.torrent', 180000, 2, 'Download', ''],
    ['fresh', T.fresh.infohash, 'alice', 0, 'official-fresh.torrent', 40000, 3, 'home/Download', ''],
    ['picked', T.picked.infohash, 'admin', 0, 'official-picked.torrent', 120000, 0, 'Download', 'Media'],
    ['seeding', T.seeding.infohash, 'admin', 0, 'official-seeding.torrent', 80000, 100, 'Download', 'Web'],
    ['ended', T.ended.infohash, 'admin', 0, 'official-ended.torrent', 20000, 5, 'Download', ''],
    ['lost', T.lost.infohash, 'admin', 0, 'official-lost.torrent', 20000, 2, 'Download', ''],
    ['magnet', T.magnet.infohash, 'admin', 0, `magnet:?xt=urn:btih:${T.magnet.infohash}&dn=official-magnet&tr=http%3A%2F%2Ftracker.lan%3A8000%2Fswarm%2Fannounce`, 0, 2, 'Download', ''],
    ['part', hash(0x21), 'admin', 2, HTTP + 'official-part.bin', 2600000, 2, 'Download', ''],
    ['new', hash(0x22), 'alice', 2, HTTP + 'official-new.bin', 70000, 0, 'home/Download', ''],
    ['done', hash(0x23), 'admin', 2, HTTP + 'official-done.bin', 5000, 5, 'Download', 'Media'],
    ['thunder', hash(0x24), 'admin', 4, 'thunder://' + Buffer.from(`AA${HTTP}official-thunder.bin?t=1ZZ`).toString('base64'), 30000, 2, 'Download', ''],
    ['ghost', hash(0x25), 'ghost', 2, HTTP + 'official-ghost.bin', 1, 2, 'Download', ''],
    ['odd', '../../x', 'admin', 0, 'odd.torrent', 1, 2, 'Download', ''],
    ['unknown', hash(0x26), 'admin', 9, 'x', 1, 2, 'Download', ''],
  ].filter(r => !only || only.includes(r[0]))
  fs.mkdirSync(dir, { recursive: true })
  fs.chmodSync(dir, 0o755)
  database(db => {
    db.exec(`CREATE TABLE Task (hash TEXT, type INT, source TEXT, size REAL, state INT, start_time INT, finish_time INT, total_files INT);
      CREATE TABLE UserTask (task_hash TEXT, uid INT, create_time INT, temp TEXT, move TEXT, caller TEXT);
      CREATE TABLE UserInfo (uid INT, username TEXT);
      CREATE TABLE TaskFile (hash TEXT, no INT, priority INT);
      CREATE TABLE UserAccount (uid INT, host TEXT, huser TEXT, hpass TEXT, enable INT)`)
    for (const [n, id] of Object.entries(user)) db.prepare('INSERT INTO UserInfo VALUES (?, ?)').run(id, n)
    rows.forEach(([name, h, owner, type, source, size, state, tmp, move], i) => {
      const t = T[name]
      db.prepare('INSERT INTO Task VALUES (?, ?, ?, ?, ?, ?, ?, ?)').run(h, type, source, size, state, T0 + 60 * i, state === 5 ? T0 + 3600 : 0, t ? t.parts.length : 1)
      db.prepare('INSERT INTO UserTask VALUES (?, ?, ?, ?, ?, ?)').run(h, user[owner], T0 + 60 * i, tmp, move, 'DS')
      // The first file is not wanted
      if (t) t.parts.forEach((f, no) => db.prepare('INSERT INTO TaskFile VALUES (?, ?, ?)').run(h, no, name === 'picked' && no === 0 ? 0 : 1))
    })
    db.prepare('INSERT INTO UserAccount VALUES (?, ?, ?, ?, ?)').run(1002, 'files.lan', 'alice', 'secret', 1)
    db.prepare('INSERT INTO UserAccount VALUES (?, ?, ?, ?, ?)').run(0, 'www.example.com', 'admin', '', 0)
    db.prepare('INSERT INTO UserAccount VALUES (?, ?, ?, ?, ?)').run(1099, 'files.lan', 'ghost', 'x', 1)
  }, dir + '/ds.db')
  fs.chmodSync(dir + '/ds.db', 0o644)
  const has = n => rows.some(r => r[0] === n)
  for (const n of Object.keys(T)) if (has(n) && n !== 'lost' && n !== 'magnet') write(`${dir}/${T[n].infohash}.torrent`, T[n].bytes)
  // Not a resume file the engine can read: it has to do without
  if (has('half')) write(`${dir}/${T.half.infohash}.fastresume`, 'd4:junk4:junke')
  // The temporary folders: <share>/@DownloadStationTempFiles/<user>/<name>.<hash>
  if (has('half')) {
    const d = `${temp}/admin/official-half.torrent.${T.half.infohash}/official-half`
    write(d + '/a.txt', T.half.parts[0].body)
    write(d + '/b.txt', T.half.parts[1].body.subarray(0, 20000))
  }
  if (has('picked')) write(`${temp}/admin/official-picked.torrent.${T.picked.infohash}/official-picked/b.txt`, T.picked.parts[1].body)
  if (has('part')) write(`${temp}/admin/official-part.bin.${hash(0x21)}/official-part.bin`, text('official-part.bin', 2600000).subarray(0, 1500000))
  if (has('seeding')) for (const f of T.seeding.parts) write(`${V1}/Web/official-seeding/${f.path}`, f.body, 0o664)
  if (has('ended')) write(`${V1}/Download/official-ended/a.txt`, T.ended.parts[0].body, 0o664)
  if (has('done')) write('/share/CACHEDEV2_DATA/Media/official-done.bin', text('official-done.bin', 5000), 0o664)
  write('/etc/config/ds.conf', `[global]
schedule_enable = false
schedule0 = ${'1'.repeat(24)}
schedule1 = ${'1'.repeat(8)}${'2'.repeat(8)}${'1'.repeat(8)}
down_folder = Media
move_folder = Download
[http]
max_num = 4
max_down_rate = 2000
[ftp]
max_num = 2
[bt]
max_num = 6
max_up_rate = 300
dht = false
lsd = false
encrypt = false
upnp_forward = false
share_ratio = 200
share_time = 0
port_from = 27405
port_to = 27409
proxy_type = 0
`)
}

module.exports = { make, torrents, served }
