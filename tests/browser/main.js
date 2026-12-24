// Goes through the whole web interface in three browsers (see run.sh).
'use strict';
const fs = require('fs'), http = require('http');
const lib = '/contract/lib/';
const nas = require(`${lib}nas`), torrents = require(`${lib}torrents`);
const { Dcd } = require(`${lib}dcd`), { request, multipart } = require(`${lib}client`);
const playwright = require('playwright');

const PORT = 18780, WEB = 8080, FILES = 8898, PAGE = `http://localhost:${WEB}/DownloadCenter/`, API = '/DownloadCenter/api/v1';
const TABS = ['dl', 'sched', 'users', 'acct', 'search', 'token', 'notify', 'about'];
const ROUTES = ['', '#tasks/done', '#search', ...TABS.map((t) => `#settings/${t}`)];
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));
const problems = [];

// A page of another package, with the colours Deskpane gives its widgets
const DESKPANE = `<!doctype html><title>Deskpane</title><style>
  :root { color-scheme: light dark; --dp-widget-pad: 14px; --dp-fg: light-dark(#111, #eee); --dp-fg-2: light-dark(#555, #aaa); --dp-fg-3: #888; --dp-accent: #0a6cff; --dp-accent-fg: #fff;
    --dp-accent-text: light-dark(#0050c8, #7ab4ff); --dp-success-text: light-dark(#1a7f37, #6fdd8b); --dp-danger-text: light-dark(#b42318, #ff9a90); }
  body { display: flex; gap: 20px; font: 14px system-ui; background: light-dark(#dde6f2, #1c2430); } body > * { display: block; height: 158px; border-radius: 22px; background: light-dark(#fffa, #0006); overflow: hidden; }
</style><body>`;

// ---- what QTS's web server does: the pages of the package, with the headers
// only it can send, and the sign-in
function qts(dcd) {
  const answer = (o) => `<?xml version="1.0" encoding="UTF-8" ?>\n<QDocRoot version="1.0">\n${Object.entries(o).map(([k, v]) => `<${k}><![CDATA[${v}]]></${k}>`).join('')}\n</QDocRoot>`;
  return http.createServer((q, r) => {
    if (q.url === '/Deskpane/') { r.writeHead(200, { 'Content-Type': 'text/html' }); r.end(DESKPANE); return; }
    if (!q.url.startsWith('/DownloadCenter')) {
      let body = '';
      q.on('data', (d) => { body += d; }).on('end', () => {
        const f = new URLSearchParams(`${q.url.split('?')[1] || ''}&${body}`), who = f.get('user') || (/^sid-([a-z]+)$/.exec(f.get('sid') || '') || [])[1];
        r.setHeader('Content-Type', 'text/xml');
        r.end(answer(nas.ACCOUNTS.some((a) => a.name === who) ? { authPassed: 1, authSid: `sid-${who}`, username: who, pw_status: 0 } : { authPassed: 0 }));
      });
      return;
    }
    const headers = { ...q.headers, 'x-dc-auth': dcd.secret, 'x-dc-remote': '10.77.0.9', 'x-dc-scheme': 'http', 'x-forwarded-host': q.headers.host };
    const up = http.request({ host: '127.0.0.1', port: PORT, method: q.method, path: q.url, headers }, (a) => { r.writeHead(a.statusCode, a.headers); a.pipe(r); });
    up.on('error', () => r.destroy());
    r.on('close', () => up.destroy());
    q.pipe(up);
  });
}

// ---- something of everything in the list
const PICTURE = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
const SOUND = (() => { const b = Buffer.alloc(44 + 16000, 128); b.write('RIFF'); b.writeUInt32LE(36 + 16000, 4); b.write('WAVEfmt ', 8); b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22); b.writeUInt32LE(8000, 24); b.writeUInt32LE(8000, 28); b.writeUInt16LE(1, 32); b.writeUInt16LE(8, 34); b.write('data', 36); b.writeUInt32LE(16000, 40); return b; })();
const THINGS = { 'picture.png': PICTURE, 'sound.wav': SOUND, 'notes.txt': Buffer.from('some text\n'.repeat(50)), 'page.html': Buffer.from('<title>x</title><script>document.title="ran"</script>') };

