'use strict'
// Runs in the container of run.sh. Every step runs the service script once
// and prints: the command, what it printed, its exit code, the programs it
// called in order, and the files that changed.
const fs = require('node:fs')
const path = require('node:path')
const { spawn, spawnSync, execFileSync } = require('node:child_process')

const root = '/share/CACHEDEV1_DATA/.qpkg/DownloadCenter'
const data = root + '/data'
const script = root + '/DownloadCenter.sh'
const conf = '/etc/default_config/apache/extra/apache-downloadcenter.conf'
const crontab = '/etc/config/crontab'
const qpkg = '/etc/config/qpkg.conf'
const icons = '/home/httpd/RSS/images'
const secret = '00112233445566778899aabbccddeeff'
const CALLS = '/run/calls'

function write(file, text, mode = 0o644) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, text)
  fs.chmodSync(file, mode)
}
const read = f => { try { return fs.readFileSync(f, 'utf8') } catch { return '' } }

// The programs of QTS, each noting how it was called. getcfg is not noted:
// how often the script asks is its own business.
function tools() {
  write('/etc/passwd', 'admin:x:0:0:administrator:/share/homes/admin:/bin/sh\nother:x:1002:100::/:/bin/sh\n')
  write('/etc/group', 'administrators:x:0:admin\neveryone:x:100:\n')
  write('/sbin/getcfg', `#!/bin/sh
s=$1 k=$2; shift 2; d= f= up=
while [ $# -gt 0 ]; do case "$1" in -d) d=$2; shift ;; -f) f=$2; shift ;; -u) up=1 ;; esac; shift; done
v=$(awk -v s="[$s]" -v k="$k" '$0==s{on=1;next} /^\\[/{on=0} on && index($0, k " = ")==1{print substr($0, length(k)+4); exit}' "$f")
[ -n "$v" ] || v=$d
[ -n "$up" ] && v=$(echo "$v" | tr a-z A-Z)
echo "$v"
`, 0o755)
  write('/sbin/setcfg', `#!/bin/sh
echo "setcfg $*" >> ${CALLS}
awk -v s="[$1]" -v k="$2" -v v="$3" '/^\\[/{on=($0==s)} on && index($0, k " = ")==1{print k " = " v; next} {print}' "$5" > "$5.new" && cat "$5.new" > "$5"; rm -f "$5.new"
`, 0o755)
  write('/sbin/log_tool', `#!/bin/sh\necho "log_tool $*" >> ${CALLS}\n`, 0o755)
  for (const [f, how] of [['/usr/local/apache/bin/apache_proxy', 'apache_proxy'], ['/usr/local/apache/bin/apache_proxys', 'apache_proxys'], ['/etc/init.d/crond.sh', 'crond.sh'], ['/usr/bin/crontab', 'crontab']]) {
    fs.rmSync(f, { force: true })
    write(f, `#!/bin/sh\necho "${how} $*" >> ${CALLS}\n`, 0o755)
  }
  // Whether dcd answers: /run/health has the exit code
  write('/sbin/curl', `#!/bin/sh\necho "curl $*" >> ${CALLS}\nexit $(cat /run/health 2>/dev/null || echo 0)\n`, 0o755)
  // Four times as fast, so that the waits of up to 90 s can be seen
  fs.rmSync('/bin/sleep', { force: true })
  write('/bin/sleep', `#!/bin/sh\necho "sleep $*" >> ${CALLS}\nexec busybox sleep 0.25\n`, 0o755)
}

// The stand-in for dcd; /run/dcd-mode says how it behaves.
const dcd = `#!/bin/sh
mode=$(cat /run/dcd-mode 2>/dev/null)
echo "dcd $* (umask $(umask), stdin $(readlink /proc/self/fd/0))" >> ${CALLS}
case "$mode" in
exits) echo "first line"; echo "another copy of dcd is running"; exit 3 ;;
esac
say() { echo $$ > "$1.new" && mv "$1.new" "$1"; } # whole or not at all: the script may be reading it
say ${data}/run/dcd.pid
[ "$mode" = never-ready ] || say ${data}/run/ready
echo "serving"
trap 'echo stopping; exit 0' TERM
[ "$mode" = hangs ] && trap '' TERM
while :; do busybox sleep 0.05; done
`

