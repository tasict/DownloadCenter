'use strict'
// Takes the programs and the web files out of a published .qpkg, without
// running it:
//
//   node bundle.js <package> <folder> [<file to leave alone> ...]
//
// The folder gets bin/ (dcd, dc-dl, dc-bt, arch) and shared/ (the rest), the
// layout tests/contract/run.sh takes as well.
const fs = require('node:fs')
const path = require('node:path')
const { parts } = require('../package/list.js')

const [file, out, ...keep] = process.argv.slice(2)
for (const e of parts(file).data) {
  const name = path.normalize(e.path)
  if (e.type !== 'file' || name.startsWith('..')) continue
  const to = path.join(out, name.startsWith('bin/') ? name : 'shared/' + name)
  if (keep.includes(name)) continue
  fs.mkdirSync(path.dirname(to), { recursive: true })
  fs.writeFileSync(to, e.body)
  fs.chmodSync(to, e.mode & 0o777)
}
