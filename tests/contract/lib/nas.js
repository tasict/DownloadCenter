// A small QTS: accounts, shared folders on two volumes, the command line
// tools and the sign-in program Download Center asks. Everything lives in
// the container.
'use strict';
const fs = require('fs'), http = require('http'), path = require('path'), querystring = require('querystring'), { execFileSync, spawn } = require('child_process');

const V1 = '/share/CACHEDEV1_DATA', V2 = '/share/CACHEDEV2_DATA';
const STATE = '/run/qts';
const ACCOUNTS = [ // name, uid, groups, home, may use Download Center
  { name: 'admin', uid: 0, admin: true, home: true },
  { name: 'carol', uid: 1001, admin: true, home: true },
  { name: 'alice', uid: 1002, home: true, granted: true },
  { name: 'bob', uid: 1003, home: false, granted: true },
  { name: 'mallory', uid: 1004, home: true },
];
const SHARES = { Public: V1, Download: V1, Media: V2, Web: V1 };

const APPRIV = `#!/bin/sh
# appriv: the application privileges, one file of rows (name:id:type:1) per
# application. Exit codes and output as on a NAS; there nobody writes to them
# but QTS and the package
D=${STATE}/priv; mkdir -p "$D"
echo "appriv $*" >> ${STATE}/calls
op=$1; shift
name=; app=; typ=1; mode=0
case "$op" in --get_app|--register_app|--unregister_app) app=$1; shift ;; esac
while [ $# -gt 0 ]; do
	case "$1" in
	-n) name=$2; shift ;;
	--app_name) app=$2; shift ;;
	--is_group) typ=2; shift ;;
	--list_type) typ=$2; shift ;;
	--list_mode) mode=$2; shift ;;
	esac
	shift
done
id() { if [ "$typ" = 2 ]; then f=/etc/group; else f=/etc/passwd; fi; awk -F: -v n="$name" '$1==n{print $3}' $f; }
group() { awk -F: -v g="$1" -v n="$name" '$1==g && index("," $4 ",", "," n ","){f=1} END{exit !f}' /etc/group; }
case "$op" in
--get_app) [ -e "$D/$app" ] || exit 255; printf 'app_name = %s\\nlocal = 1\\ndomain = 1\\n' "$app" ;;
--register_app) : >> "$D/$app" ;;
--unregister_app) rm -f "$D/$app" ;;
-A) row="$name:$(id):$typ:1"; grep -qxF "$row" "$D/$app" || echo "$row" >> "$D/$app" ;;
-D) sed -i "/^$name:[0-9]*:$typ:1$/d" "$D/$app" ;;
-C) if grep -q "^$name:[0-9]*:1:1$" "$D/$app"; then ok=1; else ok=0; for g in $(sed -n 's/^\\(.*\\):[0-9]*:2:1$/\\1/p' "$D/$app"); do group "$g" && ok=1; done; fi
	[ $ok = 1 ] || { echo "Permission Deny"; exit 254; }; echo "Permission Allow" ;;
-l) n=$(grep -c "^.*:[0-9]*:$typ:1$" "$D/$app" 2>/dev/null); n=\${n:-0}; echo "count = $n/$n"; [ "$n" = 0 ] || { echo name:id:type:privilege; grep "^.*:[0-9]*:$typ:1$" "$D/$app"; } ;;
esac
exit 0
`;
const GETCFG = `#!/bin/sh
# getcfg SECTION KEY [-d default] [-f file]: 250 when there is no such key,
# with the default printed all the same
s=$1; k=$2; shift 2; d=; f=/etc/config/uLinux.conf; has=
while [ $# -gt 0 ]; do case "$1" in -d) d=$2; has=1; shift ;; -f) f=$2; shift ;; esac; shift; done
if v=$(awk -v s="[$s]" -v k="$k" '$0==s{on=1;next} /^\\[/{on=0} on{i=index($0,"="); a=substr($0,1,i-1); gsub(/^ +| +$/,"",a); if(a==k){v=substr($0,i+1); gsub(/^ +| +$/,"",v); print v; f=1; exit}} END{exit !f}' "$f" 2>/dev/null); then echo "$v"; exit 0; fi
[ -z "$has" ] || echo "$d"
exit 250
`;
const SETCFG = `#!/bin/sh
# setcfg SECTION KEY VALUE [-f file], for a key that is there
s=$1; k=$2; v=$3; f=/etc/config/uLinux.conf; [ "$4" = -f ] && f=$5
awk -v s="[$s]" -v k="$k" -v v="$v" '/^\\[/{on=($0==s)} on && index($0, k " =")==1{print k " = " v; next} {print}' "$f" > "$f.new" && cat "$f.new" > "$f"; rm -f "$f.new"
`;
const SERVICE = `#!/bin/sh
# qpkg_service stop|disable NAME: runs the package's own script
echo "qpkg_service $*" >> ${STATE}/calls
c=/etc/config/qpkg.conf
case "$1" in
stop) sh=$(/sbin/getcfg "$2" Shell -f $c) && "$sh" stop ;;
disable) /sbin/setcfg "$2" Enable FALSE -f $c ;;
esac
exit 0
`;
const LOG_TOOL = `#!/bin/sh
for a do printf '%s\\n' "$a"; done | awk 'BEGIN{ORS=""} {print (NR>1?"\\t":"") $0} END{print "\\n"}' >> ${STATE}/log_tool
`;

