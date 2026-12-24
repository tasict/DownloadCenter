// What is refused because there is too much of it, because it is over, or
// because a part of the NAS does not answer; and the tests in the settings.
'use strict';
const fs = require('fs');

exports.run = async (t) => {
  await t.quiet();
  const own = (n) => t.torrents.make({ name: `Set ${n}`, files: [['a.bin', 40000]], announce: 'http://tracker.lan/announce' });
  const magnet = (x) => `magnet:?xt=urn:btih:${x.repeat(40)}`;

  // Magnet links that are looked up: three an account at a time
  const probe = (label, link, o = {}) => t.req(`look up: ${label}`, 'POST', '/tasks/probe', { json: { magnet: link, ...o.more }, ...o });
  for (const x of ['1', '2', '3']) await probe(x, magnet(x));
  await probe('a fourth', magnet('4'));
  await probe('the first again', magnet('1'));
  await probe('a fourth, by alice', magnet('4'), { as: 'alice' });
  await probe('no magnet link', 'http://files.lan/x');
  await probe("alice ends another's", magnet('1'), { as: 'alice', more: { cancel: true } });
  await probe('that one still counts', magnet('5'));
  await probe('ends one', magnet('1'), { more: { cancel: true } });
  await probe('then there is room', magnet('5'));
  await probe('ends what is none', 'x', { more: { cancel: true } });
  for (const x of ['2', '3', '5']) await t.call('POST', '/tasks/probe', { json: { magnet: magnet(x), cancel: true } });

  // Trackers: 200 in one request, 200 a task
  const T = own(1), id = t.norm.bind('torrent', T.infohash);
  await t.addTorrent('alice', T.bytes, { start: 'false' });
  const many = (n, from = 0) => Array.from({ length: n }, (_, i) => `udp://t${from + i}.example.org:80/announce`);
  const trackers = (label, list, o = {}) => t.req(`trackers: ${label}`, 'POST', `/tasks/${id}/trackers`, { as: 'alice', json: { trackers: list, ...o.more }, ...o });
  await trackers('201 at once', many(201));
  await trackers('199', many(199));
  await trackers('the same again', many(199));
  await trackers('one, twice', ['udp://x.example.org:80/announce', ' udp://x.example.org:80/announce ']);
  await trackers('one too many', ['udp://y.example.org:80/announce']);
  await trackers('nothing', []);
  await trackers('no list', undefined);
  for (const [l, a] of Object.entries({ 'on the NAS': 'http://127.0.0.1:18780/announce', 'on the NAS, by its address': 'udp://10.77.0.1:8899', 'by its address in another writing': 'http://0x7f.1/announce', localhost: 'http://localhost/announce', 'another scheme': 'ftp://x.example.org/announce', 'no address': 'x', 'no port': 'udp://x.example.org' })) await trackers(l, [a]);
  await trackers('on the NAS, by an administrator', ['http://10.77.0.1:8899/announce'], { as: 'admin' });
  await trackers('on the NAS, by a tool of the page', ['http://10.77.0.1:8899/a'], { as: 'admin', headers: { 'X-DC-Via': 'webmcp' } });
  await trackers('on the NAS, by a token of an administrator', ['http://10.77.0.1:8899/a'], { as: await t.token('admin', { scopes: ['tasks:control'] }) });
  const P = t.torrents.make({ name: 'Private', files: [['p.bin', 20000]], announce: 'http://tracker.lan/announce', isPrivate: true });
  await t.addTorrent('admin', P.bytes, { start: 'false' });
  await t.req('trackers: a private torrent', 'POST', `/tasks/${t.norm.bind('private', P.infohash)}/trackers`, { json: { trackers: ['udp://x.example.org:80/announce'] } });
  const url = t.norm.bind('url', await t.add('admin', { source: 'http://files.lan/f/10/u.bin', start: false }));
  await t.req('trackers: no torrent', 'POST', `/tasks/${url}/trackers`, { json: { trackers: ['udp://x.example.org:80/announce'] } });

  // The public list, fetched on request
  const FEED = 'tasict.github.io/DownloadCenter/trackers.json';
  const refresh = (label, o) => t.req(`public list: ${label}`, 'POST', '/trackers/public/refresh', { json: {}, ...o });
  // The one built in changes with each version: its size is no matter
  const built = (j) => (j.source === 'builtin' ? { ...j, count: j.count === j.trackers.length && j.count > 5, trackers: j.trackers.every((x) => /^(udp|https?|wss?):\/\//.test(x)) } : j);
  await refresh('not there', { pick: built });
  await t.serve(FEED, { schema: 1, trackers: ['udp://files.example.com:6969/announce', 'http://www.example.com/announce', 'udp://files.example.com:6969/announce', 'http://nas.lan/announce', 'http://10.77.0.2/announce', 'http://nowhere.example.com/announce', 'x'] }, 'application/json');
  await refresh('fetched');
  await t.req('public list: as it is', 'GET', '/trackers/public');
  await t.req('public list: in the settings', 'GET', '/settings', { pick: (j) => j.public_tracker_list });
  await t.serve(FEED, { schema: 2, trackers: ['udp://files.example.com:6969/announce'] }, 'application/json');
  await refresh('another schema: the one before stays');
  await t.serve(FEED, { schema: 1, trackers: ['http://nas.lan/announce'] }, 'application/json');
  await refresh('nothing in it');
  await trackers('of the public list', [], { as: 'admin', json: undefined, body: '{"public":true}' });
  const Q = own(2);
  await t.addTorrent('admin', Q.bytes, { start: 'false' });
  await t.req('trackers: of the public list, to another torrent', 'POST', `/tasks/${t.norm.bind('second', Q.infohash)}/trackers`, { json: { public: true } });
  // A name says nothing about where it leads: that is looked at on connecting
  await t.req('trackers: a name of the NAS, by a token', 'POST', `/tasks/${Q.infohash}/trackers`, { as: await t.token('admin', { scopes: ['tasks:control'] }), json: { trackers: ['http://nas.lan:8899/announce'] } });
  await t.req('trackers: of the public list, again', 'POST', `/tasks/${Q.infohash}/trackers`, { json: { public: true } });
  await t.req('trackers: what the task shows', 'GET', `/tasks/${Q.infohash}`, { pick: (j) => ({ trackers: j.trackers, public_trackers: j.public_trackers, tracker_count: j.task.tracker_count, public_missing: j.task.public_missing }) });

  // Sources that are looked at before they are added
  const check = (label, json, o = {}) => t.req(`check: ${label}`, 'POST', '/tasks/check', { json, ...o });
  await check('nothing', {});
  await check('of a wrong type', { sources: 'x' });
  await check('too many', { sources: Array.from({ length: 201 }, (_, i) => `http://files.lan/f/1/${i}`) }, { pick: (j) => (j.error ? j : j.items.length) });
  await check('there already', { sources: ['http://files.lan/f/10/u.bin', magnet('9'), `magnet:?xt=urn:btih:${T.infohash}`, 'ed2k://x', '', 'http://files.lan/f/10/new.bin'] });
  await check('there already, by alice', { sources: ['http://files.lan/f/10/u.bin', `magnet:?xt=urn:btih:${T.infohash}`] }, { as: 'alice' });

  // Tests that ask the internet
  const port = (label, json) => t.req(`port test: ${label}`, 'POST', '/settings/port-test', { json });
  await port('without consent', { consent: false });
  await port('no answer', { consent: true });
  const from = (await t.call('GET', '/settings')).json.settings.torrent.lt_port_from;
  await t.serve(`ifconfig.co/port/${from}`, { ip: '198.51.100.7', port: from, reachable: true, user_agent: { product: 'x' } }, 'application/json');
  await port('open', { consent: true });
  await t.serve(`ifconfig.co/port/${from}`, { ip: '198.51.100.7', port: from, reachable: false }, 'application/json');
  await port('closed', { consent: true });
  await t.serve(`ifconfig.co/port/${from}`, 'busy', 'text/plain', 503);
  await port('busy', { consent: true });

  // Profile pictures are QTS's
  const png = Buffer.concat([Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'), Buffer.alloc(100, 7)]);
  const face = (label, o) => t.req(`picture: ${label}`, 'GET', '/me/portrait', { as: 'alice', ...o });
  await face('none');
  t.signin.portraits.alice = png;
  await face('a PNG', { bytes: true, length: true });
  t.signin.portraits.alice = Buffer.concat([Buffer.from('ffd8ffe000104a464946', 'hex'), Buffer.alloc(100, 7)]);
  await face('a JPEG', { bytes: true });
  t.signin.portraits.alice = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg">${' '.repeat(100)}</svg>`);
  await face('an SVG');
  t.signin.portraits.alice = png.subarray(0, 63);
  await face('too small');
  t.note('picture: what QTS was asked', [...new Set(t.signin.pictures)].map((x) => x.replace(/sid-\w+/, '<sid>')));
  await t.call('GET', '/me', { as: 'alice' });
  t.signin.mode = 'down';
  await face('QTS does not answer');
  t.signin.mode = 'up';

  // A token that is over
  const old = await t.token('alice', { name: 'old', scopes: ['tasks:read', 'events:read'] });
  await t.db((d) => d.exec("UPDATE tokens SET expires_at = 1700000000 WHERE name = 'old'"));
  await t.req('token: over', 'GET', '/tasks', { as: old });
  await t.req('token: over, before what it may', 'POST', '/tasks', { as: old, json: {} });
  await t.req('token: over, its event stream', 'GET', '/events/stream', { as: old });
  await t.req('token: over, in the list', 'GET', '/tokens', { as: 'alice', pick: (j) => j.tokens.filter((x) => x.name === 'old').map((x) => ({ expires_at: x.expires_at, expired: x.expired, revoked: x.revoked })) });

  // Without the program that downloads addresses
  await t.dcd.stop();
  fs.renameSync(`${t.dcd.root}/bin/dc-dl`, `${t.dcd.root}/dc-dl.away`);
  await t.dcd.start();
  const add = (label, source, o) => t.req(`no dc-dl: ${label}`, 'POST', '/tasks', { json: { source, start: false }, ...o });
  await add('http', 'http://files.lan/f/10/away.bin');
  await add('ftp', 'ftp://files.lan/10/away.bin');
  await add('a magnet link', magnet('8'), { pick: (j) => Object.keys(j) });
  await add('no address at all', 'x');
  await t.req('no dc-dl: several', 'POST', '/tasks', { json: { sources: ['http://files.lan/f/10/a1.bin', 'http://files.lan/f/10/a2.bin'], start: false } });
  await t.req('no dc-dl: what is said about it', 'GET', '/me', { pick: (j) => ({ url_caps: j.url_caps, engines: Object.keys(j.engines) }) });
  await t.req('no dc-dl: a task from before', 'GET', `/tasks/${url}`, { pick: (j) => ({ state: j.task.state, error: j.task.error }) });
};
