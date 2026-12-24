// How request bodies are read.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const S = 'http://files.lan/f/1/';
  let n = 0;
  const add = (label, body, o = {}) => t.req(label, 'POST', '/tasks', { body: body.replace('@', `${S}${n++}.bin`), headers: { 'Content-Type': 'application/json' }, ...o });
  await add('other case', '{"Source": "@", "START": false}');
  await add('repeated key', '{"source": "x", "source": "@", "start": false}');
  await add('unknown keys', '{"source": "@", "start": false, "nonsense": {"a": [1]}}');
  await add('null values', '{"source": "@", "start": false, "folder": null, "move_to": null, "files": null, "name": null, "auto_remove": null, "proxy": null, "account": null}');
  await add('no content type', '{"source": "@", "start": false}', { headers: { 'Content-Type': null } });
  await add('form content type', '{"source": "@", "start": false}', { headers: { 'Content-Type': 'application/x-www-form-urlencoded' } });
  await add('number for text', '{"source": 5}');
  await add('text for list', '{"sources": "x"}');
  await add('text for boolean', '{"source": "@", "start": "false"}');
  await add('list as body', '[]');
  await add('null as body', 'null');
  await add('text as body', '"x"');
  await add('empty body', '');
  await add('spaces', '   ');
  await add('text after it', '{"source": "@", "start": false} x');
  await add('two bodies', '{"source": "@", "start": false}{}');
  await add('cut off', '{"source": "@"');
  await add('escapes', '{"source": "http:\\/\\/files.lan\\/f\\/1\\/\\u00e9\\ud83d\\ude00.bin", "start": false}');
  await add('invalid UTF-8', Buffer.concat([Buffer.from('{"source": "http://files.lan/f/1/bad.bin", "start": false, "name": "a'), Buffer.from([0xff, 0xfe]), Buffer.from('b.bin"}')]).toString('latin1'), {});
  await t.req('invalid UTF-8 bytes', 'POST', '/tasks', { body: Buffer.concat([Buffer.from('{"source": "http://files.lan/f/1/bytes.bin", "start": false, "name": "a'), Buffer.from([0xff, 0xfe]), Buffer.from('b.bin"}')]) });
  await t.req('control characters', 'POST', '/tasks', { json: { source: 'http://files.lan/f/1/control.bin', start: false, name: 'a\u0007b\nc\u2028d<&>"e.bin' }, raw: true });
  await t.req('names', 'GET', '/tasks', { pick: (j) => j.tasks.map((x) => x.name) });
  // Not much over the limit: a server that stops reading may cut the
  // connection before the rest of a longer body is sent
  const sized = (name, n) => { const s = `{"source": "http://files.lan/f/1/${name}.bin", "start": false, "z": ""}`; return `${s.slice(0, -2)}${'x'.repeat(n - s.length)}"}`; };
  await t.req('4 MiB body', 'POST', '/tasks', { body: sized('big', 4 << 20) });
  await t.req('a byte more', 'POST', '/tasks', { body: sized('bigger', (4 << 20) + 1) });
  await t.req('deep body', 'POST', '/tasks', { body: `{"source": "http://files.lan/f/1/deep.bin", "start": false, "z": ${'['.repeat(9000)}${']'.repeat(9000)}}` });
  await t.req('too deep body', 'POST', '/tasks', { body: `{"source": "http://files.lan/f/1/deep2.bin", "start": false, "z": ${'['.repeat(10001)}${']'.repeat(10001)}}` });
  const id = (await t.call('POST', '/tasks', { json: { source: `${S}patched.bin`, start: false } })).json.id;
  const patch = (label, body) => t.req(`patch ${label}`, 'PATCH', `/tasks/${id}`, { body, pick: (j) => (j.error ? j : { ok: j.ok }) });
  await patch('fraction', '{"max_download": 1.5}');
  await patch('exponent', '{"max_download": 1e3}');
  await patch('whole fraction', '{"max_download": 2.0}');
  await patch('huge', '{"max_download": 9223372036854775808}');
  await patch('largest', '{"max_download": 9223372036854775807}');
  await patch('negative', '{"max_download": -1}');
  await patch('text', '{"max_download": "5"}');
  await patch('position fraction', '{"position": 1.9}');
  await patch('position negative', '{"position": -5}');
  await patch('position null', '{"position": null}');
  await patch('position list', '{"position": [1]}');
  for (const [l, b] of [['not json', 'not json'], ['fraction', '{"minutes": 1.5}'], ['minutes', '{"minutes": 5}'], ['negative', '{"minutes": -5}'], ['empty', '']]) {
    await t.req(`pause ${l}`, 'POST', `/tasks/${id}/pause`, { body: b, pick: (j) => (j.error ? j : { ok: j.ok, state: j.task && j.task.state, wake: j.task && j.task.wake_time }) });
  }
  const token = (label, json) => t.req(`token ${label}`, 'POST', '/tokens', { json, pick: (j) => (j.error ? j : { scopes: j.token.scopes, folders: j.token.folders }) });
  await token('null lists', { name: 'x', scopes: ['tasks:read'], folders: null, sources: null, ip_allow: null });
  await token('repeated scope', { name: 'x', scopes: ['tasks:read', 'tasks:read'] });
};