function tool(name, body) { fs.writeFileSync(name, body, { mode: 0o755 }); }

// install writes the parts that stay the same for every scenario.
function install() {
  fs.mkdirSync('/etc/config', { recursive: true });
  fs.mkdirSync(STATE, { recursive: true });
  const group = ['administrators:x:0:' + ACCOUNTS.filter((a) => a.admin).map((a) => a.name).join(','), 'everyone:x:100:', 'guest:x:65534:'];
  fs.writeFileSync('/etc/group', group.join('\n') + '\n');
  // Administrators but the built-in one are in "everyone" first, like all others
  fs.writeFileSync('/etc/passwd', ACCOUNTS.map((a) => `${a.name}:x:${a.uid}:${a.uid ? 100 : 0}:Linux User,,,:/share/homes/${a.name}:/bin/sh`)
    .concat('httpdusr:x:99:0:Apache httpd user:/tmp:/bin/sh', 'guest:x:65534:65534:guest:/tmp:/bin/sh').join('\n') + '\n');
  tool('/sbin/appriv', APPRIV); tool('/sbin/getcfg', GETCFG); tool('/sbin/setcfg', SETCFG); tool('/sbin/qpkg_service', SERVICE); tool('/sbin/log_tool', LOG_TOOL);
  for (const v of [V1, V2]) fs.chmodSync(v, 0o777);
  fs.writeFileSync('/etc/localtime', zone());
  configure();
}

// zone is a time zone file for UTC+8: QTS sets the zone with one, not with TZ.
function zone() {
  const part = () => {
    const head = Buffer.alloc(44), type = Buffer.alloc(6);
    head.write('TZif2'); head.writeUInt32BE(1, 36); head.writeUInt32BE(4, 40); // one zone, four letters of names
    type.writeInt32BE(8 * 3600);
    return Buffer.concat([head, type, Buffer.from('CST\0')]);
  };
  return Buffer.concat([part(), part(), Buffer.from('\nCST-8\n')]);
}

