// An installed package under test: its files at the place QTS puts them, its
// daemon started the way the service script does.
'use strict';
const fs = require('fs'), path = require('path'), { spawn } = require('child_process');
const { request } = require('./client');
const { V1 } = require('./nas');

const ROOT = `${V1}/.qpkg/DownloadCenter`;

class Dcd {
  // bundle: a folder with bin/ (dcd, dc-dl, dc-bt, arch) and shared/
  constructor(bundle, port) { this.bundle = bundle; this.port = port; this.root = ROOT; this.data = `${ROOT}/data`; }

  install(ca, engines = { bt: true }) {
    this.bt = engines.bt;
    fs.rmSync(this.root, { recursive: true, force: true });
    fs.mkdirSync(`${this.root}/bin`, { recursive: true });
    for (const f of ['arch', 'dcd', 'dc-dl', ...(engines.bt ? ['dc-bt'] : [])]) {
      fs.copyFileSync(`${this.bundle}/bin/${f}`, `${this.root}/bin/${f}`);
      fs.chmodSync(`${this.root}/bin/${f}`, 0o755);
    }
    fs.symlinkSync(`${this.bundle}/shared/web`, `${this.root}/web`);
    fs.mkdirSync(`${this.root}/certs`);
    // The test authority counts as one of the package's own
    fs.writeFileSync(`${this.root}/certs/cacert.pem`, fs.readFileSync(`${this.bundle}/shared/certs/cacert.pem`, 'utf8') + '\n' + fs.readFileSync(ca, 'utf8'));
  }

  // use puts another build's programs and files in place, as an update does.
  use(bundle) {
    for (const f of fs.readdirSync(`${this.root}/bin`)) {
      fs.rmSync(`${this.root}/bin/${f}`);
      fs.copyFileSync(`${bundle}/bin/${f}`, `${this.root}/bin/${f}`);
      fs.chmodSync(`${this.root}/bin/${f}`, 0o755);
    }
    fs.rmSync(`${this.root}/web`);
    fs.symlinkSync(`${bundle}/shared/web`, `${this.root}/web`);
  }

  // kill ends dcd the hard way; the engines it started go on.
  async kill() {
    const done = new Promise((ok) => this.proc.once('exit', ok));
    this.proc.kill('SIGKILL');
    await done;
    this.proc = null;
  }

  // start tries again when the lock of the dcd before is still held: a program
  // that one was just starting keeps it for a moment.
  async start() {
    for (let n = 1; ; n++) {
      try { await this.launch(); return; } catch (e) {
        if (n === 5 || !/^dcd ended \(3\)/.test(e.message)) throw e;
        await new Promise((ok) => setTimeout(ok, 300));
      }
    }
  }

  async launch() {
    fs.mkdirSync(`${this.data}/logs`, { recursive: true, mode: 0o700 });
    const log = fs.openSync(`${this.data}/logs/dcd.log`, 'a', 0o600);
    this.proc = spawn(`${this.root}/bin/dcd`, ['serve', '-root', this.root, '-port', String(this.port)], { stdio: ['ignore', log, log], cwd: this.root, env: { PATH: '/usr/sbin:/usr/bin:/sbin:/bin' } });
    fs.closeSync(log);
    let gone = null;
    this.proc.on('exit', (code, sig) => { gone = `dcd ended (${sig || code})`; });
    for (let i = 0; i < 300; i++) {
      if (gone) throw new Error(`${gone}\n${this.log().slice(-2000)}`);
      try {
        const r = await request({ port: this.port, path: '/DownloadCenter/healthz', timeout: 2000 });
        if (r.status === 200) break;
      } catch { /* not yet */ }
      await new Promise((ok) => setTimeout(ok, 50));
    }
    this.secret = fs.readFileSync(`${this.data}/proxy_auth`, 'utf8').trim();
  }

  async stop() {
    if (!this.proc || this.proc.exitCode !== null || this.proc.signalCode) return;
    const done = new Promise((ok) => this.proc.once('exit', ok));
    this.proc.kill('SIGTERM');
    const t = setTimeout(() => { this.killed = true; this.proc.kill('SIGKILL'); }, 40000);
    await done;
    clearTimeout(t);
    this.proc = null;
  }

  log() { try { return fs.readFileSync(`${this.data}/logs/dcd.log`, 'utf8'); } catch { return ''; } }
}

module.exports = { Dcd, ROOT };