async function fill() {
  const headers = { Cookie: 'NAS_SID=sid-admin', 'X-Requested-With': 'XMLHttpRequest' };
  const call = async (method, path, json, form) => {
    const f = form && multipart(form), h = { ...headers, 'Content-Type': f ? f.type : 'application/json' };
    const r = await request({ port: WEB, method, path: API + path, headers: h, body: f ? f.body : json && JSON.stringify(json) });
    if (r.status !== 200) throw new Error(`${method} ${path}: ${r.status} ${r.text}`);
    return r.json;
  };
  for (const name of Object.keys(THINGS)) await call('POST', '/tasks', { source: `http://127.0.0.1:${FILES}/${name}` });
  await call('POST', '/tasks', { source: `http://127.0.0.1:${FILES}/slow.iso` });
  await call('POST', '/tasks', { source: `http://127.0.0.1:${FILES}/missing.zip` });
  await call('POST', '/tasks', { source: `http://127.0.0.1:${FILES}/waits.bin`, start: false });
  await call('POST', '/tasks', { source: `magnet:?xt=urn:btih:${'c9'.repeat(20)}&dn=A%20magnet%20link` });
  const T = torrents.make({ name: 'A torrent', files: [['one.mkv', 3e6], ['sub/two.srt', 2000], ['three.txt', 100]] });
  await call('POST', '/tasks/torrent', null, [['file', T.bytes, 'a.torrent'], ['start', 'false']]);
  for (let n = 0; ; n++) {
    const { tasks } = await call('GET', '/tasks');
    if (tasks.filter((t) => t.state === 'done').length === Object.keys(THINGS).length && tasks.some((t) => t.state === 'error')) return;
    if (n > 200) throw new Error(`the list is not as it should be: ${JSON.stringify(tasks.map((t) => [t.name, t.state]))}`);
    await sleep(100);
  }
}

// ---- one browser
// Buttons of the window in front, else of the page: name, how many before it
// have the same one, and whether it destroys something
const buttons = (page) => page.evaluate(() => {
  const windows = [...document.querySelectorAll('[role=dialog]')], top = windows[windows.length - 1] || document;
  const seen = {}, out = [];
  for (const b of top.querySelectorAll('button')) {
    const r = b.getBoundingClientRect();
    if (!r.width || !r.height || b.disabled || getComputedStyle(b).visibility === 'hidden') continue;
    const name = (b.getAttribute('aria-label') || b.textContent || b.title || '').replace(/\d+/g, '#').replace(/\s+/g, ' ').trim().slice(0, 60), n = seen[name] = (seen[name] || 0) + 1;
    out.push({ name, n, danger: /\bdan\b/.test(b.className) });
  }
  return { windows: windows.length, list: out };
});
async function press(page, { name, n }) {
  const b = await page.evaluateHandle(([name, n]) => {
    const windows = [...document.querySelectorAll('[role=dialog]')], top = windows[windows.length - 1] || document;
    let k = 0;
    for (const b of top.querySelectorAll('button')) {
      const r = b.getBoundingClientRect(), own = (b.getAttribute('aria-label') || b.textContent || b.title || '').replace(/\d+/g, '#').replace(/\s+/g, ' ').trim().slice(0, 60);
      if (r.width && r.height && !b.disabled && getComputedStyle(b).visibility !== 'hidden' && own === name && ++k === n) return b;
    }
    return null;
  }, [name, n]);
  const e = b.asElement();
  if (!e) return false;
  // Under something else, or gone meanwhile: as from the keyboard
  await e.click({ timeout: 1500 }).catch(() => e.evaluate((x) => x.click()).catch(() => {}));
  await sleep(250);
  return true;
}

async function session(browser, kind, options, language = 'ENG') {
  const context = await browser.newContext({ viewport: { width: 1280, height: 820 }, timezoneId: 'Asia/Taipei', ...options });
  await context.addCookies([['nas_lang', language], ['NAS_SID', 'sid-admin'], ['NAS_USER', 'admin']].map(([name, value]) => ({ name, value, domain: 'localhost', path: '/' })));
  await context.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (e) => { console.error(`POLICY ${e.violatedDirective} ${e.blockedURI} ${e.sourceFile}:${e.lineNumber} ${e.sample}`); });
  });
  const page = await context.newPage(), at = { step: '' };
  const wrong = (what) => { const line = `${kind}: ${at.step}: ${what}`; if (!problems.includes(line)) { problems.push(line); console.log(`  ${line}`); } };
  page.on('pageerror', (e) => wrong(`${e.message} ${(e.stack || '').split('\n')[1] || ''}`));
  // To take a picture in WebKit, Playwright puts a style of its own into the page
  const shoot = async (path) => {
    if (!fs.existsSync('/out')) return;
    at.picture = true;
    await page.screenshot({ path });
    // What the page says about it comes later
    await sleep(kind === 'webkit' ? 500 : 0);
    at.picture = false;
  };
  const isOurs = (text) => !(kind === 'webkit' && at.picture && /style-src/.test(text));
  page.on('console', (m) => { if (m.type() === 'error' && isOurs(m.text()) && !/Failed to load resource|the server responded with a status/.test(m.text())) wrong(m.text().slice(0, 300)); });
  page.on('response', (r) => { if (r.status() >= 500 && r.status() !== 503 && r.status() !== 502) wrong(`${r.status()} for ${r.url()}`); });
  const open = async (route) => {
    // Signed out by a button before
    await context.addCookies([{ name: 'NAS_SID', value: 'sid-admin', domain: 'localhost', path: '/' }]);
    await page.goto('about:blank');
    await page.goto(PAGE + route, { waitUntil: 'load' });
    await page.waitForSelector('.launch, .tabs, .lhead, .setidx, .sr-input', { timeout: 15000 }).catch(() => wrong('the page stays empty'));
    await sleep(350);
  };
  return { context, page, at, wrong, open, shoot };
}

