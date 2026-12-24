// Search sources as they are written, installed, replaced and answered:
// the plugin format with the documents' own example, what a new definition
// keeps, plugins from other NAS makers (never run: there is no PHP here),
// failures, several sources at once.
'use strict';
const crypto = require('crypto'), fs = require('fs'), zlib = require('zlib');
const { tar } = require('../lib/archives');
exports.bt = false;

const INFO = { type: 'search', name: 'Example module', displayname: 'Example', description: 'What it does', version: 1.5, site: 'https://www.example.com/', module: 'search.php', class: 'ExampleSearch', accountsupport: 'yes' };
const dlm = (info, files = [['search.php', '<?php']]) => zlib.gzipSync(tar([...(info ? [['INFO', typeof info === 'string' ? info : JSON.stringify(info)]] : []), ...files]));
const key = crypto.generateKeyPairSync('rsa', { modulusLength: 1024 }), spki = key.publicKey.export({ type: 'spki', format: 'der' });
const META = { name: 'example_addon', author: 'Someone', website: 'https://www.example.com/addon', class: 'Example\\Search', addon: 'addon.php', version: 101, hosts: ['www.example.com', 'files.example.com'], interface: ['ISearch'], description: { ENG: 'An add-on', TCH: '附加元件' } };
// An add-on is a tar and the signature of its SHA-1 by the key in it
const addon = (meta, files = [['addon.php', '<?php']]) => {
  const body = tar([['addon.json', JSON.stringify(meta)], ...files, ['addon.key', key.publicKey.export({ type: 'spki', format: 'pem' })]]);
  return Buffer.concat([body, crypto.privateEncrypt({ key: key.privateKey, padding: crypto.constants.RSA_PKCS1_PADDING }, Buffer.from(`${crypto.createHash('sha1').update(body).digest('hex')}\n`))]);
};
const sha256 = (b) => crypto.createHash('sha256').update(b).digest('hex');

// Two such plugins that were installed while the NAS could run them
exports.prepare = async (t) => {
  const code = (id, c, more) => {
    fs.mkdirSync(`${t.dcd.data}/search/code/${id}`, { recursive: true, mode: 0o700 });
    fs.writeFileSync(`${t.dcd.data}/search/code/${id}/${c.entry}`, '<?php');
    return { enabled: true, ...more, code: { ...c, sha256: 'a'.repeat(64), consent: { user: 'admin', time: 1790000000 } } };
  };
  fs.mkdirSync(`${t.dcd.data}/search`, { recursive: true, mode: 0o700 });
  fs.writeFileSync(`${t.dcd.data}/search/state.json`, JSON.stringify({ sources: {
    'dlm-old-module': code('dlm-old-module', { format: 'dlm', name: 'old module', display_name: 'Old module', version: '1.0', site: 'https://www.example.com/', entry: 'search.php', class: 'Old', account: true }, { settings: { username: 'hal', password: 'p' } }),
    'addon-old': code('addon-old', { format: 'addon', name: 'old', version: '1.00', description: 'An old one', site: 'https://www.example.com/x', hosts: ['www.example.com'], entry: 'addon.php', class: 'Old', key_fingerprint: 'b'.repeat(64) }),
  } }), { mode: 0o600 });
};

