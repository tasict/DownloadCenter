// The updater: the list of versions, what may be installed, how a download
// that is not right ends. Nothing here is signed with the project's key, so
// no run gets past the signature.
'use strict';
const fs = require('fs');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const FEED = 'tasict.github.io/DownloadCenter/updates.json', G = 'https://github.com/tasict/DownloadCenter/releases/download', me = t.version.replace(/^\D*/, '');
  const rel = (v, more = {}) => ({ version: v, tag: `v${v}`, date: '2026-12-01', prerelease: false, schema: 6, url: `https://github.com/tasict/DownloadCenter/releases/tag/v${v}`, notes: `Notes of ${v}`, sums_url: `${G}/v${v}/SHA256SUMS`, sig_url: `${G}/v${v}/SHA256SUMS.sig`,
    assets: Object.fromEntries(['x86_64', 'arm_64', 'arm-x41', 'arm-x31'].map((a) => [a, { name: `DownloadCenter_${v}_${a}.qpkg`, url: `${G}/v${v}/DownloadCenter_${v}_${a}.qpkg`, size: 12345678, sha256: '0'.repeat(64) }])), ...more });
  const feed = (releases, more = {}) => t.serve(FEED, { schema: 1, generated: '2026-12-01T00:00:00Z', repo: 'tasict/DownloadCenter', latest: null, latest_prerelease: null, releases, ...more }, 'application/json');
  // A program that is still worked on calls itself a test version; what the others are is compared
  const own = (j) => { for (const r of me.includes('-') && j.releases || []) if (r.version === me && r.prerelease === true) r.prerelease = false; return j; };
  const install = (label, json) => t.req(`install: ${label}`, 'POST', '/update/install', { json, loose: ['elapsed'], pick: own });
  const brief = (j) => (own(j).error ? j : { check_error: j.check_error, latest: j.latest && j.latest.version, available: j.available, releases: j.releases.map((r) => [r.version, r.relation, r.installable, r.prerelease, r.needs_restore, r.backup_at]) });

  await t.req('before a check', 'GET', '/update');
  await install('before a check', { version: '99.0.0' });
  // A list that cannot be had, and what the page shows then
  await t.serve(FEED, 'no', 'text/plain', 500);
  await t.req('check: status 500', 'POST', '/update/check', { json: {} });
  await t.req('after status 500', 'GET', '/update', { pick: brief });
  await feed([rel('99.0.0')], { schema: 2 });
  await t.req('check: another schema', 'POST', '/update/check', { json: {} });
  await t.req('after another schema', 'GET', '/update', { pick: brief });
  await t.serve(FEED, 'no json', 'application/json');
  await t.req('check: no JSON', 'POST', '/update/check', { json: {} });
  await feed([rel('99.2.0-beta1', { prerelease: false }), rel('99.1.0'), rel('99.0.0', { schema: 0 }), rel(me), rel('1.5.0-rc1', { prerelease: true }), rel('1.0.0', { schema: 1 }), rel('0.9.0', { schema: 1, assets: {} }), rel('v98.0.0'), rel('98.0'), rel('../98.0.0')]);
  await t.req('check', 'POST', '/update/check', { json: {}, pick: own });
  await t.serve(FEED, 'no', 'text/plain', 404);
  await t.req('check: gone again', 'POST', '/update/check', { json: {} });
  await t.req('the list from before stays', 'GET', '/update', { pick: brief });

  // Settings
  const set = (label, json, o = {}) => t.req(`settings: ${label}`, 'PUT', '/update/settings', { json, pick: (j) => (j.error ? j : { auto_check: j.auto_check, prerelease: j.prerelease, skip: j.skip, ...brief(j) }), ...o });
  await set('nothing', {});
  await set('with test versions', { prerelease: true });
  await set('skip the newest', { skip: '99.2.0-beta1' });
  await set('skip anything', { skip: 'x', auto_check: false, prerelease: false });
  await set('of a wrong type', { auto_check: 'yes' });
  await set('no JSON', undefined, { body: '{' });

  // What may be installed
  await install('nothing', {});
  await install('no JSON', 'text');
  for (const [l, v] of Object.entries({ 'not in the list': '3.3.3', 'no version': 'x.y', 'an entry without a version number': '98.0', 'no package': '0.9.0', 'the one that runs': me })) await install(l, { version: v });
  await install('older, without a backup', { version: '1.0.0', restore: true });
  fs.mkdirSync(`${t.dcd.data}/backups`, { recursive: true });
  // What a full disk leaves behind
  fs.writeFileSync(`${t.dcd.data}/backups/dc-1.0.0-s1-1600000000.db`, '');
  await t.req('with a backup that is empty', 'GET', '/update', { pick: (j) => j.releases.filter((r) => r.version === '1.0.0') });
  // The smallest file that is a whole database: a header, one page of 512 bytes
  const whole = Buffer.alloc(512);
  whole.write('SQLite format 3\0'); whole.writeUInt16BE(512, 16); whole.writeUInt32BE(1, 28);
  for (const f of ['dc-1.0.0-s2-1700000000.db', 'dc-1.0.0-s1-x.db', 'other.db', 'dc-1.0.0-s1-1600000000.db', 'dc-0.9.1-s1-1500000000.db']) fs.writeFileSync(`${t.dcd.data}/backups/${f}`, whole);
  await t.req('with a backup', 'GET', '/update', { pick: (j) => j.releases.filter((r) => r.version === '1.0.0') });
  await install('older, its database not wanted', { version: '1.0.0' });

  // A run that is held at its first file
  const job = (label) => t.req(label, 'GET', '/update/job', { loose: ['elapsed'] });
  const ends = () => t.until('the job ends', async () => (await t.call('GET', '/update/job')).json.phase === 'failed');
  await job('job: none');
  await t.serve(`${G.slice(8)}/v99.1.0/SHA256SUMS`, `${'0'.repeat(64)}  DownloadCenter_99.1.0_x86_64.qpkg\n`, 'text/plain', 200, { 'X-Hold': '1' });
  await t.serve(`${G.slice(8)}/v99.1.0/SHA256SUMS.sig`, `ed25519 9f3047f204fa2542 ${Buffer.alloc(64).toString('base64')}\n`);
  await install('newer', { version: '99.1.0' });
  await install('a second one', { version: '99.0.0' });
  await job('job: under way');
  await t.asked('the list of files', (x) => /SHA256SUMS$/.test(x.url));
  await t.world('GET', 'release');
  await ends();
  await job('job: a wrong signature');
  await install('files that are not there', { version: '99.0.0' });
  await ends();
  await job('job: no files');
  t.note('nothing was put aside', fs.readdirSync(`${t.dcd.data}/updates`));
  await feed([rel('99.3.0', { sums_url: 'https://www.example.com/s/SHA256SUMS' }), rel('99.4.0', { assets: { x86_64: { name: 'x.qpkg', url: 'https://www.example.com/x.qpkg', size: 1, sha256: '' }, arm_64: { name: 'x.qpkg', url: 'https://www.example.com/x.qpkg', size: 1, sha256: '' } } })]);
  await t.req('check: files from elsewhere', 'POST', '/update/check', { json: {}, pick: brief });
  await install('a package from elsewhere', { version: '99.4.0' });
  await install('a list of files from elsewhere', { version: '99.3.0' });
  await ends();
  await job('job: a list of files from elsewhere');

  // Another list of versions, for tests: it is shown, and may point anywhere
  fs.writeFileSync(`${t.dcd.data}/update_feed`, 'http://files.lan/s/feed.json\nsecond line\n');
  await t.dcd.stop(); await t.dcd.start();
  await t.serve('feed.json', { schema: 1, releases: [rel('99.4.0', { assets: { x86_64: { name: 'x.qpkg', url: 'http://files.lan/x.qpkg', size: 1, sha256: '' }, arm_64: { name: 'x.qpkg', url: 'http://files.lan/x.qpkg', size: 1, sha256: '' } } })] });
  await t.req('another list', 'POST', '/update/check', { json: {} });
};
