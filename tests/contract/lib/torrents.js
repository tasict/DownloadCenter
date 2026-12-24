// Torrents made from scratch: the same bytes, and so the same infohash, on
// every run.
'use strict';
const crypto = require('crypto');

function benc(v) {
  if (Buffer.isBuffer(v)) return Buffer.concat([Buffer.from(`${v.length}:`), v]);
  if (typeof v === 'string') return benc(Buffer.from(v));
  if (typeof v === 'number') return Buffer.from(`i${v}e`);
  if (Array.isArray(v)) return Buffer.concat([Buffer.from('l'), ...v.map(benc), Buffer.from('e')]);
  const parts = [Buffer.from('d')];
  for (const k of Object.keys(v).sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)))) {
    if (v[k] !== undefined) parts.push(benc(k), benc(v[k]));
  }
  return Buffer.concat([...parts, Buffer.from('e')]);
}

const sha1 = (b) => crypto.createHash('sha1').update(b).digest();

// data returns size bytes that depend on the name only.
function data(name, size) {
  const key = sha1(`contract:${name}`).subarray(0, 16);
  return crypto.createCipheriv('aes-128-ctr', key, Buffer.alloc(16)).update(Buffer.alloc(size));
}

// make builds a v1 torrent. files: [[path, size or Buffer], ...]; one entry
// with an empty path is a single-file torrent.
function make({ name, files, piece = 16384, announce, tiers, webseeds, comment, isPrivate, source }) {
  const parts = files.map(([p, s]) => ({ path: p, body: Buffer.isBuffer(s) ? s : data(`${name}/${p}`, s) }));
  const all = Buffer.concat(parts.map((p) => p.body));
  const pieces = [];
  for (let o = 0; o < all.length; o += piece) pieces.push(sha1(all.subarray(o, o + piece)));
  const info = { name, 'piece length': piece, pieces: Buffer.concat(pieces), private: isPrivate ? 1 : undefined, source };
  const single = parts.length === 1 && parts[0].path === '';
  if (single) info.length = parts[0].body.length;
  else info.files = parts.map((p) => ({ length: p.body.length, path: p.path.split('/') }));
  const meta = { announce, 'announce-list': tiers, 'url-list': webseeds, comment, info };
  return { bytes: benc(meta), infohash: sha1(benc(info)).toString('hex'), name, single, parts };
}

module.exports = { benc, sha1, data, make };