// configure writes the configuration files as they are before a scenario.
function configure() {
  fs.writeFileSync('/etc/config/uLinux.conf', '[System]\nModel = TS-TEST\nVersion = 5.2.10\n[Stunnel]\nPort = 58443\n');
  fs.writeFileSync('/etc/config/qpkg.conf', `[DownloadCenter]\nName = DownloadCenter\nDisplay_Name = Download Center\nShell = ${V1}/.qpkg/DownloadCenter/DownloadCenter.sh\nInstall_Path = ${V1}/.qpkg/DownloadCenter\nWebUI = /DownloadCenter/\nWeb_Port = -1\nStatus = complete\nEnable = TRUE\n`);
  fs.writeFileSync('/etc/config/smb.conf', '[global]\nworkgroup = NAS\nserver string = NAS Server\n' + Object.entries(SHARES)
    .map(([n, v]) => share(n, `${v}/${n}`)).join('') + share('homes', `${V1}/homes`) + '[home]\ncomment = Home\npath = %H\nbrowsable = yes\n');
  for (const f of ['ds.conf']) fs.rmSync(`/etc/config/${f}`, { force: true });
}
const share = (n, p) => `[${n}]\ncomment = ${n}\npath = ${p}\nbrowsable = yes\noplocks = yes\nread list =\nwrite list = @"administrators"\n`;

const mounts = [], programs = [];

// reset empties the shared folders, forgets the privileges and what a
// scenario added to the configuration.
function reset() {
  for (const m of mounts.splice(0)) execFileSync('umount', [m]);
  for (const p of programs.splice(0)) p.kill('SIGKILL');
  configure();
  for (const v of [V1, V2]) {
    for (const n of fs.readdirSync(v)) if (n !== '.qpkg') fs.rmSync(path.join(v, n), { recursive: true, force: true });
  }
  for (const n of fs.readdirSync('/share')) if (fs.lstatSync(`/share/${n}`).isSymbolicLink()) fs.unlinkSync(`/share/${n}`);
  Object.entries(SHARES).forEach(([n, v]) => folder(n, v));
  folder('homes', V1);
  // Everybody may write into a home folder as far as its mode goes: who gets
  // there is up to the file services
  for (const a of ACCOUNTS.filter((x) => x.home)) {
    fs.mkdirSync(`${V1}/homes/${a.name}`);
    fs.chmodSync(`${V1}/homes/${a.name}`, 0o777);
    fs.chownSync(`${V1}/homes/${a.name}`, a.uid, a.uid ? 100 : 0);
  }
  fs.rmSync(STATE, { recursive: true, force: true });
  fs.mkdirSync(`${STATE}/priv`, { recursive: true });
  // Registered as the package leaves it: the administrators and who was granted
  fs.writeFileSync(`${STATE}/priv/DownloadCenter`, ['administrators:0:2:1', ...ACCOUNTS.filter((a) => a.granted).map((a) => `${a.name}:${a.uid}:1:1`)].join('\n') + '\n');
}
function folder(n, v) {
  fs.mkdirSync(`${v}/${n}`);
  fs.chmodSync(`${v}/${n}`, 0o777);
  fs.symlinkSync(`${path.basename(v)}/${n}`, `/share/${n}`);
}

// addShare makes one more shared folder; readOnly: on a volume of its own
// that is mounted read-only, as QTS leaves one it found damaged. Before dcd
// starts: it reads the list every 30 seconds.
function addShare(name, { readOnly = false } = {}) {
  folder(name, V2);
  fs.appendFileSync('/etc/config/smb.conf', share(name, `${V2}/${name}`));
  if (readOnly) { execFileSync('mount', ['-t', 'tmpfs', '-o', 'ro,mode=777', 'tmpfs', `${V2}/${name}`]); mounts.push(`${V2}/${name}`); }
}