async function signIn(browser, kind) {
  const s = await session(browser, kind, {});
  s.at.step = 'sign-in';
  await s.context.clearCookies();
  await s.page.goto(PAGE);
  await s.page.fill('#lUser', 'admin');
  await s.page.fill('#lPass', 'a password');
  await s.page.click('button[type=submit]');
  // The terms of use come first
  await s.page.waitForSelector('[role=dialog]', { timeout: 15000 });
  const agree = (await buttons(s.page)).list.pop();
  await press(s.page, agree);
  for (let n = 0; n < 5 && (await buttons(s.page)).windows; n++) await press(s.page, (await buttons(s.page)).list[0]);
  await s.page.waitForSelector('.launch', { timeout: 15000 });
  await s.page.reload();
  await s.page.waitForSelector('.launch', { timeout: 15000 });
  if ((await buttons(s.page)).windows) s.wrong('the terms are shown again');
  await s.context.close();
}

async function everyButton(browser, kind) {
  const s = await session(browser, kind, {}), done = new Set();
  let pressed = 0;
  for (const route of ROUTES) {
    s.at.step = route || '#';
    await s.open(route);
    for (const first of (await buttons(s.page)).list) {
      // The frame around the page is the same everywhere; rows are alike
      const id = first.name;
      if (first.n > 2 || done.has(id + first.n)) continue;
      done.add(id + first.n);
      s.at.step = `${route || '#'} › ${first.name}`;
      await s.open(route);
      if (!await press(s.page, first)) continue;
      pressed++;
      const { windows, list } = await buttons(s.page);
      if (!windows) continue;
      for (const second of list) {
        if (second.danger || second.n > 2 || done.has(`${id}/${second.name}${second.n}`)) continue;
        done.add(`${id}/${second.name}${second.n}`);
        s.at.step = `${route || '#'} › ${first.name} › ${second.name}`;
        await s.open(route);
        if (await press(s.page, first) && await press(s.page, second)) pressed++;
      }
    }
  }
  await s.context.close();
  return pressed;
}

// Every page once more as others see it, with pictures when asked for
async function looks(browser, kind) {
  for (const [name, options, language] of [
    ['wide-light', { colorScheme: 'light' }, 'ENG'], ['wide-dark', { colorScheme: 'dark' }, 'TCH'],
    ['narrow-light', { colorScheme: 'light', viewport: { width: 390, height: 844 }, hasTouch: true }, 'TCH'], ['narrow-dark', { colorScheme: 'dark', viewport: { width: 390, height: 844 }, hasTouch: true }, 'GER'],
  ]) {
    const s = await session(browser, kind, options, language);
    const picture = async (what) => {
      await s.shoot(`/out/${kind}-${name}-${what}.png`);
      const wide = await s.page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (wide > 1) s.wrong(`${what} is ${wide} pixels wider than the window`);
    };
    for (const route of ROUTES) {
      s.at.step = `${name} ${route || '#'}`;
      await s.open(route);
      await picture(route.replace(/\W+/g, '-').replace(/^-/, '') || 'tasks');
    }
    s.at.step = `${name}, adding`;
    await s.open('');
    await s.page.click(options.viewport ? '.fab' : '.launch');
    await sleep(500);
    await picture('add');
    s.at.step = `${name}, details`;
    const id = await s.page.evaluate(() => window.DC.S.tasks.find((t) => t.name === 'A torrent').id);
    await s.open(`#task/${id}`);
    await s.page.waitForSelector('.drawer', { timeout: 5000 }).catch(() => s.wrong('the details do not open'));
    await sleep(500);
    await picture('details');
    await s.context.close();
  }
}

