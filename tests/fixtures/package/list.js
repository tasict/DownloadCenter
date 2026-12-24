'use strict'
// What is in a .qpkg, without running or unpacking it:
//
//   node tests/fixtures/package/list.js build/DownloadCenter_<ver>_<arch>.qpkg ...
//
// One sorted line per entry: part, type, mode, uid:gid, size, path (and the
// target of a link). The parts: head is the installer script a .qpkg starts
// with, control the tar with QDK's scripts, data what is installed, tail
// what QDK writes after them.
const fs = require('node:fs')
const path = require('node:path')
const zlib = require('node:zlib')

// tar reads the entries of a tar archive (ustar, GNU long names, pax paths).
function tar(b) {
  const out = []
  let long = '', longLink = '', pax = {}
  for (let o = 0; o + 512 <= b.length;) {
    const h = b.subarray(o, o + 512)
    if (h.every(x => x === 0)) break
    const str = (at, n) => { const s = h.subarray(at, at + n); const e = s.indexOf(0); return s.subarray(0, e < 0 ? n : e).toString() }
    const num = (at, n) => h[at] & 0x80 ? Number(h.subarray(at + 1, at + n).reduce((v, x) => v * 256n + BigInt(x), 0n)) : parseInt(str(at, n).trim() || '0', 8)
    const size = num(124, 12)
    const type = String.fromCharCode(h[156] || 48)
    const body = b.subarray(o + 512, o + 512 + size)
    o += 512 + Math.ceil(size / 512) * 512
    if (type === 'L') { long = body.toString().replace(/\0.*$/s, ''); continue }
    if (type === 'K') { longLink = body.toString().replace(/\0.*$/s, ''); continue }
    if (type === 'x') { for (const l of body.toString().split('\n')) { const m = /^\d+ ([^=]+)=(.*)$/.exec(l); if (m) pax[m[1]] = m[2] } continue }
    if (type === 'g') continue
    const prefix = str(257, 6).startsWith('ustar') && str(345, 155)
    out.push({
      type: { 0: 'file', 1: 'hard', 2: 'link', 3: 'char', 4: 'block', 5: 'dir', 6: 'fifo' }[type] || `type ${type}`,
      mode: num(100, 8), uid: num(108, 8), gid: num(116, 8), size, body,
      path: pax.path || long || (prefix ? prefix + '/' : '') + str(0, 100),
      target: pax.linkpath || longLink || str(157, 100),
    })
    long = longLink = ''
    pax = {}
  }
  return out
}

// parts splits a package as its own installer does.
function parts(file) {
  const b = fs.readFileSync(file)
  const text = b.subarray(0, 65536).toString('latin1')
  const number = (re, what) => { const m = re.exec(text); if (!m) throw new Error(`${file}: no ${what}`); return Number(m[1]) }
  const head = number(/^script_len=(\d+)$/m, 'script_len')
  const control = number(/^offset=\$\(\/usr\/bin\/expr \$script_len \+ (\d+)\)$/m, 'length of the control archive')
  const data = number(/^offset=\$\(\/usr\/bin\/expr \$offset \+ (\d+)\)$/m, 'length of the data')
  const at = head + control
  return {
    head: b.subarray(0, head),
    control: tar(b.subarray(head, at)),
    data: tar(zlib.gunzipSync(b.subarray(at, at + data))),
    tail: b.subarray(at + data),
  }
}

function lines(part, entries) {
  return entries.map(e => [part.padEnd(7), e.type.padEnd(4), (e.mode & 0o7777).toString(8).padStart(4, '0'), `${e.uid}:${e.gid}`, String(e.size).padStart(9), e.path + (e.type === 'link' || e.type === 'hard' ? ' -> ' + e.target : '')].join(' '))
    .sort((x, y) => { const p = l => l.split(' ').filter(Boolean).slice(5).join(' '); return p(x) < p(y) ? -1 : p(x) > p(y) ? 1 : 0 })
}

if (require.main === module) {
  const files = process.argv.slice(2)
  if (!files.length) { console.error('usage: node list.js <file.qpkg>...'); process.exit(2) }
  for (const f of files) {
    const p = parts(f)
    console.log(`== ${path.basename(f)}`)
    console.log(`head    ${p.head.length} bytes`)
    const inner = p.control.find(e => e.path.endsWith('control.tar.gz'))
    for (const l of lines('control', p.control.filter(e => e !== inner).concat(tar(zlib.gunzipSync(inner.body))))) console.log(l)
    for (const l of lines('data', p.data)) console.log(l)
    // The number in it is a check sum of the package
    console.log(`tail    ${p.tail.length} bytes: ${p.tail.toString('latin1').replace(/\b\d{10}\b/, '<sum>').trim().replace(/\s+/g, ' ')}`)
  }
}
module.exports = { tar, parts }
