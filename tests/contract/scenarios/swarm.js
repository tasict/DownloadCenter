// Torrents that have somebody to talk to: downloading, delivery, seeding,
// files that are already there, removing. The other client is out in the
// world (lib/peer.js) and gives 200 kB a second, so that every state lasts
// longer than the second between two looks of the queue.
'use strict';
const fs = require('fs');
const { staging, tree } = require('../lib/files');
exports.run = async (t) => {
  await t.quiet();
  const peer = await t.peer(), announce = 'http://tracker.lan:8000/swarm/announce';
  const make = (name, files = [['a.bin', 300000], ['b.bin', 200000], ['sub/c.txt', 100]]) => t.torrents.make({ name, files, piece: 16384, announce });
  const temp = (T, v = t.nas.V1) => staging(v, T);
  // What a client sees of a task until it rests. Waiting for its turn, checking
  // and moving may be over before anybody looks
  const settles = (id, ...more) => t.until(async () => JSON.stringify(await t.task(id)), async () => {
    const x = await t.task(id);
    return ['seeding', ...more].includes(x.state) || (x.state === 'downloading' && Date.now() / 1000 - x.started_at > 10);
  }, 60000);
  const states = async (label, id, end, { as, on = {} } = {}) => {
    const seen = [];
    await t.until(async () => `${label}: ${end}, seen ${seen}: ${JSON.stringify(await t.task(id, as))}`, async () => {
      const x = await t.task(id, as), s = x ? x.state : 'gone';
      if (s === 'moving' && on.moving) { await on.moving(); on.moving = null; }
      if (!['queued', 'checking', 'moving', seen[seen.length - 1]].includes(s)) seen.push(s);
      return s === end;
    }, 60000);
    t.note(`${label}: states`, seen);
  };
  const log = async (id, as) => (await t.call('GET', `/tasks/${id}/log`, { as })).json.log.map((l) => l.msg).reverse();
  // (the rate of a torrent that is complete falls to 0 over most of a minute)
  const moving = ['tracker_status', 'next_announce', 'last_announce', 'status', 'health', 'started_at', 'ratio', 'up_total', 'peers', 'seeds', 'peers_known'];

  // From adding to seeding, and what the event stream says word by word
  const A = make('Pack'), a = t.norm.bind('pack', A.infohash);
  await peer.seed(A, { up: 200000 });
  const live = await t.stream('/events/stream', { as: 'admin' });
  await t.addTorrent('admin', A.bytes);
  await t.until('some data', async () => (await t.task(a)).done > 0);
  await t.req('peers', 'GET', `/tasks/${a}/peers`, { loose: ['progress', 'down_rate', 'client'] });
  await states('pack', a, 'seeding');
  await t.until('its last event', async () => /event: task\.completed/.test(live.text()));
  live.close();
  t.note('pack: the event stream', t.norm.text(live.text()).split('\n'));
  await t.req('pack: detail', 'GET', `/tasks/${a}`, { loose: [...moving, 'down_rate'] });
  await t.req('pack: files', 'GET', `/tasks/${a}/files`);
  t.note('pack: delivered', tree('/share/Download/Pack', A));
  t.note('pack: seeds from', temp(A));
  await t.req('pack: preview', 'GET', `/tasks/${a}/preview?file=1`, { bytes: true, length: true });
  // The world takes it back from the NAS
  await peer.remove(A);
  t.note('pack: seeded to somebody', await peer.fetch(A));
  await t.until('counted', async () => (await t.task(a)).up_total >= 500100);
  // Changing the delivered files does not change what is seeded
  fs.rmSync('/share/Download/Pack/a.bin');
  await t.req('pack: remove with its files', 'DELETE', `/tasks/${a}?delete_files=true`);
  t.note('pack: left', { delivered: tree('/share/Download/Pack', A), staging: temp(A) });
  await peer.remove(A);

  // Files that are at the destination already: all, some, others
  const there = (T, dir, skip = []) => { for (const p of T.parts) if (!skip.includes(p.path)) { const f = `${dir}/${T.name}/${p.path}`; fs.mkdirSync(require('path').dirname(f), { recursive: true }); fs.writeFileSync(f, p.body); } };
  const B = make('Complete'), b = t.norm.bind('complete', B.infohash);
  there(B, '/share/Media');
  await t.addTorrent('admin', B.bytes, { folder: 'Media' });
  await states('complete', b, 'seeding');
  t.note('complete: log', await log(b));
  await t.req('complete: detail', 'GET', `/tasks/${b}`, { loose: moving, pick: (j) => j.task });
  t.note('complete: files', { delivered: tree('/share/Media/Complete', B), staging: temp(B, t.nas.V2) });
  t.note('complete: seeded to somebody', await peer.fetch(B));
  await peer.remove(B);
  await t.req('complete: remove', 'DELETE', `/tasks/${b}`);
  t.note('complete: left', { delivered: tree('/share/Media/Complete', B), staging: temp(B, t.nas.V2) });
  // Removed while it seeded, and wanted back
  await t.req('complete: undo', 'POST', `/tasks/${b}/undo`, { json: {} });
  // (for a moment it says what it did before it was removed)
  await t.sleep(5000);
  await settles(b, 'error');
  await t.req('complete: after undo', 'GET', `/tasks/${b}`, { pick: (j) => ({ state: j.task.state, error: j.task.error, location: j.task.location }) });
  await t.call('DELETE', `/tasks/${b}`);

  const C = make('Partly'), c = t.norm.bind('partly', C.infohash);
  there(C, '/share/Media', ['b.bin']);
  await peer.seed(C, { up: 100000 });
  await t.addTorrent('admin', C.bytes, { folder: 'Media' });
  await states('partly', c, 'seeding');
  t.note('partly: log', await log(c));
  t.note('partly: files', { delivered: tree('/share/Media/Partly', C), staging: temp(C, t.nas.V2) });
  await t.req('partly: detail', 'GET', `/tasks/${c}`, { loose: [...moving, 'down_rate'], pick: (j) => j.task });
  await peer.remove(C);

  const D = make('Changed'), d = t.norm.bind('changed', D.infohash);
  there(D, '/share/Media');
  fs.writeFileSync('/share/Media/Changed/b.bin', Buffer.alloc(200000, 'x'));
  await peer.seed(D, { up: 200000 });
  await t.addTorrent('admin', D.bytes, { folder: 'Media' });
  await states('changed', d, 'seeding', { on: { moving: () => t.req('changed: remove while it is moved', 'DELETE', `/tasks/${d}`) } });
  t.note('changed: log', await log(d));
  t.note('changed: files', { before: tree('/share/Media/Changed', D), delivered: tree('/share/Media/Changed (1)', D) });
  await t.req('changed: detail', 'GET', `/tasks/${d}`, { loose: moving, pick: (j) => ({ name: j.task.name, location: j.task.location }) });
  // Which of the two is shown: the torrent's, or the one that was there before
  await t.req('changed: preview', 'GET', `/tasks/${d}/preview?file=1`, { length: true, about: (x) => (/^x+$/.test(x) ? 'the file that was there' : 'the file of the torrent') });
  await t.req('changed: remove with its files', 'DELETE', `/tasks/${d}?delete_files=true`);
  t.note('changed: left', fs.readdirSync('/share/Media').sort());
  await peer.remove(D);

  // A regular user, a magnet link, some of its files; dcd restarts on the way
  const E = make('Chosen'), e = t.norm.bind('chosen', E.infohash), link = `magnet:?xt=urn:btih:${E.infohash}&dn=Chosen&tr=${encodeURIComponent(announce)}`;
  await peer.seed(E, { up: 100000 });
  const probe = () => t.call('POST', '/tasks/probe', { as: 'alice', json: { magnet: link } });
  await t.until('the file list', async () => (await probe()).json.state === 'ready');
  await t.req('chosen: file list', 'POST', '/tasks/probe', { as: 'alice', json: { magnet: link } });
  await t.req('chosen: add', 'POST', '/tasks', { as: 'alice', json: { source: link, files: [0] } });
  const half = await t.until('some data', async () => { const x = await t.task(e, 'alice'); return x.done > 0 && x; });
  await t.dcd.stop(); await t.dcd.start();
  await t.until('it goes on', async () => { const x = await t.task(e, 'alice'); return x.done >= half.done && x.state === 'downloading'; });
  await states('chosen', e, 'seeding', { as: 'alice' });
  t.note('chosen: files', { delivered: tree('/share/homes/alice/Download/Chosen', E), staging: temp(E) });
  await t.req('chosen: list of files', 'GET', `/tasks/${e}/files`, { as: 'alice' });
  await t.req('chosen: the rest too', 'PATCH', `/tasks/${e}`, { as: 'alice', json: { files: [0, 1, 2] }, pick: (j) => ({ ok: j.ok }) });
  await t.state(e, 'downloading');
  // The other side was left when both were complete, and is only tried again a minute later unless asked for
  await t.req('chosen: find peers', 'POST', `/tasks/${e}/find-peers`, { as: 'alice', json: {} });
  await t.until('everything is there', async () => { const x = await t.task(e, 'alice'); return x.state === 'seeding' && x.done === 500100 && fs.existsSync('/share/homes/alice/Download/Chosen/sub/c.txt'); }, 60000);
  t.note('chosen: files after it', { delivered: tree('/share/homes/alice/Download/Chosen', E), staging: temp(E) });
  t.note('chosen: log', await log(e, 'alice'));
  await peer.remove(E);

  // Files that nobody else may read are taken over too: the engine is root.
  // One that leaves them alone looks for peers, of which there are none
  const P = make('Private files'), p = t.norm.bind('private files', P.infohash);
  there(P, '/share/Media');
  for (const x of ['a.bin', 'b.bin', 'sub/c.txt']) fs.chmodSync(`/share/Media/Private files/${x}`, 0o600);
  await t.addTorrent('admin', P.bytes, { folder: 'Media' });
  await settles(p);
  t.note('private files: files', { delivered: tree('/share/Media/Private files', P), staging: temp(P, t.nas.V2) });
  t.note('private files: log', await log(p));
  await t.call('DELETE', `/tasks/${p}`);

  // The same without asking for the file list first
  const M = make('Magnet', [['film.mkv', 400000], ['film.srt', 50]]), m = t.norm.bind('magnet', M.infohash);
  await t.req('magnet: add', 'POST', '/tasks', { json: { source: `magnet:?xt=urn:btih:${M.infohash}`, name: 'own name', trackers: [announce] } });
  await t.until('the engine to have it', async () => (await t.task(m)).source_health);
  await t.req('magnet: before its file list', 'GET', `/tasks/${m}`, { loose: [...moving, 'metadata_since'] });
  // The daemon learns the file list up to ten seconds after the engine did.
  // Slow enough that this is before the last piece: a download that is over
  // sooner has no main video chosen and says for a while that it has no files
  await peer.seed(M, { up: 16000 });
  await t.req('magnet: trackers', 'POST', `/tasks/${m}/trackers`, { json: { trackers: [announce] } });
  await states('magnet', m, 'seeding');
  t.note('magnet: log', await log(m));
  await t.req('magnet: detail', 'GET', `/tasks/${m}`, { loose: [...moving, 'down_rate'], pick: (j) => j.task });
  await t.req('magnet: files', 'GET', `/tasks/${m}/files`);
  t.note('magnet: delivered', tree('/share/Download/Magnet', M));
  await peer.remove(M);

  // Seeding comes to its end
  await t.call('PUT', '/settings', { json: { torrent: { seed_ratio: 1 } } });
  const F = make('Shared'), f = t.norm.bind('shared', F.infohash), G = make('Gone after'), g = t.norm.bind('gone after', G.infohash);
  for (const [T, id, more] of [[F, f, {}], [G, g, { auto_remove: 'seeded' }]]) {
    await peer.seed(T, { up: 250000 });
    await t.addTorrent('admin', T.bytes, more);
    await t.state(id, 'seeding');
    // What the list says when the seeding ends stays: it may be seconds old
    await t.until('its files are complete', async () => (await t.call('GET', `/tasks/${id}/files`)).json.files.every((x) => x.done === x.size), 30000);
    await peer.remove(T);
    await peer.fetch(T);
    await states(T.name.toLowerCase(), id, more.auto_remove ? 'gone' : 'done');
    t.note(`${T.name.toLowerCase()}: files`, { delivered: tree(`/share/Download/${T.name}`, T), staging: temp(T) });
  }
  await t.req('shared: detail', 'GET', `/tasks/${f}`, { loose: ['started_at', 'ratio', 'up_total', 'peers_known'] });
  // Choosing among the files of a torrent that is finished
  const choose = (label, files) => t.req(`shared: ${label}`, 'PATCH', `/tasks/${f}`, { json: { files }, pick: (j) => (j.error ? j : { ok: j.ok }) });
  await choose('without its last file', [0, 1]);
  await t.req('shared: files after it', 'GET', `/tasks/${f}/files`);
  await choose('with all again', [0, 1, 2]);
  await choose('no file', []);
  t.note('shared: state after it', { state: (await t.task(f)).state });
  await t.req('history', 'GET', '/history', { pick: (j) => j.tasks.map((x) => [x.name, x.state]) });
  await t.req('events', 'GET', '/events', { pick: (j) => j.events.map((x) => [x.type, ...(x.task ? [x.task.name] : []), ...(x.data ? [x.data] : [])]), loose: ['ratio'] });
};
