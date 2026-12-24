// Archives made from scratch, entry by entry.
'use strict';
const zlib = require('zlib');

// zip: entries [name (string or Buffer), body, {stream: sizes after the data}]
function zip(entries) {
  const out = [], dir = [];
  let at = 0;
  for (const [n, body, o = {}] of entries) {
    const name = Buffer.from(n), data = Buffer.from(body || ''), crc = zlib.crc32(data), h = Buffer.alloc(30), d = Buffer.alloc(46);
    h.writeUInt32LE(0x04034b50, 0); h.writeUInt16LE(20, 4); h.writeUInt16LE(o.stream ? 8 : 0, 6);
    if (!o.stream) { h.writeUInt32LE(crc, 14); h.writeUInt32LE(data.length, 18); h.writeUInt32LE(data.length, 22); }
    h.writeUInt16LE(name.length, 26);
    const after = Buffer.alloc(o.stream ? 16 : 0);
    if (o.stream) { after.writeUInt32LE(0x08074b50, 0); after.writeUInt32LE(crc, 4); after.writeUInt32LE(data.length, 8); after.writeUInt32LE(data.length, 12); }
    d.writeUInt32LE(0x02014b50, 0); d.writeUInt16LE(20, 4); d.writeUInt16LE(20, 6); d.writeUInt16LE(o.stream ? 8 : 0, 8);
    d.writeUInt32LE(crc, 16); d.writeUInt32LE(data.length, 20); d.writeUInt32LE(data.length, 24); d.writeUInt16LE(name.length, 28); d.writeUInt32LE(at, 42);
    out.push(h, name, data, after); dir.push(d, name);
    at += 30 + name.length + data.length + after.length;
  }
  const c = Buffer.concat(dir), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(entries.length, 8); end.writeUInt16LE(entries.length, 10); end.writeUInt32LE(c.length, 12); end.writeUInt32LE(at, 16);
  return Buffer.concat([...out, c, end]);
}

// tar: entries [name, body, type]; a name over 100 bytes is written the way
// GNU tar does it, or as a pax header with type "pax"
function tar(entries) {
  const out = [];
  const block = (name, data, type) => {
    const h = Buffer.alloc(512);
    h.write(name, 0, 100, 'utf8'); h.write('0000644\0', 100); h.write('0000000\0', 108); h.write('0000000\0', 116);
    h.write(`${data.length.toString(8).padStart(11, '0')}\0`, 124); h.write('00000000000\0', 136); h.write('        ', 148); h.write(type, 156); h.write('ustar  \0', 257);
    if (type === 'x') h.write('ustar\u000000', 257, 'latin1');
    h.write(`${h.reduce((a, b) => a + b, 0).toString(8).padStart(6, '0')}\0 `, 148);
    out.push(h, data, Buffer.alloc((512 - (data.length % 512)) % 512));
  };
  for (const [name, body, type = '0'] of entries) {
    const long = Buffer.byteLength(name) > 100;
    if (type === 'pax') {
      const line = ` path=${name}\n`, n = Buffer.byteLength(line), len = n + String(n + String(n).length).length;
      block('pax', Buffer.from(`${len}${line}`), 'x');
    } else if (long) block('././@LongLink', Buffer.from(`${name}\0`), 'L');
    block(name, Buffer.from(body || ''), type === 'pax' ? '0' : type);
  }
  return Buffer.concat([...out, Buffer.alloc(1024)]);
}

// names lists the entries of a zip from its directory at the end
function names(b) {
  const out = [], end = b.lastIndexOf(Buffer.from([0x50, 0x4b, 5, 6]));
  for (let at = b.readUInt32LE(end + 16), i = b.readUInt16LE(end + 10); i > 0; i--) {
    const n = b.readUInt16LE(at + 28);
    out.push(b.subarray(at + 46, at + 46 + n).toString());
    at += 46 + n + b.readUInt16LE(at + 30) + b.readUInt16LE(at + 32);
  }
  return out;
}

module.exports = { zip, tar, names };
