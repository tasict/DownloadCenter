// Torrent search: sources, jobs, results, plugins.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  const hex = (c) => c.repeat(40);
  await t.serve('archlinux.org/releng/releases/json/', { releases: [
    { version: '2026.12.01', available: true, release_date: '2026-12-01', magnet_uri: `magnet:?xt=urn:btih:${hex('1')}&dn=arch&tr=http%3A%2F%2F127.0.0.1%2Fannounce&tr=udp%3A%2F%2Ftracker.example.org%3A1337`, torrent: { file_length: 1300000000, info_hash: hex('1') } },
    { version: '2020.01.01', available: false, release_date: '2020-01-01', magnet_uri: 'magnet:?x', torrent: { file_length: 1, info_hash: hex('2') } }] }, 'application/json');
  await t.req('sources', 'GET', '/search/sources');
  await t.req('sources of alice', 'GET', '/search/sources', { as: 'alice' });
  await t.req('plugins', 'GET', '/search/plugins');
  const T = t.torrents.make({ name: 'found.bin', files: [['', 1000]], piece: 16384 });
  await t.serve('www.example.com/found.torrent', T.bytes, 'application/x-bittorrent');
  await t.serve('www.example.com/html.torrent', '<html>', 'text/html');
  await t.serve('www.example.com/search', { list: [
    { name: 'First \u0007 <b>result</b>', hash: hex('a').toUpperCase(), bytes: '1048576', seeds: 5, leech: '2', when: 1764547200, link: 'http://www.example.com/x' },
    { name: 'By torrent', url: 'https://www.example.com/found.torrent', bytes: 1000, when: '2026-01-02T03:04:05Z' },
    { name: 'Broken torrent', url: 'https://www.example.com/html.torrent' },
    { name: 'On the NAS', url: 'http://10.77.0.1:8899/in.torrent' }, { name: 'nothing to download' }, { hash: hex('b') }] }, 'application/json');
  const P = { schema: 1, id: 'example', name: 'Example', version: '2', type: 'json', request: { url: 'https://www.example.com/search?q={query}&n={limit}', headers: { 'X-Key': '{setting:key}' } }, settings: [{ id: 'key', label: 'Key', secret: true, required: true }], test_query: 'x',
    response: { items: 'list', fields: { title: 'name', infohash: 'hash', size: 'bytes', seeders: 'seeds', leechers: 'leech', date: 'when', page: 'link', torrent: 'url' } } };
  const J = JSON.stringify(P);
  const post = (label, p, json, o = {}) => t.req(label, 'POST', `/search/plugins${p}`, { json, loose: ['ms'], ...o });
  await post('inspect', '/inspect', { json: J });
  await post('inspect garbage', '/inspect', { json: '{' }, { pick: (j) => ({ code: j.error.code }) });
  await post('inspect nothing', '/inspect', {});
  for (const [l, c] of Object.entries({ type: { type: 'x' }, http: { request: { url: 'http://www.example.com/{query}' } }, id: { id: 'A B' }, fields: { response: { items: 'x', fields: {} } }, 'on the NAS': { request: { url: 'https://127.0.0.1/{query}' } }, unknown: { nonsense: 1 } })) await post(`inspect bad ${l}`, '/inspect', { json: JSON.stringify({ ...P, ...c }) });
  await post('test', '/test', { json: J, settings: { key: 'k1' } });
  await post('test without the key', '/test', { json: J });
  await post('install', '', { json: J });
  await post('install again', '', { json: J });
  await post('replace', '', { json: J, replace: true, settings: { key: 'k1' } });
  await post('replace a built-in', '', { json: J.replace('"example"', '"archlinux"'), replace: true });
  await post('inspect again', '/inspect', { json: J });
  await post('install by address without a check', '', { url: 'https://www.example.com/p.json' });
  await t.serve('www.example.com/p.json', J.replace('"example"', '"byaddress"'), 'application/json');
  const seen = await post('inspect an address', '/inspect', { url: 'https://www.example.com/p.json' });
  await post('install another file', '', { url: 'https://www.example.com/p.json', sha256: '0'.repeat(64) });
  await post('install the checked file', '', { url: 'https://www.example.com/p.json', sha256: seen.json.sha256 });
  await post('dlm', '/inspect', { file: Buffer.from('x').toString('base64'), filename: 'x.dlm' });
  const put = (label, id, json) => t.req(label, 'PUT', `/search/plugins/${id}`, { json });
  await put('switch on', 'example', { enabled: true, audience: 'all' });
  await put('a wrong audience', 'example', { audience: 'x' });
  await put('a missing source', 'nothing', { enabled: true });
  await put('switch off a built-in', 'kiwix', { enabled: false });
  await t.req('export', 'GET', '/search/plugins/example');
  await t.req('test installed', 'POST', '/search/plugins/example/test', { json: {}, loose: ['ms'] });
  await t.req('verify without an account', 'POST', '/search/plugins/example/verify', { json: {} });

  await t.world('GET', 'requests');
  const go = async (label, json, as = 'admin') => {
    const r = await t.req(`search ${label}`, 'POST', '/search', { as, json, loose: ['id'] });
    if (r.status !== 202) return null;
    await t.until(`search ${label}`, async () => (await t.call('GET', `/search/${r.json.id}`, { as })).json.done, 40000);
    t.norm.bind(`search ${label}`, r.json.id);
    await t.req(`results ${label}`, 'GET', `/search/${r.json.id}`, { as, loose: ['ref', 'ms'] });
    return r.json.id;
  };
  const id = await go('example', { q: ' two   words ', sources: ['example'] });
  t.note('what the source was asked', (await t.world('GET', 'requests')).map((x) => ({ host: x.host, url: x.url, headers: x.headers })));
  await go('a local catalogue', { q: 'ARCH 2026', sources: ['archlinux'] }, 'alice');
  await go('one letter', { q: 'x' });
  await go('a category', { q: 'result', category: 'video', sources: ['example', 'archlinux'] });
  for (const [l, j] of Object.entries({ nothing: {}, 'a missing source': { q: 'result', sources: ['nothing'] }, 'a bad category': { q: 'result', category: 'y' }, 'a long text': { q: 'x'.repeat(500) } })) await go(l, j);
  const res = (await t.call('GET', `/search/${id}`)).json.results;
  for (const x of res.filter((y) => y.ref)) await t.req(`torrent of ${x.title}`, 'GET', `/search/${id}/torrent/${x.ref}`);
  await t.req('torrent of nothing', 'GET', `/search/${id}/torrent/none`);
  await t.req("alice reads admin's search", 'GET', `/search/${id}`, { as: 'alice' });
  await t.req('cancel', 'DELETE', `/search/${id}`);
  await t.req('after cancelling', 'GET', `/search/${id}`, { loose: ['ref'] });
  await t.serve('files.lan/api', `<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>Tor &amp; znab</title><size>2048</size><pubDate>Fri, 02 Jan 2026 03:04:05 +0000</pubDate><torznab:attr name="infohash" value="${hex('c')}"/><torznab:attr name="seeders" value="3"/><torznab:attr name="peers" value="7"/></item></channel></rss>`, 'application/rss+xml');
  await post('torznab', '', { torznab: { name: 'My Server!', url: 'http://files.lan/api', apikey: 'k' } });
  await post('torznab on the NAS', '/test', { torznab: { name: 'x', url: 'http://10.77.0.1:8899/api', apikey: 'k' } });
  await post('torznab with the key in the address', '/test', { torznab: { name: 'x', url: 'http://files.lan/api?apikey=k', apikey: 'k' } });
  await go('torznab', { q: 'znab', sources: ['my-server'] });
  await t.req('sources of alice after', 'GET', '/search/sources', { as: 'alice' });
  await t.req('delete', 'DELETE', '/search/plugins/example');
  await t.req('delete a built-in', 'DELETE', '/search/plugins/kiwix');
};
