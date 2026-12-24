// A JSON reader that keeps what JSON.parse hides and a client may depend on:
// numbers not written the plain way ("1.0", "1e3", more than 53 bits) and
// repeated keys. Those come back as marked strings.
'use strict';

function parse(text) {
  let i = 0;
  const fail = (what) => { throw new SyntaxError(`${what} at ${i}`); };
  const ws = () => { while (i < text.length && ' \t\r\n'.includes(text[i])) i++; };
  function string() {
    const m = /"(?:[^"\\\u0000-\u001f]|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4}))*"/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r) fail('bad string');
    i = m.lastIndex;
    return JSON.parse(r[0]);
  }
  function value() {
    ws();
    const c = text[i];
    if (c === '{') {
      const out = {};
      i++; ws();
      if (text[i] === '}') { i++; return out; }
      for (;;) {
        ws();
        const k = string();
        ws();
        if (text[i++] !== ':') fail('expected :');
        const v = value();
        if (Object.prototype.hasOwnProperty.call(out, k)) out[`#repeated ${k}`] = v;
        else out[k] = v;
        ws();
        const e = text[i++];
        if (e === '}') return out;
        if (e !== ',') fail('expected , or }');
      }
    }
    if (c === '[') {
      const out = [];
      i++; ws();
      if (text[i] === ']') { i++; return out; }
      for (;;) {
        out.push(value());
        ws();
        const e = text[i++];
        if (e === ']') return out;
        if (e !== ',') fail('expected , or ]');
      }
    }
    if (c === '"') return string();
    for (const [w, v] of [['true', true], ['false', false], ['null', null]]) {
      if (text.startsWith(w, i)) { i += w.length; return v; }
    }
    const m = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r) fail('bad value');
    i = m.lastIndex;
    return String(Number(r[0])) === r[0] ? Number(r[0]) : `#number ${r[0]}`;
  }
  const v = value();
  ws();
  if (i !== text.length) fail('text after the value');
  return v;
}

module.exports = { parse };
