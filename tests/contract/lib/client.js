// One HTTP request with nothing added or followed.
'use strict';
const http = require('http');
const { parse } = require('./json');

// Every request a scenario makes, for coverage.js
const trace = [];
const kind = (h) => (h.Authorization ? 'token' : h.Cookie || h['X-NAS-SID'] ? 'session' : 'nobody');

function request({ port, method = 'GET', path, headers = {}, body, timeout = 30000, host = '127.0.0.1' }) {
  return new Promise((resolve, reject) => {
    const h = { Host: 'nas.test:8080', ...headers };
    if (body !== undefined) h['Content-Length'] = Buffer.byteLength(body);
    const req = http.request({ host, port, method, path, headers: h, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('error', reject);
      res.on('end', () => {
        const raw = Buffer.concat(chunks), out = { status: res.statusCode, headers: res.headers, raw };
        try {
          if (raw.length && /^application\/json/.test(res.headers['content-type'] || '')) {
          out.text = raw.toString('utf8');
          out.exact = parse(out.text);
          out.json = JSON.parse(out.text);
        }
        } catch (e) { reject(new Error(`${method} ${path}: ${e.message}: ${raw.subarray(0, 200)}`)); return; }
        trace.push({ method, path, status: out.status, code: out.json && out.json.error ? out.json.error.code : '', as: kind(headers), via: headers['X-DC-Via'] || '' });
        resolve(out);
      });
    });
    req.setTimeout(timeout, () => req.destroy(new Error(`no answer within ${timeout} ms: ${method} ${path}`)));
    req.on('error', reject);
    if (body !== undefined) req.write(body);
    req.end();
  });
}

// multipart builds a form. parts: [name, value] or [name, Buffer, filename]
function multipart(parts) {
  const b = '----contract', out = [];
  for (const [name, value, filename] of parts) {
    out.push(Buffer.from(`--${b}\r\nContent-Disposition: form-data; name="${name}"${filename !== undefined ? `; filename="${filename}"\r\nContent-Type: application/octet-stream` : ''}\r\n\r\n`));
    out.push(Buffer.isBuffer(value) ? value : Buffer.from(value), Buffer.from('\r\n'));
  }
  out.push(Buffer.from(`--${b}--\r\n`));
  return { type: `multipart/form-data; boundary=${b}`, body: Buffer.concat(out) };
}

// stream opens an event stream and collects what comes until it is closed.
function stream({ port, path, headers = {} }) {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, path, headers: { Host: 'nas.test:8080', ...headers }, agent: false }, (res) => {
      const s = { status: res.statusCode, headers: res.headers, ended: false, body: '', text: () => s.body, close: () => req.destroy() };
      res.setEncoding('utf8');
      res.on('data', (c) => { s.body += c; });
      res.on('end', () => { s.ended = true; });
      res.on('error', () => {});
      trace.push({ method: 'GET', path, status: res.statusCode, code: '', as: kind(headers), via: '' });
      resolve(s);
    });
    req.on('error', reject);
    req.end();
  });
}

module.exports = { request, multipart, stream, trace };