exports.run = async (t) => {
  const S = 'www.example.com', hex = (c) => c.repeat(40);
  const post = (label, p, json, o = {}) => t.req(label, 'POST', `/search/plugins${p}`, { json, loose: ['ms'], ...o });
  const put = (label, id, json) => t.req(label, 'PUT', `/search/plugins/${id}`, { json });
  const go = async (label, json, o = {}) => {
    const r = await t.call('POST', '/search', { json });
    if (r.status !== 202) { t.note(`search: ${label}`, { status: r.status, answer: r.json }); return null; }
    await t.until(`search ${label}`, async () => (await t.call('GET', `/search/${r.json.id}`)).json.done, 40000);
    t.norm.bind(`search ${label}`, r.json.id);
    await t.req(`search: ${label}`, 'GET', `/search/${r.json.id}`, { loose: ['ref'], ...o });
    return r.json.id;
  };

  // --- plugins from other NAS makers
  await t.until('the check for PHP', async () => /php/i.test((await t.call('GET', '/search/plugins')).json.runtime.reason));
  await t.req('code: installed earlier', 'GET', '/search/plugins', { pick: (j) => ({ sources: j.sources.filter((x) => x.runs_code), limit: j.limit, runtime: j.runtime }) });
  await t.req('code: the reason in Chinese', 'GET', '/search/plugins', { headers: { 'X-DC-Lang': 'TCH' }, pick: (j) => j.runtime });
  await t.req('code: export', 'GET', '/search/plugins/dlm-old-module');
  await t.req('code: test', 'POST', '/search/plugins/dlm-old-module/test', { json: {}, loose: ['ms'] });
  await t.req('code: does its account work', 'POST', '/search/plugins/dlm-old-module/verify', { json: {} });
  await t.req('code: one without an account', 'POST', '/search/plugins/addon-old/verify', { json: {} });
  await t.req('code: not offered while it cannot run', 'GET', '/search/sources', { pick: (j) => j.sources.map((x) => x.id) });
  await go('only what cannot run', { q: 'anything', sources: ['dlm-old-module'] });
  await put('code: another account', 'dlm-old-module', { settings: { username: 'ada', password: '' }, audience: 'all' });
  await put('code: a new name', 'dlm-old-module', { name: 'Another' });
  const file = (b, filename = 'x.dlm') => ({ file: b.toString('base64'), filename });
  const M = dlm(INFO), A = addon(META);
  await post('code: look at a module', '/inspect', file(M));
  t.note('code: its sha256', { of_the_file: (await t.call('POST', '/search/plugins/inspect', { json: file(M) })).json.sha256 === sha256(M) });
  t.norm.bind("the add-on's sha256", sha256(A));
  t.norm.bind("the key's sha256", sha256(spki));
  await post('code: look at an add-on', '/inspect', file(A, 'x.addon'));
  const newer = addon({ ...META, name: 'old', interface: 'ISearch, IVerify' });
  t.norm.bind("the new version's sha256", sha256(newer));
  await post('code: look at a new version signed by another', '/inspect', file(newer, 'x.addon'));
  const wrong = {
    'no such file': file(Buffer.from('x')), 'not Base64': { file: '!', filename: 'x.dlm' }, 'a host file': file(M, 'x.host'), 'over 2 MiB': file(Buffer.alloc((2 << 20) + 1, 'x')),
    'no INFO': file(dlm(null)), 'INFO is no JSON': file(dlm('x')), 'another type': file(dlm({ ...INFO, type: 'host' })), 'no name': file(dlm({ ...INFO, name: '' })), 'no module in it': file(dlm(INFO, [])),
    'a module outside': file(dlm({ ...INFO, module: '../x.php' })), 'a bad class': file(dlm({ ...INFO, class: 'a b' })), 'a link': file(dlm(INFO, [['search.php', '<?php'], ['x', '', '2']])),
    'a file outside': file(dlm(INFO, [['search.php', '<?php'], ['../x', '']])), '65 files': file(dlm(INFO, [['search.php', '<?php'], ...Array.from({ length: 64 }, (_, i) => [`f${i}`, ''])])),
    'an add-on that was changed': file(Buffer.concat([A.subarray(0, 600), Buffer.from('x'), A.subarray(601)]), 'x.addon'), 'an add-on without search': file(addon({ ...META, interface: ['IRss'] }), 'x.addon'),
    'an add-on with a bad version': file(addon({ ...META, version: 1 }), 'x.addon'), 'an add-on without a description': file(addon({ ...META, description: { TCH: 'x' } }), 'x.addon'),
  };
  for (const [l, b] of Object.entries(wrong)) await post(`code: ${l}`, '/inspect', b);
  await post('code: install without consent', '', file(M));
  await post('code: consent to another file', '', { ...file(M), accept_risk: true, sha256: 'b'.repeat(64) });
  await post('code: consent without the sum', '', { ...file(M), accept_risk: true });
  await post('code: consent refused', '', { ...file(M), accept_risk: false, sha256: sha256(M) });
  await post('code: consent', '', { ...file(M), accept_risk: true, sha256: sha256(M).toUpperCase() });
  await post('code: consent, in Chinese', '', { ...file(M), accept_risk: true, sha256: sha256(M) }, { headers: { 'X-DC-Lang': 'TCH' } });
  const NOT = JSON.stringify({ schema: 1, id: 'dlm-old-module', name: 'x', type: 'torznab' });
  await post('code: a plugin file with the id of a program', '/inspect', { json: NOT });
  await post('code: and in its place', '', { json: NOT, replace: true });
  await t.req('code: delete', 'DELETE', '/search/plugins/addon-old');
  t.note('code: its files', { left: fs.readdirSync(`${t.dcd.data}/search/code`) });
  for (const [m, p] of [['GET', ''], ['POST', '/test'], ['POST', '/verify'], ['DELETE', '']]) await t.req(`nothing there: ${m} {id}${p}`, m, `/search/plugins/addon-old${p}`, { json: m === 'POST' ? {} : undefined });

  // --- the example of the documentation, on hosts that are here
  const EX = { schema: 1, id: 'example-library', name: 'Example Library', version: '1.2', description: 'Openly licensed films, music and books from the Example Library.', homepage: `https://${S}/`, type: 'json', prefer: 'torrent', webseed: true,
    request: { url: `https://${S}/v2/search?q={query}&kind={category}&rows={limit}&page={page}&lang={setting:language}`, headers: { Accept: 'application/json', Authorization: 'Bearer {setting:apikey}' }, strip: '"*:()' },
    settings: [{ id: 'apikey', label: 'API key', secret: true, required: true }, { id: 'language', label: 'Language (optional, for example en)' }],
    categories: { video: 'film', audio: 'music', books: 'text', other: '' }, test_query: 'big buck bunny',
    response: { items: 'data.results', require: ['available'], fields: { title: 'title', size: 'files.total_bytes', infohash: 'torrent.btih', magnet: 'torrent.magnet', torrent: `https://files.example.com/torrents/{id}.torrent`,
      page: { from: 'links.details', replace: ['http://', 'https://'] }, date: 'published', seeders: 'stats.seeders', leechers: 'stats.leechers', category: 'kind' } } };
  await t.serve(`${S}/v2/search`, { data: { total: 3, results: [
    { id: 'big-buck-bunny-1080p', title: 'Big Buck Bunny (1080p)', available: true, kind: 'film', published: '2008-05-20T00:00:00Z', files: { count: 1, total_bytes: 276445467 }, torrent: { btih: '3F9A2C0B7D5E41A8B6C2E9F0D1A47B3C5E8F2A61' }, links: { details: `http://${S}/films/big-buck-bunny-1080p` }, stats: { seeders: 31, leechers: '2' } },
    { title: 'Field Recordings, Vol. 2', available: true, kind: 'music', published: 1717401600, torrent: { magnet: `magnet:?xt=urn:btih:9b2e4d6f8a0c1e3b5d7f9a1c3e5b7d9f0a2c4e6b&dn=x&tr=udp%3A%2F%2Ftracker.example.org%3A6969%2Fannounce&xs=http%3A%2F%2Fother.example.net%2Fx.torrent` }, stats: { seeders: 0 } },
    { id: 'withdrawn-title', title: 'Withdrawn Title', available: false, torrent: { btih: '0123456789abcdef0123456789abcdef01234567' } }] } }, 'application/json');
  const J = (more) => JSON.stringify({ ...EX, ...more });
  await post('example: check', '/inspect', { json: J() });
  await post('example: install', '', { json: J() });
  await put('example: switch on without the key', 'example-library', { enabled: true });
  await go('a source without its key', { q: 'big buck bunny', sources: ['example-library'] });
  await put('example: the key', 'example-library', { settings: { apikey: ' secret ', language: 'en' } });
  await t.world('GET', 'requests');
  await go('example', { q: ' big  "buck" (bunny) ', category: 'video', sources: ['example-library'] });
  t.note('example: what was asked', (await t.world('GET', 'requests')).map((x) => ({ method: x.method, host: x.host, url: x.url, headers: x.headers })));
  await go('a category it does not have', { q: 'big', category: 'software', sources: ['example-library'] });
  await go('nothing left of the keyword', { q: '"*"', sources: ['example-library'] });

  // What a new definition of the same id keeps
  await put('replace: for everyone', 'example-library', { audience: 'all' });
  const R = EX.response, change = {
    'another version': { version: '2.0', name: 'New name', test_query: 'x' }, 'another host': { request: { ...EX.request, url: EX.request.url.replace(S, 'files.example.com') } }, 'another path': { request: { ...EX.request, url: EX.request.url.replace('/v2/', '/v3/') } },
    'another parameter': { request: { ...EX.request, url: `${EX.request.url}&x=1` } }, 'other variables': { request: { ...EX.request, url: EX.request.url.replace('{page}', '{limit}') } }, 'the host in capitals': { request: { ...EX.request, url: EX.request.url.replace(S, S.toUpperCase()) } },
    'other headers': { request: { ...EX.request, headers: { 'X-Key': '{setting:apikey}' } } }, 'other links': { response: { ...R, fields: { ...R.fields, torrent: 'https://files.example.com/t/{id}.torrent' } } }, 'other fields': { response: { ...R, fields: { ...R.fields, size: 'bytes' } } },
    'a setting more': { settings: [...EX.settings, { id: 'more', label: 'More' }] }, 'the key no longer secret': { settings: [{ id: 'apikey', label: 'API key', required: true }, EX.settings[1]] }, 'another label': { settings: [{ ...EX.settings[0], label: 'Key' }, EX.settings[1]] },
    'another type': { type: 'rss', response: { fields: { title: 'title', torrent: 'link' } } },
  };
  for (const [l, c] of Object.entries(change)) await post(`replace: ${l}`, '/inspect', { json: J(c) }, { pick: (j) => (j.error ? j : { exists: j.exists, keeps_settings: j.keeps_settings }) });
  await post('replace: keeping', '', { json: J(change['another version']), replace: true });
  await post('replace: a test of one that keeps them', '/test', { json: J() });
  await post('replace: a test of one that does not', '/test', { json: J(change['another path']) });
  await post('replace: with settings', '', { json: J(), replace: true, settings: { language: 'de' } });
  await post('replace: starting anew', '', { json: J(change['other links']), replace: true });
  await post('replace: by a Torznab file', '', { json: JSON.stringify({ schema: 1, id: 'example-library', name: 'x', type: 'torznab' }), replace: true });
  await t.req('replace: export', 'GET', '/search/plugins/example-library');

  // --- what cannot be installed
  const F = R.fields, bad = {
    schema: { schema: 2 }, 'a short id': { id: 'x' }, 'no name': { name: '' }, 'a long name': { name: 'x'.repeat(61) }, 'a control character': { name: 'a\u0007' }, homepage: { homepage: 'x' }, prefer: { prefer: 'x' }, match: { match: 'x' },
    'no request': { request: undefined }, 'no query': { request: { url: `https://${S}/x` } }, 'a query in a catalogue': { match: 'local' }, 'the host in a variable': { request: { url: 'https://{query}.example.com/' } }, 'an address with a user': { request: { url: `https://u@${S}/{query}` } },
    'an IP address': { request: { url: 'https://11.22.33.44/{query}' } }, 'an unknown variable': { request: { url: `https://${S}/{query}{x}` } }, 'an undeclared setting': { request: { url: `https://${S}/{query}{setting:x}` } }, 'an open brace': { request: { url: `https://${S}/{query` } },
    'a forbidden header': { request: { ...EX.request, headers: { Cookie: 'x' } } }, 'the keyword in a header': { request: { ...EX.request, headers: { 'X-A': '{query}' } } }, '11 headers': { request: { ...EX.request, headers: Object.fromEntries(Array.from({ length: 11 }, (_, i) => [`X-${i}`, 'x'])) } },
    'a setting twice': { settings: [EX.settings[0], EX.settings[0]] }, 'a setting without a label': { settings: [{ id: 'apikey' }] }, 'a bad setting id': { settings: [{ id: 'API', label: 'x' }] }, 'an unknown category': { categories: { all: 'x' } },
    'no title': { response: { ...R, fields: { infohash: 'x' } } }, 'nothing to download': { response: { ...R, fields: { title: 'x' } } }, 'a bad path': { response: { ...R, fields: { ...F, title: 'a..b' } } }, 'a bad replacement': { response: { ...R, fields: { ...F, page: { from: 'x', replace: ['a'] } } } },
    'an unknown field': { response: { ...R, fields: { ...F, more: 'x' } } }, 'an unknown key': { more: 1 }, 'a wrong type': { webseed: 'yes' },
  };
  for (const [l, c] of Object.entries(bad)) await post(`refused: ${l}`, '/inspect', { json: J(c) });
  await post('refused: over 64 KiB', '/inspect', { json: `${J()}${' '.repeat(65536)}` });
  await post('refused: a setting that is not there', '', { json: J({ id: 'other' }), settings: { x: 'y' } });
  for (const [l, url] of Object.entries({ 'http address': `http://${S}/p.json`, 'on the NAS': 'https://10.77.0.1/p.json', 'not there': `https://${S}/none.json` })) await post(`from an address: ${l}`, '/inspect', { url });
  for (const [l, b] of Object.entries({ 'no name': { url: 'http://files.lan/api' }, 'no address': { name: 'x' }, 'a wrong address': { name: 'x', url: 'ftp://files.lan/' }, 'a user in it': { name: 'x', url: 'http://u:p@files.lan/' } })) await post(`torznab: ${l}`, '', { torznab: b });

  // --- feeds, a catalogue, how answers are read
  const rss = (id, more = {}) => ({ schema: 1, id, name: `Feed ${id}`, type: 'rss', request: { url: `https://${S}/${id}?q={query}` }, response: { fields: { title: 'title', torrent: 'enclosure.url', size: 'enclosure.length', infohash: 'ns:infoHash', page: 'link', date: 'pubDate', seeders: 'attr:seeders', leechers: 'ns:leechers' } }, ...more });
  const install = async (p, settings) => { const r = await t.call('POST', '/search/plugins', { json: { json: JSON.stringify(p), settings } }); if (r.status !== 200) throw new Error(r.text); await t.call('PUT', `/search/plugins/${p.id}`, { json: { enabled: true } }); return p.id; };
  const item = (title, more) => `<item><title>${title}</title>${more}</item>`;
  await t.serve(`${S}/feed`, Buffer.from(`<?xml version="1.0" encoding="ISO-8859-1"?><rss xmlns:n="http://x/" xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><title>Feed</title>
    ${item('Caf\xe9 &amp; bar', `<link>/page</link><enclosure url="/t/a.torrent" length="1000"/><n:infoHash>${hex('A')}</n:infoHash><pubDate>Fri, 02 Jan 2026 03:04:05 GMT</pubDate><torznab:attr name="seeders" value="7"/><n:leechers>3</n:leechers>`)}
    ${item('No link', '')}${item('Base32', `<n:infoHash>${'A'.repeat(32)}</n:infoHash><pubDate>2 Jan 2026 03:04 +0800</pubDate>`)}${item('Odd &lt;i&gt; values', `<enclosure url="ftp://files.lan/x" length="-1"/><n:infoHash>${hex('b')}</n:infoHash><n:leechers>many</n:leechers>`)}</channel></rss>`, 'latin1'), 'application/rss+xml');
  await go('a feed', { q: 'any', sources: [await install(rss('feed'))] });
  await t.serve(`${S}/atom`, `<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>First Release 1.0</title><id>x</id><link rel="alternate" type="text/html" href="https://${S}/first"/><link rel="http://opds-spec.org/acquisition" href="https://files.example.com/first.torrent" length="5"/><updated>2026-01-02T03:04:05Z</updated></entry><entry><title>Second release</title><link rel="enclosure" href="https://files.example.com/second.torrent"/></entry></feed>`, 'application/atom+xml');
  await install(rss('atom', { match: 'local', request: { url: `https://${S}/atom` }, categories: { software: '' }, test_query: 'release' }));
  await t.world('GET', 'requests');
  await go('a catalogue', { q: 'RELEASE first', sources: ['atom'] });
  await go('a catalogue, kept', { q: 'second', category: 'software', sources: ['atom'] });
  t.note('catalogue: asked for once', (await t.world('GET', 'requests')).map((x) => ({ url: x.url, headers: x.headers })));
  await t.req('catalogue: test', 'POST', '/search/plugins/atom/test', { json: {}, loose: ['ms'] });

  // --- failures, each source for itself
  const plain = (id, more = {}) => ({ schema: 1, id, name: `Source ${id}`, type: 'json', request: { url: `https://${S}/${id}?q={query}` }, response: { fields: { title: 't', infohash: 'h', torrent: 'u', seeders: 's', leechers: 'l', size: 'b' } }, ...more });
  const fails = { 'no-json': ['<html>', 200], 'no-list': ['{"a":1}', 200], 'too-large': [`[${' '.repeat(2 << 20)}]`, 200], 'error-500': ['x', 500], 'error-404': ['[]', 404], busy: ['x', 429], away: ['x', 503], denied: ['x', 403] };
  for (const [id, [body, status]] of Object.entries(fails)) { await t.serve(`${S}/${id}`, body, 'application/json', status); await install(plain(id)); }
  await t.serve(`${S}/denied-key`, 'x', 'text/plain', 401);
  await install(plain('denied-key', { settings: [{ id: 'k', label: 'k', secret: true }], request: { url: `https://${S}/denied-key?q={query}&k={setting:k}` } }), { k: 'v' });
  for (const [id, to] of Object.entries({ 'to-the-nas': 'http://10.77.0.1:8899/x', 'to-a-file': 'file:///etc/passwd', 'to-a-magnet': `magnet:?xt=urn:btih:${hex('a')}`, 'to-itself': `https://${S}/to-itself` })) { await t.serve(`${S}/${id}`, '', 'text/plain', 302, { 'X-Location': to }); await install(plain(id)); }
  await install(plain('no-name', { request: { url: 'https://nowhere.example.com/?q={query}' } }));
  await install(plain('bad-certificate', { request: { url: 'https://selfsigned.example.com/?q={query}' } }));
  await install(plain('silent')); await t.serve(`${S}/silent`, '[]', 'application/json', 200, { 'X-Hold': '1' });
  await go('failures', { q: 'some words', sources: [...Object.keys(fails), 'denied-key', 'to-the-nas', 'to-a-file', 'to-a-magnet', 'to-itself', 'no-name', 'bad-certificate', 'silent'] });
  for (const [l, xml] of Object.entries({ key: '<error code="100" description="Incorrect user credentials"/>', busy: '<error code="500" description="Request limit reached"/>', other: '<error code="203" description="Function  not available for some words at http://files.lan/api?apikey=k and k&#10;"/>', html: '<html></html>' })) {
    await t.serve('files.lan/api', xml, 'application/xml', l === 'other' ? 400 : 200);
    await post(`torznab: answers an error, ${l}`, '/test', { torznab: { name: 'x', url: 'http://files.lan/api', apikey: 'k' } });
  }

  // --- several sources, many results
  const row = (t1, h, more) => ({ t: t1, h, ...more });
  await t.serve(`${S}/one`, [row('Same', hex('a'), { s: 1, l: 9, u: 'http://files.example.com/x.torrent' }), row('Only one', hex('b')), row('No hash', '', { u: 'https://files.example.com/n.torrent' })], 'application/json');
  await t.serve(`${S}/two`, [row('Same, other title', hex('A'), { s: 5, l: 2, b: 77 }), row('No hash', '', { u: 'https://files.example.com/n.torrent' })], 'application/json');
  await t.serve(`${S}/many`, Array.from({ length: 150 }, (_, i) => row(`Result ${i}`, (i + 1).toString(16).padStart(40, '0'))), 'application/json');
  await install(plain('one')); await install(plain('two')); await install(plain('many'));
  await go('the same from two', { q: 'same', sources: ['two', 'one'] });
  await go('more than 100', { q: 'many', sources: ['many'] }, { pick: (j) => ({ total: j.total, results: j.results.length, last: j.results[j.results.length - 1].title, count: j.sources[0].count }) });
  await t.req('results: some of them', 'GET', `/search/${(await t.call('POST', '/search', { json: { q: 'xx', sources: ['nothing', 'one'] } })).json.id}?limit=1`, { pick: (j) => Object.keys(j) });

  // --- several searches of one account
  await t.serve(`${S}/silent`, '[]', 'application/json', 200, { 'X-Hold': '1' });
  const start = async (json, as) => (await t.call('POST', '/search', { as, json })).json.id;
  const first = await start({ q: 'first', sources: ['silent', 'one'] });
  await t.until('one of them has answered', async () => (await t.call('GET', `/search/${first}`)).json.sources.some((x) => x.state === 'done'));
  t.norm.bind('the first search', first);
  await t.req('searches: while it runs', 'GET', `/search/${first}`, { loose: ['ref'] });
  const second = await start({ q: 'second', sources: ['two'] });
  await t.until('the first is cancelled', async () => (await t.call('GET', `/search/${first}`)).json.done);
  await t.req('searches: the first after a second', 'GET', `/search/${first}`, { loose: ['ref'], pick: (j) => ({ done: j.done, sources: j.sources }) });
  await start({ q: 'third', sources: ['two'] }); await start({ q: 'fourth', sources: ['two'] });
  t.note('searches: three are kept', { first: (await t.call('GET', `/search/${first}`)).status, second: (await t.call('GET', `/search/${second}`)).status });
  await t.req("searches: another account's token", 'GET', `/search/${second}`, { as: await t.token('alice', { scopes: ['search:use'], tasks: 'own' }) });
  const said = [];
  for (let i = 0; i < 21; i++) { const r = await t.call('POST', '/search', { as: 'alice', json: { q: 'again', sources: ['two'] } }); said.push(r.status); }
  t.note('searches: 21 in a minute', said);
  await t.req('searches: the 22nd', 'POST', '/search', { as: 'alice', json: { q: 'again', sources: ['two'] } });

  // --- .torrent files behind a result
  const T = t.torrents.make({ name: 'behind.bin', files: [['', 1000]] }), OT = t.torrents.make({ name: 'other.bin', files: [['', 1000]] });
  await t.serve('files.example.com/good.torrent', T.bytes, 'application/octet-stream');
  await t.serve('files.example.com/slow.torrent', T.bytes, 'application/octet-stream', 200, { 'X-Hold': '1' });
  await t.serve('files.example.com/gone.torrent', 'x', 'text/plain', 404);
  await t.serve('files.example.com/magnet.torrent', '', 'text/plain', 302, { 'X-Location': `magnet:?xt=urn:btih:${hex('c')}&dn=Other&tr=http%3A%2F%2Ftracker.example.org%2Fa&tr=http%3A%2F%2F127.0.0.1%2Fa` });
  await t.serve('files.example.com/lan.torrent', '', 'text/plain', 302, { 'X-Location': 'http://files.lan/s/lan.torrent' });
  await t.serve('lan.torrent', OT.bytes);
  const names = { Good: 'http://files.example.com/good.torrent', Slow: 'http://files.example.com/slow.torrent', Slow2: 'http://files.example.com/slow.torrent?2', Slow3: 'http://files.example.com/slow.torrent?3', Gone: 'http://files.example.com/gone.torrent', 'A magnet link': 'http://files.example.com/magnet.torrent', 'To the LAN': 'http://files.example.com/lan.torrent', 'Another port': 'http://files.example.com:8000/good.torrent', 'In the LAN': 'http://files.lan/s/lan.torrent', Rebinding: 'http://rebind.example.com/x.torrent' };
  await t.serve(`${S}/files`, Object.entries(names).map(([n, u]) => ({ t: n, u })), 'application/json');
  await install(plain('files'));
  const found = await go('results with files', { q: 'files', sources: ['files'] });
  const refs = Object.fromEntries((await t.call('GET', `/search/${found}`)).json.results.map((x) => [x.title, x.ref]));
  for (const n of ['Good', 'Gone', 'A magnet link', 'To the LAN', 'Another port', 'In the LAN', 'Rebinding']) await t.req(`file: ${n}`, 'GET', `/search/${found}/torrent/${refs[n]}`);
  await t.req('file: by another account', 'GET', `/search/${found}/torrent/${refs.Good}`, { as: 'alice' });
  const two = [t.call('GET', `/search/${found}/torrent/${refs.Slow}`), t.call('GET', `/search/${found}/torrent/${refs.Slow2}`)];
  // (not by trying a third, which might be one of the two then)
  const held = new Set();
  await t.until('two are being fetched', async () => { for (const x of await t.world('GET', 'requests')) if (/slow\.torrent/.test(x.url)) held.add(x.url); return held.size === 2; });
  await t.req('file: a third at once', 'GET', `/search/${found}/torrent/${refs.Slow3}`);
  await t.world('POST', 'release');
  t.note('file: the first two', (await Promise.all(two)).map((r) => r.status));
  await t.req('file: kept', 'GET', `/search/${found}/torrent/${refs.Good}`, { about: (s) => 'the file', length: true });
  await put('file: the source for administrators', 'files', { enabled: false });
  await t.req('file: of a source that is off', 'GET', `/search/${found}/torrent/${refs.Good}`);

  // --- no more than 50
  await t.call('DELETE', '/search/plugins/example-library');
  const n = (await t.call('GET', '/search/plugins')).json.sources.length;
  for (let i = n; i < 50; i++) await install(plain(`filler-${i}`));
  await post('limit: one more', '', { json: JSON.stringify(plain('one-more')) });
  await post('limit: a Torznab server more', '', { torznab: { name: 'x', url: 'http://files.lan/api' } });
  await post('limit: the check does not tell', '/inspect', { json: JSON.stringify(plain('one-more')) }, { pick: (j) => ({ exists: j.exists }) });
  await post('limit: a new version', '', { json: JSON.stringify(plain('two')), replace: true }, { pick: (j) => j.error || { id: j.id, enabled: j.enabled } });
  await t.req('limit: how many there are', 'GET', '/search/plugins', { pick: (j) => ({ sources: j.sources.length, limit: j.limit }) });

  // A change that cannot be written
  const state = `${t.dcd.data}/search/state.json`;
  fs.renameSync(state, `${state}.kept`); fs.mkdirSync(state);
  await put('not written', 'two', { audience: 'admins' });
  fs.rmdirSync(state); fs.renameSync(`${state}.kept`, state);

  // What a restart keeps
  await t.dcd.stop(); await t.dcd.start();
  await t.req('after a restart: a source', 'GET', '/search/plugins', { pick: (j) => j.sources.filter((x) => x.id === 'dlm-old-module').map((x) => ({ id: x.id, enabled: x.enabled, audience: x.audience, settings: x.settings })) });
  await t.req('after a restart: a search', 'GET', `/search/${found}`);
};