const running = () => fs.readdirSync('/proc').filter(p => /^\d+$/.test(p) && /bin\/dcd\0/.test(read(`/proc/${p}/cmdline`)) && !/^State:\s+Z/m.test(read(`/proc/${p}/status`))).map(Number)
const wait = ms => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms)
function note() {
  for (const p of running()) pids.add(p)
  for (const f of ['dcd.pid', 'ready']) if (/^\d+\n$/.test(read(`${data}/run/${f}`))) pids.add(Number(read(`${data}/run/${f}`)))
}
function killAll() {
  note()
  for (const p of running()) try { process.kill(p, 'SIGKILL') } catch { /* gone */ }
  for (let i = 0; i < 100 && running().length; i++) wait(20)
}

// A new installation, as the installer leaves it: with owners and modes the
// script has to put right.
function fresh({ enabled = 'TRUE', installed = root } = {}) {
  killAll()
  fs.rmSync(root, { recursive: true, force: true })
  fs.rmSync(path.dirname(conf), { recursive: true, force: true })
  fs.mkdirSync(path.dirname(conf), { recursive: true })
  fs.rmSync('/run/dcd-mode', { force: true })
  fs.rmSync('/run/health', { force: true })
  write(qpkg, `[Other]\nWeb_Port = 5\n[DownloadCenter]\nName = DownloadCenter\nEnable = ${enabled}\nWeb_Port = 0\n${installed ? `Install_Path = ${installed}\n` : ''}`)
  write(crontab, '# before\n0 3 * * * /sbin/other\n')
  write(script, read('/DownloadCenter.sh'), 0o755)
  write(root + '/bin/dcd', dcd, 0o644)
  write(root + '/bin/dc-dl', 'x', 0o644)
  write(root + '/bin/dc-bt', 'x', 0o775)
  write(root + '/web/index.html', 'x', 0o664)
  write(root + '/web/js/app.js', 'x', 0o666)
  write(root + '/certs/cacert.pem', 'x', 0o664)
  fs.chownSync(root + '/web/js/app.js', 1002, 100)
  for (const s of ['', '_80', '_gray']) write(`${root}/.qpkg_icon${s}.gif`, 'icon' + s)
  fs.rmSync(icons, { recursive: true, force: true })
  fs.mkdirSync(icons, { recursive: true })
  write('/etc/apache-sys-proxy.conf', '')
  write('/etc/apache-sys-proxy-ssl.conf', '')
  write(data + '/proxy_auth', secret + '\n', 0o600)
  fs.chmodSync(data, 0o755)
}

// What the files are now; the text of the small ones that matter.
const shown = [conf, crontab, qpkg, data + '/http_port', data + '/proxy_auth', data + '/run/watchdog', data + '/run/silent', data + '/run/dcd.pid', data + '/run/ready', data + '/logs/dcd.log', data + '/logs/watchdog.log']
function state() {
  const out = new Map()
  const walk = p => {
    if (!fs.existsSync(p)) return
    const st = fs.lstatSync(p)
    const line = `${st.isDirectory() ? 'dir ' : st.isSymbolicLink() ? 'link' : 'file'} ${(st.mode & 0o7777).toString(8).padStart(4, '0')} ${st.uid}:${st.gid}`
    out.set(p, { line, text: st.isFile() ? read(p) : '', time: st.isFile() ? st.mtimeMs : 0 })
    if (st.isDirectory()) for (const n of fs.readdirSync(p).sort()) walk(path.join(p, n))
  }
  for (const p of [path.dirname(conf), '/etc/config', icons, root]) walk(p)
  return out
}
const now = Date.now()
const tidy = s => s.replace(/\b20\d\d-\d\d-\d\d \d\d:\d\d:\d\d\b/g, '<date>').replace(new RegExp(`\\b(${[...pids].join('|') || 'none'})\\b`, 'g'), '<pid>')
  .replace(/\b\d{10}\b/g, t => Math.abs(t * 1000 - now) < 36e5 ? '<now>' : t)
  .replace(/^\s*<pid> .*bin\/dcd.*$/gm, '<ps line of dcd>')