// The widget that adds downloads, as Deskpane puts it into its own page
async function widget(browser, kind) {
  for (const [name, options, language, added, known] of [['light', { colorScheme: 'light' }, 'ENG', 'Added', 'Already in the list'], ['dark', { colorScheme: 'dark' }, 'TCH', '已加入', '已在清單中']]) {
    const s = await session(browser, kind, options, language);
    s.at.step = `widget, ${name}`;
    await s.page.goto(`http://localhost:${WEB}/Deskpane/`);
    await s.page.evaluate(async () => {
      await import('/DownloadCenter/widgets/add.js');
      window.opened = [];
      for (const [size, width] of [['s', 158], ['m', 338]]) {
        const w = document.createElement('downloadcenter-add');
        Object.assign(w, { id: size }).style.width = `${width}px`;
        document.body.append(w);
        w.ctx = { v: 1, id: size, type: 'qpkg:DownloadCenter/add', size, shell: 'desktop', config: { start: false }, lang: 'en', dark: false, visible: true, preview: false, user: { name: 'admin', admin: true }, open: (path) => window.opened.push(path) };
      }
    });
    const result = (size) => s.page.locator(`#${size} .res`).first();
    const says = async (size, what) => { await result(size).filter({ hasText: what }).waitFor({ timeout: 10000 }).catch(async () => s.wrong(`${size} does not say "${what}" but "${await s.page.locator(`#${size}`).innerText()}"`)); };
    const link = `http://127.0.0.1:${FILES}/${kind}-${name}.bin`;
    await s.page.fill('#s input', link);
    await s.page.press('#s input', 'Enter');
    await says('s', added);
    await s.page.fill('#m input', link);
    await s.page.click('#m button.add');
    await says('m', known);
    await result('m').click();
    const torrent = torrents.make({ name: `${kind} ${name}`, files: [['a.bin', 30000]] });
    await s.page.evaluate(([bytes, name]) => {
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array(bytes)], name));
      for (const type of ['dragenter', 'dragover', 'drop']) document.getElementById('m').dispatchEvent(new DragEvent(type, { dataTransfer: data, bubbles: true, cancelable: true }));
    }, [[...torrent.bytes], 'x.torrent']);
    await says('m', torrent.name);
    for (const w of await s.page.evaluate(() => [...document.querySelectorAll('downloadcenter-add')].filter((w) => w.scrollWidth > w.clientWidth).map((w) => w.id))) s.wrong(`${w}: a long name is wider than the widget`);
    await s.shoot(`/out/${kind}-widget-${name}.png`);
    const list = (await request({ port: WEB, path: `${API}/tasks`, headers: { Cookie: 'NAS_SID=sid-admin' } })).json, task = list.tasks.find((t) => t.name === `${kind}-${name}.bin`);
    const opened = await s.page.evaluate(() => window.opened);
    if (!task || opened.join() !== `/DownloadCenter/#task/${task.id}`) s.wrong(`the result opens ${opened}`);
    if (!list.tasks.some((t) => t.id === torrent.infohash && t.state === 'paused')) s.wrong('the torrent is not in the list');
    await s.context.close();
  }
}

async function main() {
  nas.install();
  const signin = new nas.SignIn();
  nas.reset();
  const dcd = new Dcd('/bundle', PORT);
  dcd.install('/dev/null');
  await signin.start();
  await new Promise((ok) => { qts(dcd).listen(WEB, ok); });
  http.createServer((q, r) => {
    const thing = THINGS[q.url.slice(1)];
    if (thing) { r.writeHead(200, { 'Content-Length': thing.length }); r.end(q.method === 'HEAD' ? undefined : thing); return; }
    if (q.url !== '/slow.iso') { r.writeHead(404); r.end(); return; }
    r.writeHead(200, { 'Content-Length': 5e9 });
    const t = setInterval(() => r.write(Buffer.alloc(20000)), 200);
    r.on('close', () => clearInterval(t)).on('error', () => {});
  }).listen(FILES, '127.0.0.1');
  await dcd.start();
  await fill();
  let failed = false;
  for (const kind of (process.env.BROWSERS || 'chromium,firefox,webkit').split(',')) {
    const t0 = Date.now(), before = problems.length;
    let pressed = 0;
    try {
      const browser = await playwright[kind].launch(kind === 'chromium' ? { args: ['--no-sandbox'] } : {});
      const version = browser.version();
      // Nobody has agreed to anything yet
      await request({ port: WEB, method: 'PUT', path: `${API}/me/prefs`, headers: { Cookie: 'NAS_SID=sid-admin', 'X-Requested-With': 'XMLHttpRequest', 'Content-Type': 'application/json' }, body: '{"notice":0}' });
      await signIn(browser, kind);
      await widget(browser, kind);
      await looks(browser, kind);
      pressed = await everyButton(browser, kind);
      await browser.close();
      console.log(`${problems.length === before ? 'ok  ' : 'FAIL'} ${kind} ${version}: ${pressed} buttons, ${problems.length - before} problems (${Math.round((Date.now() - t0) / 1000)} s)`);
    } catch (e) {
      failed = true;
      console.log(`FAIL ${kind}: ${e.stack}`);
    }
  }
  if (/panicked/.test(dcd.log())) { failed = true; console.log(dcd.log().slice(-3000)); }
  await dcd.stop();
  process.exit(failed || problems.length ? 1 : 0);
}

main().catch((e) => { console.error(e); process.exit(2); });
