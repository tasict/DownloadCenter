// The updater, the usage statistics and the import from the official package.
'use strict';
const fs = require('fs');
const content = require('../lib/torrents').data('partial.bin', 3000000);
exports.bt = false;
exports.prepare = async (t) => {
  // An official installation that was removed, its data left behind
  const { DatabaseSync } = require('node:sqlite');
  const A = t.torrents.make({ name: 'Old', files: [['one.bin', 50000], ['two.bin', 50000]], piece: 16384 });
  fs.mkdirSync(`${t.nas.V1}/.torrent`, { mode: 0o755 });
  fs.chmodSync(`${t.nas.V1}/.torrent`, 0o755);
  fs.writeFileSync(`${t.nas.V1}/.torrent/${A.infohash}.torrent`, A.bytes, { mode: 0o644 });
  const db = new DatabaseSync(`${t.nas.V1}/.torrent/ds.db`);
  db.exec(`CREATE TABLE Task (hash TEXT, type INT, source TEXT, size REAL, state INT, start_time INT, finish_time INT, total_files INT);
    CREATE TABLE UserTask (task_hash TEXT, uid INT, create_time INT, temp TEXT, move TEXT, caller TEXT); CREATE TABLE UserInfo (uid INT, username TEXT);
    CREATE TABLE TaskFile (hash TEXT, no INT, priority INT); CREATE TABLE UserAccount (uid INT, host TEXT, huser TEXT, hpass TEXT, enable INT);
    INSERT INTO UserInfo VALUES (0, 'admin'), (1002, 'alice'), (1099, 'ghost');
    INSERT INTO Task VALUES ('${'1'.repeat(40)}', 2, 'http://files.lan/f/77/official.bin', 77, 2, 1700000000, 0, 1), ('${'2'.repeat(40)}', 2, 'http://files.lan/f/78/finished.bin', 78, 5, 1700000000, 1700000100, 1), ('../../x', 2, 'http://files.lan/x', 1, 2, 0, 0, 1);
    INSERT INTO UserTask VALUES ('${'1'.repeat(40)}', 1002, 1700000000, 'home/Download', '', 'DS'), ('${'2'.repeat(40)}', 0, 1700000000, 'Download', '', 'DS'), ('../../x', 1099, 1, 'Download', '', '');
    INSERT INTO UserAccount VALUES (1002, 'files.lan', 'alice', 'x', 1);`);
  // Most of a file is there already, in the folder the official package
  // downloaded into; another account's file beside it is not its business
  const half = `${t.nas.V1}/Download/@DownloadStationTempFiles/admin/partial.bin.${'4'.repeat(40)}`;
  fs.mkdirSync(half, { recursive: true });
  fs.writeFileSync(`${half}/partial.bin`, content.subarray(0, 2500000));
  db.exec(`INSERT INTO Task VALUES ('${'4'.repeat(40)}', 2, 'http://files.lan/f/3000000/partial.bin', 3000000, 2, 1700000000, 0, 1);
    INSERT INTO UserTask VALUES ('${'4'.repeat(40)}', 0, 1700000001, 'Download', '', 'DS');`);
  db.close();
  fs.chmodSync(`${t.nas.V1}/.torrent/ds.db`, 0o644);
  fs.writeFileSync('/etc/config/ds.conf', '[global]\nschedule_enable = false\ndown_folder = Media\nmove_folder = Download\n[http]\nmax_num = 4\nmax_down_rate = 100\n[bt]\nmax_num = 6\ndht = true\nport_from = 6881\nport_to = 6889\nshare_ratio = 200\n');
  fs.appendFileSync('/etc/config/qpkg.conf', '[DownloadStation]\nName = DownloadStation\nEnable = FALSE\nVersion = 5.9\nInstall_Path = /share/CACHEDEV1_DATA/.qpkg/DownloadStation\n');
};
exports.run = async (t) => {
  const half = `${t.nas.V1}/Download/@DownloadStationTempFiles/admin/partial.bin.${'4'.repeat(40)}`;
  await t.req('import offered', 'GET', '/me', { pick: (j) => ({ import_available: j.import_available }) });
  await t.req('found', 'GET', '/import');
  await t.req('import', 'POST', '/import', { json: { settings: true, unfinished: true, completed: true, accounts: true } });
  await t.req('found after it', 'GET', '/import');
  await t.req('import again', 'POST', '/import', { json: { settings: true, unfinished: true, completed: true, accounts: true } });
  await t.until('imported task is done', async () => { const l = (await t.call('GET', '/tasks')).json.tasks; return l.length && l.every((x) => ['done', 'error', 'paused'].includes(x.state)); }, 30000);
  await t.req('imported tasks', 'GET', '/tasks', { loose: ['started_at', 'active_secs'] });
  await t.req('imported history', 'GET', '/history');
  await t.req('imported settings', 'GET', '/settings', { pick: (j) => ({ http: j.settings.http, bt: j.settings.bt, torrent: j.settings.torrent, temp_dir: j.settings.temp_dir, move_dir: j.settings.move_dir }) });
  await t.req('imported accounts', 'GET', '/accounts', { as: 'alice', pick: (j) => j.accounts, loose: ['id'] });
  t.note('how the half was finished', (await t.world('GET', 'requests')).filter((x) => /partial/.test(x.url)).map((x) => ({ range: x.headers.range, if_range: x.headers['if-range'] })));
  t.note('where the half was', { left: fs.existsSync(half) && fs.readdirSync(half), delivered: fs.existsSync('/share/Download/partial.bin') && fs.statSync('/share/Download/partial.bin').size, same: Buffer.compare(fs.readFileSync('/share/Download/partial.bin'), content) === 0 });
  t.note('official data untouched', fs.readdirSync(`${t.nas.V1}/.torrent`).filter((f) => f.startsWith('ds.db')));

  // Updates
  const rel = (v, more = {}) => ({ version: v, tag: `v${v}`, date: '2026-12-01', prerelease: /-/.test(v), schema: 6, url: `https://github.com/tasict/DownloadCenter/releases/tag/v${v}`, notes: `Notes of ${v}`, sums_url: `https://github.com/tasict/DownloadCenter/releases/download/v${v}/SHA256SUMS`, sig_url: `https://github.com/tasict/DownloadCenter/releases/download/v${v}/SHA256SUMS.sig`,
    assets: Object.fromEntries(['x86_64', 'arm_64', 'arm-x41', 'arm-x31'].map((a) => [a, { name: `DownloadCenter_${v}_${a}.qpkg`, url: `https://github.com/tasict/DownloadCenter/releases/download/v${v}/DownloadCenter_${v}_${a}.qpkg`, size: 12345678, sha256: '0'.repeat(64) }])), ...more });
  await t.req('update before a check', 'GET', '/update', { pick: (j) => Object.keys(j) });
  await t.serve('tasict.github.io/DownloadCenter/updates.json', { schema: 1, generated: '2026-12-01T00:00:00Z', repo: 'tasict/DownloadCenter', latest: '99.1.0', latest_prerelease: '99.2.0-beta1', releases: [rel('99.2.0-beta1'), rel('99.1.0'), rel('99.0.0', { assets: {} }), rel('1.0.0', { schema: 1 }), rel('x.y')] }, 'application/json');
  await t.req('check for updates', 'POST', '/update/check', { json: {} });
  await t.req('update settings', 'PUT', '/update/settings', { json: { auto_check: false, prerelease: true, skip: '99.1.0' }, pick: (j) => ({ auto_check: j.auto_check, prerelease: j.prerelease, skip: j.skip, latest: j.latest && j.latest.version, available: j.available }) });
  for (const [l, v] of Object.entries({ 'a missing version': '3.3.3', 'no package': '99.0.0', nonsense: 'x.y', 'this version': t.version.replace(/^\D*/, '') })) await t.req(`install ${l}`, 'POST', '/update/install', { json: { version: v } });
  await t.serve('github.com/tasict/DownloadCenter/releases/download/v99.1.0/SHA256SUMS', `${'0'.repeat(64)}  DownloadCenter_99.1.0_x86_64.qpkg\n`);
  await t.serve('github.com/tasict/DownloadCenter/releases/download/v99.1.0/SHA256SUMS.sig', 'ed25519 9f3047f204fa2542 AAAA\n');
  await t.req('install with a bad signature', 'POST', '/update/install', { json: { version: '99.1.0' }, pick: (j) => (j.error ? j : Object.keys(j)) });
  await t.until('the job ends', async () => ['failed', 'done', 'idle', ''].includes((await t.call('GET', '/update/job')).json.phase));
  await t.req('the job', 'GET', '/update/job');

  // Statistics
  await t.req('statistics', 'GET', '/analytics');
  await t.req('statistics off', 'PUT', '/analytics', { json: { enabled: false } });
  await t.req('statistics nothing', 'PUT', '/analytics', { json: {} });
  await t.req('counters', 'POST', '/analytics/ui', { as: 'alice', json: { counts: { open: 1, 'x y': 2 } } });
  await t.req('counters garbage', 'POST', '/analytics/ui', { as: 'alice', json: { counts: 5 }, pick: (j) => ({ code: j.error.code }) });
  await t.req('diagnostics', 'GET', '/diagnostics/logs', { bytes: true, before: (r) => { r.raw = Buffer.alloc(0); delete r.headers['content-length']; } });
};