const pids = new Set()
function print(before, after) {
  for (const p of [...new Set([...before.keys(), ...after.keys()])].sort()) {
    const a = before.get(p), b = after.get(p)
    if (!b) { console.log(`- ${p}`); continue }
    if (a && a.line === b.line && a.text === b.text) {
      if (a.time !== b.time) console.log(`  ${p}: written again, the same`)
      continue
    }
    console.log(`${a ? 'M' : '+'} ${b.line} ${p}${a && a.line !== b.line ? ` (was ${a.line.replace(/^\w+ +/, '')})` : ''}`)
    if (shown.includes(p) && (!a || a.text !== b.text)) for (const l of tidy(b.text).replace(/\n$/, '').split('\n')) console.log(`      | ${l}`)
  }
}

let n = 0
// Sleeps in a row are counted, not listed; the calls of a dcd that is still
// starting may come between them, so they are listed after the script's own.
function calls() {
  const out = []
  const all = read(CALLS).split('\n').filter(Boolean)
  const starts = all.filter(l => l.startsWith('dcd '))
  for (const l of all.filter(l => !l.startsWith('dcd '))) {
    const last = out[out.length - 1]
    if (last && last[0] === l) last[1]++
    else out.push([l, 1])
  }
  // How long dcd takes to start or stop depends on the machine; that the
  // script gives up after so many times does not
  return out.map(([l, k]) => /^sleep/.test(l) && k < 10 ? `${l}  (fewer than 10 times)` : k > 1 ? `${l}  (${k} times)` : l).concat(starts)
}
function step(title, args) {
  console.log(`\n## ${++n} ${title}\n$ DownloadCenter.sh ${args}`)
  fs.writeFileSync(CALLS, '')
  const before = state()
  note()
  // As cron and App Center may do it
  const r = spawnSync('/bin/sh', ['-c', `umask 0; ${script} ${args}`], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] })
  wait(150) // a new dcd says it is there
  note()
  const after = state()
  for (const l of tidy(r.stdout + r.stderr).split('\n').filter(Boolean)) console.log(`  ${l}`)
  console.log(`exit ${r.status}`)
  for (const l of calls()) console.log(`> ${tidy(l)}`)
  print(before, after)
  console.log(`dcd running: ${running().length}`)
}
// Another run of the script that has the lock; up to 1.5 that was a folder.
const link = data + '/run/svc.pid', folder = data + '/run/svc.lock'
function hold() {
  const other = spawn('/bin/sh', ['-c', 'while :; do busybox sleep 0.1; done', script], { stdio: 'ignore' })
  pids.add(other.pid)
  fs.mkdirSync(folder, { recursive: true })
  fs.symlinkSync(String(other.pid), link)
  return other
}
function release(other) {
  other.kill('SIGKILL')
  fs.rmSync(folder, { recursive: true, force: true })
  fs.rmSync(link, { force: true })
}
function quiet(args) { spawnSync('/bin/sh', [script, args], { stdio: 'ignore' }); wait(150) }

tools()
console.log('# What the service script does. Lines: > a program it called, + a new file, M a changed one, - one it removed, | its text.')

fresh({ installed: '' })
step('not in qpkg.conf', 'start')
fresh({ installed: '/share/CACHEDEV1_DATA/.qpkg/Gone' })
step('its folder is gone', 'start')
fresh({ enabled: 'FALSE' })
step('disabled', 'start')
step('disabled: the watchdog', 'watchdog')
step('disabled: stop', 'stop')

fresh()
step('the first start', 'start')
step('a second start', 'start')
step('status', 'status')
step('the watchdog finds everything as it should be', 'watchdog')
fs.rmSync(data + '/run/dcd.pid')
step('the watchdog: the pid file is gone', 'watchdog')
fs.rmSync(conf)
step('the watchdog: the Apache configuration is gone', 'watchdog')
fs.chmodSync(conf, 0o666)
step('stop', 'stop')
step('stop, not running', 'stop')
step('status, not running', 'status')

fresh()
quiet('start')
killAll()
step('the watchdog: dcd has ended', 'watchdog')
killAll()
step('the watchdog: ended again within the hour', 'watchdog')
killAll()
write(data + '/run/watchdog', '1000000 4\n', 0o600)
step('the watchdog: ended again after more than an hour', 'watchdog')
killAll()
write(data + '/run/watchdog', 'x y\n', 0o600)
write('/run/dcd-mode', 'exits\n')
step('the watchdog: dcd does not start', 'watchdog')
let other = hold()
step('the watchdog: a start or stop is under way', 'watchdog')
execFileSync('touch', ['-h', '-d', '2020-01-01 00:00:00', link, folder])
fs.rmSync('/run/dcd-mode')
step('the watchdog: a start or stop has been under way for years', 'watchdog')
release(other)
killAll()
fs.rmSync(data + '/run/watchdog')
fs.symlinkSync('4194305', link)
step('the watchdog: a lock left behind', 'watchdog')

