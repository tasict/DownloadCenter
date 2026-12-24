// Torrents and magnet links, without any peer.
'use strict';
exports.run = async (t) => {
  const T = t.torrents, tasks = {};
  await t.quiet();
  const A = T.make({ name: 'Album', files: [['a/one.mp3', 40000], ['a/two.mp3', 70000], ['cover.jpg', 5000], ['notes é.txt', 100]], piece: 16384, announce: 'http://tracker.lan:8000/announce', comment: 'a comment' });
  const B = T.make({ name: 'single.iso', files: [['', 90000]], piece: 16384, isPrivate: true, tiers: [['http://tracker.lan:8000/announce'], ['udp://tracker.lan:9/announce', 'http://127.0.0.1:8000/announce']] });
  const C = T.make({ name: 'seeded.bin', files: [['', 200000]], piece: 16384, webseeds: ['http://files.lan:8000/s/seeded.bin'] });
  await t.serve('seeded.bin', C.parts[0].body);
  await t.serve('album.torrent', A.bytes, 'application/x-bittorrent');
  const up = (label, bytes, fields = {}, o = {}) => t.req(`upload ${label}`, 'POST', '/tasks/torrent', { form: [['file', bytes, 'x.torrent'], ...Object.entries(fields)], ...o });
  let r = await up('album', A.bytes, { start: 'false' });
  tasks.album = t.norm.bind('album', r.json.id);
  t.note('its id is the infohash', { same: r.json.id === A.infohash });
  await t.until('album known', async () => (await t.task(tasks.album)).files_total === 4);
  const calm = ['tracker_status', 'next_announce', 'last_announce', 'status', 'health'];
  await t.sleep(2500);
  await t.req('album detail', 'GET', `/tasks/${tasks.album}`, { loose: calm });
  await t.req('album files', 'GET', `/tasks/${tasks.album}/files`);
  await t.req('album peers', 'GET', `/tasks/${tasks.album}/peers`);
  await t.req('album folder', 'GET', `/tasks/${tasks.album}/folder`);
  await t.req('album preview-info', 'GET', `/tasks/${tasks.album}/preview-info`);
  await t.req('album torrent', 'GET', `/tasks/${tasks.album}/torrent`, { bytes: true, length: true });
  await t.req('album by alice', 'GET', `/tasks/${tasks.album}/torrent`, { as: 'alice' });
  await up('album again', A.bytes);
  await up('album by alice', A.bytes, {}, { as: 'alice' });
  await up('single with options', B.bytes, { start: '0', folder: 'Media', move_to: 'Download', auto_remove: 'seeded' });
  tasks.single = t.norm.bind('single', B.infohash);
  await t.until('single known', async () => (await t.task(tasks.single)).files_total === 1);
  await t.sleep(1500);
  await t.req('single detail', 'GET', `/tasks/${tasks.single}`, { loose: calm });
  await up('garbage', Buffer.from('not a torrent'));
  await up('empty', Buffer.alloc(0));
  await up('17 MiB', Buffer.alloc(17 << 20, 'd'));
  await t.req('upload over 32 MiB', 'POST', '/tasks/torrent', { form: [['file', Buffer.alloc(32 << 20), 'x.torrent']] });
  await t.req('upload with a field of 5 MiB', 'POST', '/tasks/torrent', { form: [['note', 'n'.repeat(5 << 20)], ['file', A.bytes, 'a.torrent']] });
  await t.req('upload two', 'POST', '/tasks/torrent', { form: [['file[]', A.bytes, 'a.torrent'], ['file[]', Buffer.from('x'), 'b.torrent']] });
  await t.req('upload without a file', 'POST', '/tasks/torrent', { form: [['folder', 'Download']] });
  await t.req('upload as a missing token scope', 'POST', '/tasks/torrent', { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['http'] }), form: [['file', A.bytes, 'a.torrent']] });

  const pf = (label, files) => t.req(`files ${label}`, 'PATCH', `/tasks/${tasks.album}`, { json: { files }, pick: (j) => (j.error ? j : { ok: j.ok }) }).then(() => t.sleep(300)).then(() => t.req(`files after ${label}`, 'GET', `/tasks/${tasks.album}/files`, { pick: (j) => j.files.map((f) => f.priority) }));
  await pf('as list', [0, 2]); await pf('as object', { 0: 7, 1: 0, 3: 4 }); await pf('none', []); await pf('out of range', [99]); await pf('bad priority', { 0: 9 }); await pf('all', [0, 1, 2, 3]);
  const patch = (label, json) => t.req(`patch ${label}`, 'PATCH', `/tasks/${tasks.album}`, { json, pick: (j) => (j.error ? j : { ok: j.ok, sequential: j.task.sequential, max_upload: j.task.max_upload, max_download: j.task.max_download }) });
  await patch('sequential', { sequential: true }); await patch('limits', { max_download: 10, max_upload: 20 });
  for (const [l, l2] of Object.entries({ one: ['http://tracker.lan:8000/other'], 'the same': ['http://tracker.lan:8000/other'], bad: ['nonsense'], none: [], 'on the NAS': ['http://127.0.0.1/announce'] })) await t.req(`trackers ${l}`, 'POST', `/tasks/${tasks.album}/trackers`, { json: { trackers: l2 } });
  await t.req('trackers of a private torrent', 'POST', `/tasks/${tasks.single}/trackers`, { json: { trackers: ['http://tracker.lan:8000/other'] } });

  // A magnet link: the probe, the task
  const M = `magnet:?xt=urn:btih:${'a'.repeat(40)}&dn=Some%20Name&tr=http%3A%2F%2Ftracker.lan%3A8000%2Fannounce`;
  await t.req('probe', 'POST', '/tasks/probe', { json: { magnet: M } });
  await t.req('probe by alice', 'POST', '/tasks/probe', { as: 'alice', json: { magnet: M } });
  await t.req('probe a task that exists', 'POST', '/tasks/probe', { json: { magnet: `magnet:?xt=urn:btih:${A.infohash}` } });
  await t.req('probe with a file list, in the task form', 'POST', '/tasks/probe', { json: { source: M } });
  await t.req('probe cancel', 'POST', '/tasks/probe', { json: { magnet: M, cancel: true } });
  r = await t.req('add magnet', 'POST', '/tasks', { json: { source: M, start: false } });
  // Shown as fetching the file list until the queue has looked at it
  await t.state(r.json.id, 'paused');
  // and judged once the engine has said something about it
  await t.until('its sources are judged', async () => (await t.task(r.json.id)).source_health);
  await t.req('magnet detail', 'GET', `/tasks/${r.json.id}`, { loose: calm });
  for (const [l, m] of Object.entries({ 'base32': 'magnet:?xt=urn:btih:' + 'A'.repeat(32), 'v2 only': 'magnet:?xt=urn:btmh:1220' + 'b'.repeat(64), 'no hash': 'magnet:?dn=x', 'upper case': `MAGNET:?XT=URN:BTIH:${'C'.repeat(40)}` })) await t.req(`add magnet ${l}`, 'POST', '/tasks', { json: { source: m, start: false } });
  await t.req('check', 'POST', '/tasks/check', { json: { sources: [M, `magnet:?xt=urn:btih:${A.infohash}`, 'http://files.lan/f/1/x', 'nonsense', 'http://files.lan:8000/s/album.torrent'] } });
  await t.req('check by alice', 'POST', '/tasks/check', { as: 'alice', json: { sources: [`magnet:?xt=urn:btih:${A.infohash}`] } });

  // A .torrent behind an address, and one with a web seed that completes
  await t.call('DELETE', `/tasks/${tasks.album}`);
  await t.req('add a .torrent address', 'POST', '/tasks', { json: { source: 'http://files.lan:8000/s/album.torrent', start: false } });
  await up('web seed', C.bytes, { start: 'true' });
  const c = t.norm.bind('seeded', C.infohash);
  await t.until('web seed done', async () => ['seeding', 'done'].includes((await t.task(c)).state), 60000);
  // Over within a second: whether it was ever seen running is chance
  const moving = [...calm, 'started_at', 'active_secs', 'down_rate', 'ratio', 'up_total', 'peers', 'seeds', 'bitfield'];
  await t.req('web seed detail', 'GET', `/tasks/${c}`, { loose: moving, pick: (j) => { delete j.log; return j; } });
  await t.req('web seed files', 'GET', `/tasks/${c}/files`);
  await t.req('web seed range', 'GET', `/tasks/${c}/preview?file=0`, { headers: { Range: 'bytes=100-199' }, length: true });
  t.note('its file', { uid: require('fs').statSync('/share/Download/seeded.bin').uid, size: require('fs').statSync('/share/Download/seeded.bin').size });
  await t.req('remove a seeding torrent', 'DELETE', `/tasks/${c}`);
  t.note('its file stays', require('fs').existsSync('/share/Download/seeded.bin'));
  await t.req('history', 'GET', '/history', { pick: (j) => j.tasks.map((x) => [x.name, x.state]) });
  await t.req('counts', 'GET', '/tasks?limit=1', { pick: (j) => j.counts });
  // What the engines are and what trackers and peers are told
  await t.req('the engines', 'GET', '/settings', { pick: (j) => ({ engine_versions: j.engine_versions, engines: j.engines, health: j.health, bt_identity: j.bt_identity }) });
};
