// What is on the shared folders after a torrent, for the notes of a scenario.
'use strict';
const fs = require('fs');
const { sha1 } = require('./torrents');

// tree lists the files under a folder, with whose they are, how many names they
// have and whether they are what the torrent says. null: there is no such folder.
exports.tree = (dir, T) => {
  const out = {};
  const walk = (p, rel) => {
    for (const n of fs.readdirSync(p).sort()) {
      const s = fs.lstatSync(`${p}/${n}`), key = rel + n, was = T && T.parts.find((x) => x.path === key || (T.single && key === n));
      out[key] = { owner: `${s.uid}:${s.gid}`, mode: (s.mode & 0o7777).toString(8) };
      if (s.isDirectory()) walk(`${p}/${n}`, `${key}/`);
      else Object.assign(out[key], { names: s.nlink, ...(was ? { right: sha1(fs.readFileSync(`${p}/${n}`)).equals(sha1(was.body)) } : {}) });
    }
  };
  if (!fs.existsSync(dir)) return null;
  walk(dir, '');
  return out;
};

// staging names the private folders a torrent has on a volume.
exports.staging = (volume, T) => fs.readdirSync(`${volume}/@DownloadCenterTemp`).filter((n) => n.startsWith(T.infohash)).map((n) => n.replace(T.infohash, '<hash>')).sort();