// Many at once, all of which find the lock of one that is gone
fresh()
quiet('start')
for (let i = 1; i <= 10; i++) {
  killAll()
  fs.rmSync(data + '/run/watchdog', { force: true })
  fs.symlinkSync('4194305', link)
  fs.writeFileSync(CALLS, '')
  spawnSync('/bin/sh', ['-c', `for i in 1 2 3 4 5 6 7 8 9 10 11 12; do ${script} watchdog & done; wait`], { stdio: 'ignore' })
  const starts = read(CALLS).split('\n').filter(l => l.startsWith('dcd ')).length
  if (starts !== 1 || fs.existsSync(link)) console.log(`\n${starts} times dcd in round ${i}, the lock ${fs.existsSync(link) ? 'stays' : 'is gone'}`)
}
console.log(`\n## ${++n} twelve watchdogs at once and a lock left behind, ten times\ndcd running: ${running().length}`)

fresh()
quiet('start')
for (const [row, ago] of [[2, 60], [3, 60], [3, 120], [6, 600], [6, 900], [9, 3600]]) {
  killAll()
  const time = Math.floor(Date.now() / 1000)
  write(data + '/run/watchdog', `${time - 1800} 7 ${row} ${time - ago}\n`, 0o600)
  step(`the watchdog: dcd has ended, ${row} restarts in a row, the last ${ago} seconds ago`, 'watchdog')
}
fresh()
quiet('start')
write('/run/health', '28\n')
step('the watchdog: dcd does not answer', 'watchdog')
write('/run/health', '0\n')
step('the watchdog: it answers again', 'watchdog')
write('/run/health', '22\n')
quiet('watchdog')
quiet('watchdog')
step('the watchdog: dcd says for the third time that something is wrong', 'watchdog')
write('/run/health', '127\n')
step('the watchdog: nothing to ask dcd with', 'watchdog')
write('/run/health', '7\n')
fs.rmSync(data + '/run/ready')
step('the watchdog: dcd is still starting', 'watchdog')

fresh()
write('/run/dcd-mode', 'exits\n')
step('start: dcd ends at once', 'start')
fresh()
write('/run/dcd-mode', 'never-ready\n')
step('start: dcd takes long', 'start')
fresh()
fs.rmSync(root + '/bin/dcd')
step('start without dcd', 'start')
fresh()
other = hold()
step('start: another start or stop is under way', 'start')
release(other)
quiet('start')
other = hold()
step('stop: another start or stop is under way', 'stop')
release(other)
fresh()
write('/run/dcd-mode', 'hangs\n')
quiet('start')
step('stop: dcd does not end', 'stop')

fresh()
write(data + '/http_port', '18790\n')
step('start on another port', 'start')
step('restart', 'restart')
for (const [what, text] of [['too short', 'abc\n'], ['not hexadecimal', 'z'.repeat(32) + '\n'], ['missing', null]]) {
  fresh()
  write(data + '/http_port', 'x\n')
  if (text === null) fs.rmSync(data + '/proxy_auth')
  else write(data + '/proxy_auth', text)
  quiet('start')
  const key = read(data + '/proxy_auth')
  console.log(`\n## ${++n} proxy_auth is ${what}, http_port is not a number\nproxy_auth: ${/^[0-9a-f]{32}\n$/.test(key) ? 'a new one, 32 hexadecimal digits' : JSON.stringify(key)}, ${(fs.statSync(data + '/proxy_auth').mode & 0o777).toString(8)}; in the Apache configuration: ${read(conf).includes(`X-DC-Auth "${key.trim()}"`)}; http_port: ${read(data + '/http_port').trim()}`)
}

fresh()
fs.rmSync('/etc/apache-sys-proxy.conf')
fs.rmSync(icons, { recursive: true })
fs.rmSync(root + '/bin/dc-bt')
fs.rmSync(root + '/certs', { recursive: true })
fs.symlinkSync('/etc', root + '/certs')
step('start: no web server without TLS, no RSS images, no dc-bt, certs is a link', 'start')
step('no such command', 'reload')
step('no command', '')
killAll()