// official puts the official Download Station into the list of packages.
// running starts something with the name of its daemon; stoppable: its
// service script ends that, and returns when it is gone.
function official({ enabled = true, running = false, stoppable = true } = {}) {
  const script = '/etc/init.d/dsd.sh';
  fs.mkdirSync('/etc/init.d', { recursive: true });
  fs.rmSync(script, { force: true });
  if (stoppable) tool(script, `#!/bin/sh\necho "dsd.sh $*" >> ${STATE}/calls\n[ "$1" = stop ] || exit 0\np=$(cat ${STATE}/dsd.pid)\nkill $p\nwhile kill -0 $p 2>/dev/null; do sleep 0.1; done\n`);
  const conf = fs.readFileSync('/etc/config/qpkg.conf', 'utf8').replace(/\[DownloadStation\]\n[^[]*/, '');
  fs.writeFileSync('/etc/config/qpkg.conf', `${conf}[DownloadStation]\nName = DownloadStation\nVersion = 5.9\n${stoppable ? `Shell = ${script}\n` : ''}Install_Path = ${V1}/.qpkg/DownloadStation\nEnable = ${enabled ? 'TRUE' : 'FALSE'}\n`);
  if (!running) return;
  const p = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1e8)'], { argv0: '/usr/sbin/dsd', stdio: 'ignore' });
  programs.push(p);
  fs.writeFileSync(`${STATE}/dsd.pid`, String(p.pid));
}

// grant changes who may use Download Center.
function grant(user, on) {
  const f = `${STATE}/priv/DownloadCenter`, row = `${user}:${ACCOUNTS.find((a) => a.name === user).uid}:1:1`;
  const rows = fs.readFileSync(f, 'utf8').split('\n').filter((l) => l && l !== row);
  if (on) rows.push(row);
  fs.writeFileSync(f, rows.join('\n') + '\n');
}

function calls(name) {
  try { return fs.readFileSync(`${STATE}/${name}`, 'utf8').split('\n').filter(Boolean); } catch { return []; }
}

// authLogin.cgi. The session id of an account is "sid-<name>"; mode "down"
// refuses connections, "busy" answers a page without a verdict. userConfig.cgi
// hands out profile pictures (portraits: account -> Buffer).
class SignIn {
  constructor() { this.mode = 'up'; this.revoked = new Set(); this.asked = []; this.portraits = {}; this.pictures = []; }
  start() {
    this.server = http.createServer((req, res) => {
      let b = '';
      req.on('data', (c) => { b += c; }).on('end', () => {
        if (this.mode === 'down') { req.socket.destroy(); return; }
        if (req.url.startsWith('/cgi-bin/userConfig.cgi?')) {
          const u = new URL(req.url, 'http://x').searchParams, who = /^sid-([a-z]+)/.exec(u.get('sid') || '');
          this.pictures.push(`${req.method} ${req.url}`);
          res.end(u.get('func') === 'outputBgImgTh' && who ? this.portraits[who[1]] : undefined);
          return;
        }
        const q = querystring.parse(b);
        this.asked.push({ url: req.url, sid: q.sid, forwarded: req.headers['x-forwarded-for'] || '', agent: req.headers['user-agent'] || '' });
        if (this.mode === 'busy') { res.end('<html><body>Please wait</body></html>'); return; }
        const m = /^sid-([a-z]+)/.exec(q.sid || ''), a = m && !this.revoked.has(q.sid) && ACCOUNTS.find((x) => x.name === m[1]);
        res.setHeader('Content-Type', 'text/xml');
        res.end('<?xml version="1.0" encoding="UTF-8" ?>\n<QDocRoot version="1.0">\n' + (a
          ? `<doQuick><![CDATA[]]></doQuick><is_booting><![CDATA[0]]></is_booting><authPassed><![CDATA[1]]></authPassed><authSid><![CDATA[${q.sid}]]></authSid>` +
            `<isAdmin><![CDATA[${a.admin ? 1 : 0}]]></isAdmin><username><![CDATA[${a.name}]]></username><groupname><![CDATA[everyone]]></groupname>`
          : '<authPassed><![CDATA[0]]></authPassed>') + '\n</QDocRoot>');
      });
    });
    return new Promise((ok) => { this.server.listen(58080, '127.0.0.1', ok); });
  }
  stop() { this.server.close(); this.server.closeAllConnections(); }
}

module.exports = { V1, V2, STATE, ACCOUNTS, SHARES, install, reset, addShare, official, grant, calls, SignIn };
