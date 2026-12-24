// What the scenarios do not touch yet: run them with --trace, then
//   node coverage.js
// contract.json lists the routes, error codes and events of 1.5.1.
'use strict';
const fs = require('fs'), path = require('path');
const HERE = __dirname, DIR = path.join(HERE, '.trace'), API = '/DownloadCenter/api/v1';
const contract = require('./contract.json');
// Why something has no case, by its name in the lists below
const reasons = require('./uncovered.json');

const all = [];
let text = '';
for (const f of fs.readdirSync(DIR)) {
  const x = JSON.parse(fs.readFileSync(path.join(DIR, f), 'utf8'));
  all.push(...x.requests);
  text += JSON.stringify(x.out);
}
// The route of a request; fixed words win over {id}, as in the server
const routes = contract.routes.map((r) => {
  const [method, p] = r.route.split(' ');
  return { ...r, method, words: p.split('/').slice(1), seen: [] };
});
for (const q of all) {
  if (!q.path.startsWith(API + '/')) continue;
  const words = q.path.slice(API.length + 1).split('?')[0].split('/'), method = q.method === 'HEAD' ? 'GET' : q.method;
  const fits = routes.filter((r) => r.method === method && r.words.length === words.length && r.words.every((w, i) => w === words[i] || (w[0] === '{' && words[i])));
  fits.sort((a, b) => a.words.filter((w) => w[0] === '{').length - b.words.filter((w) => w[0] === '{').length);
  if (fits[0]) fits[0].seen.push(q);
}
const GATE = new Set(['not_signed_in', 'token_invalid', 'session_required', 'insufficient_scope', 'csrf', 'admin_only', 'not_on_list', 'auth_unavailable', 'rate_limited', 'credentials_in_query']);
const gaps = [];
const need = (name, ok) => { if (!ok) gaps.push(name); };
for (const r of routes) {
  const has = (f) => r.seen.some(f);
  need(`${r.route}: success`, has((q) => q.status < 400));
  // A list without parameters refuses nobody the gate lets in
  if (r.method !== 'GET' || r.route.includes('{')) need(`${r.route}: a refusal of its own`, has((q) => q.status >= 400 && !GATE.has(q.code)));
  if (r.public) continue;
  need(`${r.route}: nobody`, has((q) => q.code === 'not_signed_in'));
  if (r.session) need(`${r.route}: a token`, has((q) => q.code === 'session_required'));
  else if (r.scope) need(`${r.route}: a token without the scope`, has((q) => q.code === 'insufficient_scope'));
  if (r.method !== 'GET') need(`${r.route}: no CSRF header`, has((q) => q.code === 'csrf'));
  if (r.admin) need(`${r.route}: a regular user`, has((q) => q.code === 'admin_only'));
}
const codes = new Set(all.filter((q) => q.code).map((q) => `${q.code} ${q.status}`));
for (const [code, list] of Object.entries(contract.errors)) for (const st of list) need(`error ${code} ${st}`, codes.has(`${code} ${st}`));
// An event counts when it was sent, not when its name is in a list to choose from
for (const e of contract.events) need(`event ${e}`, new RegExp(`(type|event|x-dc-event)\\\\*"?: ?\\\\*"?${e.replace('.', '\\.')}\\b`).test(text));

const open = gaps.filter((g) => !reasons[g]), stale = Object.keys(reasons).filter((g) => !gaps.includes(g));
console.log(`${routes.length} routes, ${Object.keys(contract.errors).length} error codes, ${contract.events.length} events; ${all.length} requests`);
for (const g of gaps.filter((x) => reasons[x])) console.log(`known   ${g}: ${reasons[g]}`);
for (const g of stale) console.log(`STALE   ${g}`);
for (const g of open) console.log(`MISSING ${g}`);
process.exit(open.length || stale.length ? 1 : 0);
