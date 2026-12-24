// Turns an answer into what is compared: values that differ between two runs
// of the same program (times, random ids, rates, free space) become
// placeholders. The same id always gets the same placeholder within a
// scenario, so a wrong reference still shows.
//
// Not compared at all, here or elsewhere:
//   - the order of response headers, and Date, Connection, Keep-Alive and
//     Transfer-Encoding (SKIP in main.js); Content-Length only where a
//     scenario asks for it
//   - what a message quotes from the JSON parser, after "Invalid JSON
//     format: ", "Invalid settings format: " or "The plugin is not valid JSON: "
//   - the boundary of a multipart/byteranges answer
'use strict';

const RANDOM = [
  ['token value', /dct_[a-z0-9]{8}_[A-Za-z0-9]{43}/g],
  ['tok', /\btok_[a-z0-9]{8}\b/g],
  ['dct', /\bdct_[a-z0-9]{8}/g],
  ['ch', /\bch_[a-z0-9]{10}\b/g],
  ['ticket', /\btk_[A-Za-z0-9]{32}\b/g],
  ['date', /\b20\d{6}-\d{4}(?=\.zip)/g],
  ['time', /\b20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)/g],
];
// Numbers that depend on the moment: only that they are numbers is compared,
// and that 0 stays 0 (-1 for eta)
const MOVING = new Set(['free', 'down_rate', 'up_rate', 'eta', 'active_secs', 'duration_ms', 'duration_s', 'waiting_secs',
  'incomplete_secs', 'searched_secs', 'elapsed_ms', 'retry_after']);

// Numbers that may have a fraction: whole by chance counts as the same thing
const FRACTIONS = new Set(['progress', 'ratio', 'seed_ratio', 'availability', 'values']);
// A task that does not move any more: these are facts, whatever a scenario
// says about them while tasks run. (started_at is not: a task that ends
// within the second it starts in may never be seen running.)
const RESTING = new Set(['done', 'error', 'seeding']);
const FACTS = new Set(['done', 'progress', 'size', 'finished_at']);
// A time from more than a day before the run is no moment of the run: it
// comes from what a scenario put there, and is compared as it is
const TODAY = Date.now() / 1000 - 86400;
const recent = (v) => Number.isInteger(v) && v > TODAY && v < 2.2e9;

class Normalizer {
  constructor(version) {
    this.version = version;
    this.bound = [];           // [label, value]
    this.seen = new Map();     // kind -> Map(value -> n)
  }
  bind(label, value) {
    if (typeof value === 'string' && value.length > 3) this.bound.push([label, value]);
    return value;
  }
  alias(kind, value) {
    // Which zone a time is given in is no matter of the moment
    if (kind === 'time') return `<time${value.slice(19).replace(/\.\d+/, ' with a fraction ')}>`;
    if (kind === 'date' || kind === 'token value') return `<${kind}>`;
    let m = this.seen.get(kind);
    if (!m) this.seen.set(kind, m = new Map());
    if (!m.has(value)) m.set(value, m.size + 1);
    return `<${kind} ${m.get(value)}>`;
  }
  string(s) {
    for (const [label, v] of this.bound) s = s.split(v).join(`<${label}>`);
    for (const [kind, re] of RANDOM) s = s.replace(re, (v) => this.alias(kind, v));
    if (this.version) s = s.split(this.version).join('<version>');
    return s;
  }
  // text is a whole answer as it was sent, or an event stream
  text(s) {
    return this.string(s).replace(/(":)(\d{10})\b/g, (all, before, v) => (recent(Number(v)) ? `${before}<unix time>` : all)).replace(/^: ping \d{10}$/gm, ': ping <unix time>')
      .replace(/("type":"task\.started"[^\n]*?"duration_s":)\d+/g, '$1<integer>')
      .replace(/"(\w+)":[1-9]\d*(?=[,}])/g, (all, key) => (MOVING.has(key) ? `"${key}":<integer>` : all))
      .replace(/("(?:diag_code)":")[0-9a-f]{8}"/g, '$1<diagnostic code>"');
  }
  // loose: keys whose value is reduced to its type
  value(v, loose = [], key = '') {
    if (loose.includes(key) && v !== null && typeof v !== 'undefined') {
      if (Array.isArray(v)) return `<list ${v.length ? 'filled' : 'empty'}>`;
      return `<${typeof v === 'number' ? (FRACTIONS.has(key) || !Number.isInteger(v) ? 'number' : 'integer') : typeof v}>`;
    }
    if (key === 'error') loose = [];   // a "code" here is no secret
    if (Array.isArray(v)) return v.map((x) => this.value(x, loose));
    if (v && typeof v === 'object') {
      const out = {};
      if (key === 'counts') loose = [];
      else if (RESTING.has(v.state)) loose = loose.filter((k) => !FACTS.has(k));
      for (const k of Object.keys(v)) out[this.string(k)] = this.value(v[k], loose, k);
      // The second in which a download is first seen running counts or not
      if (v.type === 'task.started' && v.task) out.task.duration_s = '<integer>';
      // A message that was sent, or refused, may have taken less than a thousandth
      if (v.attempt > 0 && 'duration_ms' in v) out.duration_ms = '<integer>';
      return out;
    }
    if (typeof v === 'number') {
      if (MOVING.has(key)) return v > 0 ? '<integer>' : v;
      if (recent(v)) return '<unix time>';
      return v;
    }
    if (key === 'diag_code' && /^[0-9a-f]{8}$/.test(v)) return '<diagnostic code>';
    if (key === 'message' && typeof v === 'string') v = v.replace(/^(Invalid (?:JSON|settings) format: |The plugin is not valid JSON: ).+$/s, '$1<what the parser says>');
    return typeof v === 'string' ? this.string(v) : v;
  }
}

module.exports = { Normalizer };
