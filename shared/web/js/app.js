/* App shell: toolbar, filters, task list, polling and the event stream. Boots last. */
(function(){
	'use strict';
	var DC = window.DC, h = DC.h, add = DC.add, clear = DC.clear, setText = DC.setText, icon = DC.icon, ibtn = DC.ibtn, btn = DC.btn, R = DC.R;
	var app = document.getElementById('app');

	/* ---------- state ---------- */
	var S = DC.S = {me:null, tasks:[], byId:{}, filter:'all', view:'tasks', sel:{}, picking:false, sort:'queue', dir:null, sortAt:0, rank:{},
		stats:null, setTab:'dl', setOpen:false, polling:null, statTimer:null, es:null, live:false};

	var ST = DC.ST = {
		down:{label:DC.t('Downloading'), icon:'down'}, wait:{label:DC.t('Waiting'), icon:'wait'}, pause:{label:DC.t('Paused'), icon:'pause'},
		seed:{label:DC.t('Seeding'), icon:'seed'}, done:{label:DC.t('Completed'), icon:'done'}, check:{label:DC.t('Checking'), icon:'check'},
		move:{label:DC.t('Moving'), icon:'move'}, error:{label:DC.t('Error'), icon:'error'}
	};
	var UI_STATE = {downloading:'down', metadata:'down', queued:'wait', paused:'pause', seeding:'seed', done:'done', checking:'check', moving:'move', error:'error'};
	DC.uiState = function(t){ return UI_STATE[t.state] || 'wait'; };
	var FILTERS = [
		{id:'all', label:DC.t('All'), icon:'all'}, {id:'down', label:DC.t('Downloading'), icon:'down'}, {id:'wait', label:DC.t('Waiting'), icon:'wait'},
		{id:'pause', label:DC.t('Paused'), icon:'pause'}, {id:'seed', label:DC.t('Seeding'), icon:'seed'}, {id:'done', label:DC.t('Completed'), icon:'done'},
		{id:'error', label:DC.t('Error'), icon:'error'}
	];
	/* The filter a task is found under: checking and moving count as downloading, every other state has one of its own */
	function filterOf(t){ var s = DC.uiState(t); return s === 'check' || s === 'move' ? 'down' : s; }
	var KIND_LABEL = DC.KIND_LABEL = {url:DC.t('URL'), torrent:DC.t('Torrent'), magnet:DC.t('Magnet link')};
	var SORTS = [['queue', DC.t('Queue order')], ['status', DC.t('Status')], ['progress', DC.t('Download progress')], ['eta', DC.t('Time left')], ['elapsed', DC.t('Download time')],
		['added', DC.t('Date added')], ['finished', DC.t('Date finished')]];
	var SORT_DIR = {status:1, progress:-1, eta:1, elapsed:-1, added:-1, finished:-1};
	var STATUS_RANK = {error:0, down:1, check:2, move:3, seed:4, wait:5, pause:6, done:7};

	DC.isAdmin = function(){ return !!(S.me && S.me.admin); };
	DC.me = function(){ return S.me ? S.me.user : ''; };
	DC.can = function(scope){ var s = S.me && S.me.scopes, i; if(!s) return true; for(i = 0; i < s.length; i++) if(s[i] === scope) return true; return false; };

	/* ---------- preferences: server copy per user, browser copy for the next paint ---------- */
	DC.savePref = function(k, v){
		var o = {};
		o[k] = v;
		if(S.me){ S.me.prefs = S.me.prefs || {}; S.me.prefs[k] = v; }
		DC.api.put('me/prefs', o, {quiet:true}).then(null, function(){});
	};
	DC.pref = function(k){ return S.me && S.me.prefs ? S.me.prefs[k] : undefined; };
	/* New tasks start from the defaults in /me, read once at sign-in: read them again after the settings change. A new default
	   folder also replaces the folder remembered from the last add, so the new default is what the add window offers. */
	DC.refreshDefaults = function(){
		var old = (S.me && S.me.defaults) || {};
		DC.api.get('me', null, {quiet:true}).then(function(me){
			if(!S.me || !me) return;
			S.me.defaults = me.defaults || {};
			if(S.me.defaults.folder !== old.folder && DC.pref('last_folder')) DC.savePref('last_folder', '');
		}, function(){});
	};

	/* ---------- appearance ---------- */
	var THEMES = [['light', DC.t('Light'), 'sun'], ['dark', DC.t('Dark'), 'moon'], ['auto', DC.t('Auto'), 'auto']];
	function setThemeDOM(v){
		var root = document.documentElement;
		if(v !== 'light' && v !== 'dark') v = 'auto';
		if(v === 'auto') root.removeAttribute('data-theme'); else root.setAttribute('data-theme', v);
		return v;
	}
	function setGlassDOM(v){
		document.documentElement.style.setProperty('--glass-a', (0.3 + v * 0.0065).toFixed(3));
		/* Clear glass is also less blurred, so the level is visible over any content */
		document.documentElement.style.setProperty('--glass-blur', Math.round(4 + v * 0.36) + 'px');
	}
	function applyTheme(v, save){
		v = setThemeDOM(v);
		S.theme = v;
		DC.ls('dc-theme', v);
		if(save && S.me) DC.savePref('theme', v);
	}
	/* Glass translucency, like the iOS 27 slider: 0 = clearest, 100 = most frosted. */
	function applyGlass(v, save){
		S.glass = v;
		setGlassDOM(v);
		DC.ls('dc-glass', v);
		if(save && S.me) DC.savePref('glass', v);
	}
	DC.themeSeg = function(onPick, current){
		var seg = h('div', {'class':'seg', role:'group', 'aria-label':DC.t('Appearance')}), i, cur = current || S.theme;
		for(i = 0; i < THEMES.length; i++){
			seg.appendChild(h('button', {'class':'ib', type:'button', 'aria-pressed':S.theme === THEMES[i][0] ? 'true' : 'false', title:THEMES[i][0] === 'auto' ? DC.t('Follow the device\'s light or dark setting') : null,
				onclick:(function(v){ return function(){
					if(onPick){ setThemeDOM(v); onPick(v); } else applyTheme(v, true);
					var b = seg.children, k; for(k = 0; k < b.length; k++) b[k].setAttribute('aria-pressed', THEMES[k][0] === v ? 'true' : 'false');
				}; })(THEMES[i][0])}, [icon(THEMES[i][2]), THEMES[i][1]]));
		}
		return seg;
	};
	/* Glass level with a live preview: a sample panel over colourful content changes while dragging, and the dimming behind the
	   menu is lifted during the drag so the real sidebar and toolbar show the change too (over the plain page background alone
	   the difference is hard to see). */
	function glassSlider(onPick, current){
		var root = document.documentElement, peekTimer = null, cur = current === undefined ? S.glass : current;
		function peek(){ root.classList.add('glass-peek'); clearTimeout(peekTimer); peekTimer = setTimeout(function(){ root.classList.remove('glass-peek'); }, 900); }
		var pv = h('div', {'class':'glasspv', 'aria-hidden':'true'}, [
			h('div', {'class':'pv-bg'}, [h('b', {text:'ubuntu-24.04.3-desktop-amd64.iso'}), h('b', {text:'Sintel.mp4　62%　9.2 MB/s'}), h('b', {text:'LibreOffice_25.8.1_Linux.tar.gz'})]),
			h('div', {'class':'pv-glass'}, [icon('down'), h('span', {text:DC.t('Glass preview')})])]);
		var solid = false;
		try{ solid = window.matchMedia('(prefers-reduced-transparency: reduce)').matches || !(window.CSS && CSS.supports && (CSS.supports('backdrop-filter', 'blur(1px)') || CSS.supports('-webkit-backdrop-filter', 'blur(1px)'))); }catch(e){}
		return h('div', {'class':'glassbox'}, [pv, solid ? h('p', {'class':'note', text:DC.t('“Reduce transparency” is on in the system, or the browser does not support blur, so the glass is frosted.')}) : null, h('div', {'class':'glassrow'}, [h('span', {text:DC.t('Clear')}), h('input', {type:'range', id:'glassRange', min:'0', max:'100', value:String(cur), 'aria-label':DC.t('Glass transparency'),
			oninput:function(){ if(onPick){ setGlassDOM(+this.value); onPick(+this.value); } else applyGlass(+this.value, false); peek(); },
			onchange:function(){ if(onPick){ setGlassDOM(+this.value); onPick(+this.value); } else applyGlass(+this.value, true); peek(); }}), h('span', {text:DC.t('Frosted')})])]);
	}

	/* ---------- boot ---------- */
	function stopLive(){
		S.live = false;
		clearTimeout(S.polling); clearTimeout(S.statTimer);
		dropRounds(); stopStream();
		DC.login.stopKeepAlive();
		DC.login.stopInput();
		DC.webmcp.stop();
		DC.search.stop();
	}
	DC.onSignedOut = function(){
		if(!S.live && S.me) return;
		var was = !!S.me;
		stopLive(); S.me = null;
		DC.login.show(was ? DC.t('Your sign-in has expired. Sign in again.') : null);
	};
	DC.onNotOnList = function(e){ stopLive(); S.me = null; DC.login.show(e.message); };
	DC.boot = function(){
		stopLive();
		clearTimeout(S.bootTimer);
		DC.api.get('me', null, {quiet:true}).then(function(me){
			S.me = me; S.bootFail = 0;
			/* Another account signed in here: nothing of the one before stays in the list */
			if(S.listOf !== me.user){ S.listOf = me.user; S.tasks = []; S.byId = {}; S.haveTasks = false; S.rates = null; }
			DC.search.begin(me.user);
			var p = me.prefs || {}, sv;
			if(p.theme && p.theme !== S.theme) applyTheme(p.theme, false);
			if(DC.embedded && p.glass !== undefined && +p.glass !== S.glass) applyGlass(+p.glass, false);
			sv = String(p.sort || DC.ls('dc-sort') || 'queue:').split(':');
			S.sort = sv[0] || 'queue'; S.dir = sv[1] ? +sv[1] : null;
			if(!SORT_DIR[S.sort] && S.sort !== 'queue') S.sort = 'queue';
			readRoute(); resetSel();
			build(); renderNav(); renderView();
			S.live = true;
			poll(); pollStats(); stream();
			DC.login.keepAlive();
			DC.login.trackInput();
			DC.webmcp.start();
			loadPortrait();
			DC.track('session'); DC.track('lang_' + DC.lang); DC.track('theme_' + (S.theme || 'auto'));
			DC.track(DC.embedded ? 'layout_embedded' : DC.phone() ? 'layout_phone' : 'layout_desktop');
			/* First use: the usage notice, then (administrators, once after the update that removed it) what replaces the Download
			   Station connection, then (next to the official package) the offer to import its data. An add window a link asked
			   for opens after the notices, in place of the import offer, which waits for the next visit. */
			var firstUse = function(){ DC.v4Notice(function(){ S.firstUse = false; if(S.addLink) openAddLink(); else DC.offerImport(); }); };
			S.firstUse = true;
			if(DC.noticeDue()) DC.showNotice(true, firstUse); else firstUse();
			DC.update.boot();
		}, function(e){
			if(e.code === 'not_on_list') DC.login.show(e.message);
			else if(e.code === 'not_signed_in') DC.login.show();
			else if(e.code === 'unavailable' && Date.now() - (S.bootFail = S.bootFail || Date.now()) < 5 * 60 * 1000) starting();
			else{
				S.bootFail = 0;
				clear(app);
				app.appendChild(h('div', {'class':'login'}, h('div', {'class':'lbox'}, [brand(), h('h1', {text:DC.errText(e)}), btn('retry', DC.t('Retry'), DC.boot, 'pri')])));
			}
		});
	};
	function brand(){ return h('div', {'class':'brand'}, [h('img', {'class':'mark', src:'img/logo.png', alt:''}), 'Download Center']); }
	/* The package does not answer yet (it is starting, or restarting after an update): wait for it and go on by itself,
	   every 3 seconds, for up to 5 minutes */
	function starting(){
		if(!app.querySelector('.login.starting')){
			clear(app);
			app.appendChild(h('div', {'class':'login starting'}, h('div', {'class':'lbox', role:'status'}, [brand(), h('span', {'class':'spinner', 'aria-hidden':'true'}),
				h('h1', {text:DC.t('Download Center is starting…')}), h('p', {'class':'note', text:DC.t('This page continues by itself when it is ready.')}),
				btn('retry', DC.t('Retry'), DC.boot)])));
		}
		S.bootTimer = setTimeout(DC.boot, 3000);
	}

	/* ---------- polling and the event stream ---------- */
	/* The package restarting (App Center, an update started in another browser) or the NAS out of reach: after two failed
	   list reads in a row the page says it is reconnecting; once the list answers again it says so, or reloads when the
	   package came back as another version. The update window explains a restart itself. */
	var RC = {fails:0, el:null, kind:''};
	function reconnecting(e){
		var kind = e && e.code === 'unavailable' ? 'restart' : e && (e.code === 'network' || e.code === 'timeout') ? 'net' : '';
		if(!kind){ RC.fails = 0; return; }
		if(++RC.fails < 2 || DC.update.busy() || (RC.el && RC.kind === kind)) return;
		RC.kind = kind;
		if(!RC.el){ RC.el = h('div', {'class':'reconn', role:'status'}); DC.layer().appendChild(RC.el); }
		add(clear(RC.el), [h('span', {'class':'spinner', 'aria-hidden':'true'}),
			h('span', {text:kind === 'restart' ? DC.t('Download Center is restarting. Reconnecting…') : DC.t('Cannot reach the NAS. Reconnecting…')})]);
	}
	function reconnected(){
		var el = RC.el, was = S.me && S.me.nas && S.me.nas.version;
		/* The package answers again: no need to wait for the event stream's own next try */
		if(RC.fails) stream();
		RC.fails = 0;
		if(!el) return;
		RC.el = null;
		DC.update.health(function(ver){
			if(ver && was && ver !== was){
				add(clear(el), [h('span', {'class':'spinner', 'aria-hidden':'true'}), h('span', {text:DC.t('Updated to {version}; reloading the page…', {version:ver})})]);
				setTimeout(function(){ location.reload(); }, 1500);
				return;
			}
			add(clear(el), [icon('done'), h('span', {text:DC.t('Reconnected')})]);
			setTimeout(function(){ DC.remove(el); }, 2000);
		});
	}
	/* The list is read in rounds: the server gives at most 1000 tasks at a time and says in next where to go on. A round collects its
	   pages and replaces the list once it has all of them, so what two rounds saw never mixes; only while there is no list yet
	   is every page shown as it comes. Answers with an ETag are kept, so an unchanged page costs neither sending nor reading. */
	var PG = {n:0, shown:0, cur:null, kept:{}, soon:false};
	function dropRounds(){ PG.shown = ++PG.n; PG.cur = null; PG.kept = {}; PG.soon = false; }
	function poll(){
		clearTimeout(S.polling); PG.soon = false;
		if(!S.live) return;
		/* One round at a time; asked for again meanwhile, the next one follows at once. One without an answer for 5 seconds is not
		   waited for (the connection may be gone): whichever ends first is shown, and never an older one after a newer one. */
		if(PG.cur && Date.now() - PG.cur.at < 5000){ PG.cur.again = true; return; }
		PG.cur = {n:++PG.n, at:Date.now(), gen:DC.reorder.gen(), list:[], seen:{}, paths:{}, again:false, redo:false};
		readPage(PG.cur, null);
	}
	DC.pollNow = function(){ clearTimeout(S.polling); PG.soon = true; S.polling = setTimeout(poll, 150); };
	function readPage(rd, after){
		var q = after ? {after:after} : null;
		rd.paths['tasks' + DC.api.qs(q)] = true;
		DC.api.get('tasks', q, {kept:PG.kept}).then(function(r){
			var list = r.tasks || [], had = rd.list.length, i;
			if(rd.n <= PG.shown) return;
			rd.at = Date.now();
			reconnected();
			/* Asked for before a move was answered: the order in it is the old one */
			if(rd.gen !== DC.reorder.gen() || DC.reorder.pending()){ endRound(rd); return; }
			for(i = 0; i < list.length; i++) if(!rd.seen[list[i].id]){ rd.seen[list[i].id] = true; rd.list.push(list[i]); }
			/* The task a page starts after was removed meanwhile: the server starts from the top again, which adds nothing */
			if(r.next && rd.list.length > had){
				if(!S.haveTasks && rd.list.length > S.tasks.length) show(rd, r, false);
				readPage(rd, r.next);
				return;
			}
			/* Tasks that changed places between two pages can be missed: read once more rather than drop their rows */
			if(after && r.counts && rd.list.length < r.counts.all && !rd.redo){
				rd.redo = true; rd.list = []; rd.seen = {};
				readPage(rd, null);
				return;
			}
			PG.shown = rd.n;
			for(i in PG.kept) if(PG.kept.hasOwnProperty(i) && !rd.paths[i]) delete PG.kept[i];
			/* The next round is arranged first: an error while drawing must not be the end of the polling */
			endRound(rd);
			show(rd, r, true);
		}, function(e){
			if(rd.n <= PG.shown) return;
			reconnecting(e);
			endRound(rd);
		});
	}
	function show(rd, r, all){
		/* A copy: the page changes its list in place, and the pages kept for the next round must stay as they came */
		setTasks(rd.list.slice(), all);
		S.rates = {down:r.down_rate || 0, up:r.up_rate || 0};
		refresh();
	}
	function endRound(rd){
		if(PG.cur !== rd) return;
		PG.cur = null;
		if(!S.live) return;
		if(rd.again) poll();
		/* A refresh asked for meanwhile keeps its own, earlier time */
		else if(!PG.soon){ clearTimeout(S.polling); S.polling = setTimeout(poll, document.hidden ? 10000 : 2000); }
	}
	function pollStats(){
		clearTimeout(S.statTimer);
		if(!S.live) return;
		DC.api.get('stats').then(function(r){ S.stats = r; renderTop(); }, function(){}).then(function(){
			if(S.live) S.statTimer = setTimeout(pollStats, document.hidden ? 30000 : 5000);
		});
	}
	DC.pollStats = pollStats;
	var EVENT_TYPES = ['task.added', 'task.started', 'task.paused', 'task.resumed', 'task.completed', 'task.seeding_finished', 'task.moved', 'task.failed', 'task.likely_dead',
		'task.removed', 'task.merged', 'task.source_switched', 'queue.idle', 'disk.low', 'schedule.changed', 'engine.down', 'engine.up'];
	/* A connection that breaks is taken up again by the browser itself, but an answer that is no stream (503 while the package
	   restarts) ends it for good: then it is opened anew, after 2 seconds and twice as long each time it fails again */
	var ES = {timer:null, wait:2000};
	function stopStream(){
		clearTimeout(ES.timer); ES.wait = 2000;
		if(S.es){ S.es.close(); S.es = null; }
	}
	function stream(){
		if(!window.EventSource || S.es || !S.live) return;
		clearTimeout(ES.timer);
		var es, i;
		try{ es = S.es = new EventSource(DC.api.url('events/stream')); }catch(e){ S.es = null; return; }
		function on(e){
			var d = null;
			try{ d = JSON.parse(e.data); }catch(x){}
			DC.pollNow();
			if(!d) return;
			if(d.type === 'task.completed' && d.task) DC.toast(DC.t('Download finished: {name}', {name:d.task.name}));
			else if(d.type === 'task.failed' && d.task) DC.toast(DC.t('Download failed: {name}', {name:d.task.name}));
			else if(d.type === 'task.removed' && d.task && d.data && d.data.auto) DC.toast(DC.t('“{name}” removed automatically; files kept', {name:d.task.name}));
			else if(d.type === 'disk.low') DC.toast(DC.t('Not enough free space; tasks downloading to {folder} are paused', {folder:(d.data && d.data.folder) || DC.t('This folder')}));
			else if(d.type === 'schedule.changed') pollStats();
		}
		for(i = 0; i < EVENT_TYPES.length; i++) es.addEventListener(EVENT_TYPES[i], on);
		es.onopen = function(){ if(S.es === es) ES.wait = 2000; };
		es.onerror = function(){
			if(S.es !== es || es.readyState !== 2) return;
			S.es = null;
			ES.timer = setTimeout(stream, ES.wait);
			ES.wait = Math.min(ES.wait * 2, 60000);
		};
	}
	document.addEventListener('visibilitychange', function(){ if(!document.hidden && S.live){ poll(); pollStats(); } });

	/* all: the whole list; otherwise the part of it that has arrived so far */
	function setTasks(list, all){
		var by = {}, i, t, old;
		for(i = 0; i < list.length; i++){
			t = list[i];
			old = S.byId[t.id];
			t._order = old ? old._order : pieceOrder(t.id);
			by[t.id] = t;
		}
		S.tasks = list; S.byId = by; if(all) S.haveTasks = true;
		for(i in S.sel) if(S.sel.hasOwnProperty(i) && !by[i]) delete S.sel[i];
		if(S.openTask && (all || by[S.openTask])) openLinked();
	}
	/* The fragment bar of a torrent lights cells in a stable pseudo-random order per task. */
	function pieceOrder(id){
		var seed = parseInt(String(id).slice(0, 8), 16) % 2147483647 || 7, out = [], i;
		for(i = 0; i < 48; i++){ seed = (seed * 16807) % 2147483647; out.push((seed - 1) / 2147483646); }
		return out;
	}
	DC.task = function(id){ return S.byId[id] || null; };
	DC.upsertTask = function(t){
		if(!t) return;
		var old = S.byId[t.id], i;
		t._order = old ? old._order : pieceOrder(t.id);
		S.byId[t.id] = t;
		for(i = 0; i < S.tasks.length; i++) if(S.tasks[i].id === t.id){ S.tasks[i] = t; refresh(); return; }
		S.tasks.push(t); refresh();
	};

	/* ---------- schedule text in the toolbar ---------- */
	var MODE = {full:DC.t('Full speed'), limited:DC.t('Limited speed'), off:DC.t('Pause')};
	DC.MODE = MODE;
	function schedText(){
		var sc = S.stats && S.stats.schedule, d, now, txt, days = [DC.t('Sun'), DC.t('Mon'), DC.t('Tue'), DC.t('Wed'), DC.t('Thu'), DC.t('Fri'), DC.t('Sat')];
		if(!sc) return '';
		if(!sc.enabled) return DC.t('Full speed');
		txt = MODE[sc.mode] || sc.mode;
		if(sc.next_change){
			d = new Date(sc.next_change * 1000); now = new Date();
			var off = Math.round((new Date(d.getFullYear(), d.getMonth(), d.getDate()) - new Date(now.getFullYear(), now.getMonth(), now.getDate())) / 86400000);
			var at = DC.pad(d.getHours()) + ':00', nm = MODE[sc.next_mode] || '';
			if(off === 0) txt = DC.t('{mode}, {next} from {time}', {mode:txt, time:at, next:nm});
			else if(off === 1) txt = DC.t('{mode}, {next} from tomorrow {time}', {mode:txt, time:at, next:nm});
			else txt = DC.t('{mode}, {next} from {day} {time}', {mode:txt, day:days[d.getDay()], time:at, next:nm});
		}
		return txt;
	}

	/* ---------- layout ---------- */
	function build(){
		var k;
		for(k in R) if(R.hasOwnProperty(k) && k !== 'closeModal') delete R[k];
		clear(app);
		R.spdDn = h('span', {'class':'spd num'});
		R.spdUp = h('span', {'class':'spd num'});
		/* Regular users cannot change the schedule: show it as plain status, not a button. */
		R.sched = DC.isAdmin() ? h('button', {'class':'ib quiet', type:'button', title:DC.t('Edit schedule'), onclick:function(){
			DC.leave(function(){ S.setTab = 'sched'; S.setOpen = true; go('settings'); });
		}}) : h('span', {'class':'quiet static', title:DC.t('Schedule')});
		R.upd = h('button', {'class':'ib quiet upd', type:'button', hidden:true, onclick:function(){ DC.update.offer(); }});
		R.user = h('button', {'class':'ib quiet who', type:'button', 'aria-label':DC.t('Personal settings'), 'aria-haspopup':'dialog', onclick:userMenu}, [R.whoPic = h('span', {'class':'who-pic'}, S.portrait ? h('img', {src:S.portrait, alt:''}) : h('span', {'class':'who-av', 'aria-hidden':'true', text:(DC.me() || '?').charAt(0).toUpperCase()})), h('span', {'class':'who-n', text:DC.me()})]);
		R.top = h('header', {'class':'top'}, [
			h('div', {'class':'brand'}, [h('img', {'class':'mark', src:'img/logo.png', alt:''}), 'Download Center']),
			h('div', {'class':'top-end'}, [R.spdDn, R.spdUp, R.upd, R.sched, R.user, DC.embedded ? ibtn('popout', DC.t('Open in new tab'), function(){ window.open(location.href, '_blank', 'noopener'); }) : null])
		]);
		app.appendChild(R.top);
		R.nav = h('nav', {'class':'nav', 'aria-label':DC.t('Task filter')});
		R.main = h('main');
		app.appendChild(h('div', {'class':'shell'}, [R.nav, R.main]));
		/* Phone: the two destinations and the add button float at the bottom, where the thumb is. */
		R.tabTasks = h('button', {'class':'ib tb', type:'button', onclick:function(){
			if(S.view === 'tasks'){ window.scrollTo(0, 0); return; }
			DC.leave(function(){ resetSel(); go('tasks'); });
		}}, [icon('down', 'still'), h('span', {text:DC.t('Tasks')})]);
		R.tabSet = h('button', {'class':'ib tb', type:'button', onclick:function(){ DC.leave(function(){ S.setOpen = false; go('settings'); }); }}, [icon('gear'), h('span', {text:DC.t('Settings')})]);
		R.tabSearch = h('button', {'class':'ib tb', type:'button', onclick:openSearch}, [icon('search'), h('span', {text:DC.t('Search')})]);
		/* On the search page the tabs fold into one round button back to where the user came from; the search field takes the
		   rest of the bar, above the keyboard */
		R.tabBack = h('button', {'class':'ib tb-back', type:'button', onclick:function(){ DC.leave(function(){ go(S.backTo || 'tasks'); }); }});
		R.tabSlot = h('div', {'class':'tb-slot'});
		app.appendChild(h('nav', {'class':'tabbar', 'aria-label':DC.t('Main')}, [
			h('div', {'class':'tabcap'}, [R.tabTasks, R.tabSearch, R.tabSet]),
			DC.can('tasks:add') ? h('button', {'class':'ib fab', type:'button', 'aria-label':DC.t('Add download'), title:DC.t('Add download'), onclick:function(){ DC.addFlow.openPaste(); }}, icon('plus')) : null,
			R.tabBack, R.tabSlot
		]));
		setTopHeight();
		S.wasPhone = DC.phone();
		renderTop();
	}
	function setTopHeight(){ if(R.top) document.documentElement.style.setProperty('--toph', R.top.offsetHeight + 'px'); }
	function onResize(){
		var p;
		setTopHeight();
		if(!S.me || !R.main) return;
		p = DC.phone();
		if(p !== S.wasPhone){ S.wasPhone = p; renderNav(); renderView(); }
	}
	window.addEventListener('resize', onResize);
	/* iOS keeps fixed sheets under the on-screen keyboard; lift them by the part of the viewport it covers. */
	if(window.visualViewport){
		(function(){
			var vv = window.visualViewport;
			function kb(){ document.documentElement.style.setProperty('--kb', Math.max(0, Math.round(window.innerHeight - vv.height - vv.offsetTop)) + 'px'); }
			vv.addEventListener('resize', kb); vv.addEventListener('scroll', kb);
		})();
	}
	/* Personal menu: a popover under the avatar on wide screens, a sheet on phones. Appearance applies and is kept at once
	   (it is a preference, not a form). Signing out is a quiet row of its own, never a footer button, so Enter or a stray
	   click cannot end the QTS session, and it asks once more. */
	/* The profile picture set in QTS (served through the backend so no session id ends up in an image URL). Without one, the
	   toolbar and the menu show the initial. */
	function loadPortrait(){
		if(!S.me || S.me.via !== 'session') return;
		var url = DC.api.url('me/portrait') + '?u=' + encodeURIComponent(S.me.user), img = new Image();
		img.onload = function(){
			if(!img.naturalWidth) return;
			S.portrait = url;
			if(R.whoPic){ clear(R.whoPic); R.whoPic.appendChild(h('img', {src:url, alt:''})); }
		};
		img.src = url;
	}
	function userMenu(){
		var me = S.me, closeFn;
		var initial = (me.user || '?').charAt(0).toUpperCase();
		var who = h('div', {'class':'me-id'}, [S.portrait ? h('img', {'class':'me-av', src:S.portrait, alt:''}) : h('span', {'class':'me-av', 'aria-hidden':'true', text:initial}), h('div', null, [
			h('b', {text:me.user}),
			h('span', {'class':'note', text:me.admin ? DC.t('Administrator') : DC.t('Regular user')}),
			me.nas && me.nas.hostname ? h('span', {'class':'note', text:DC.t('NAS: {host}', {host:me.nas.hostname})}) : null])]);
		/* Open on phone joins the actions above the footer, on a line of its own; touch devices get none of it */
		var phone = h('div', {'class':'me-phone phoneb'}, DC.phoneButton(true, function(){ closeFn(); }));
		var out = DC.embedded
			? h('div', {'class':'me-out'}, [phone, h('button', {'class':'ib linkish', type:'button', onclick:function(){ closeFn(); window.open(location.href, '_blank', 'noopener'); }}, [icon('popout'), DC.t('Open in new tab')]),
				h('span', {'class':'note', text:DC.t('Inside the QTS desktop, the QTS sign-in is used. To sign out, sign out of QTS.')})])
			: h('div', {'class':'me-out'}, [phone, h('button', {'class':'ib linkish out', type:'button', onclick:function(){
					closeFn();
					DC.confirm(DC.t('Sign out of Download Center?'), 'lock', DC.sentences(DC.t('The sign-in is shared with QTS; QTS in this browser will be signed out too.'), DC.t('If this browser was set to skip 2-step verification, it will ask for it again.')), DC.t('Sign out'), function(){ stopLive(); DC.login.logout(); }, true);
				}}, [icon('lock'), DC.t('Sign out')]),
				h('span', {'class':'note', text:DC.t('This also signs you out of QTS in this browser.')})]);
		closeFn = DC.modal(DC.t('Personal settings'), 'user', [
			who,
			h('h3', {'class':'me-h', text:DC.t('Appearance')}),
			DC.themeSeg(),
			/* Glass level only inside the QTS desktop, where the window sits over the desktop wallpaper; a full tab keeps the default */
			DC.embedded ? [h('h3', {'class':'me-h', text:DC.t('Glass')}), glassSlider()] : null,
			out,
			h('div', {'class':'foot me-foot'}, [h('span', {'class':'num', text:'Download Center ' + ((me.nas && me.nas.version) || '')})].concat(DC.supportLinks()))
		], function(close){
			return DC.phone() ? [btn(null, DC.t('Done'), close, 'pri')] : [];
		}, {anchor:R.user});
	}
	function renderTop(){
		if(!R.spdDn) return;
		var dn = (S.rates && S.rates.down) || (S.stats && S.stats.down_rate) || 0, up = (S.rates && S.rates.up) || (S.stats && S.stats.up_rate) || 0, txt;
		speed(R.spdDn, '↓ ', dn); speed(R.spdUp, '↑ ', up);
		txt = schedText();
		if(R.schedText !== txt){ R.schedText = txt; clear(R.sched); if(txt) add(R.sched, [icon('cal'), h('span', {'class':'ell', text:txt})]); R.sched.hidden = !txt; }
	}
	function speed(el, arrow, v){
		var p = DC.fspeedParts(v);
		if(el.textContent !== arrow + p[0] + p[1]) add(clear(el), [arrow + p[0], h('small', {text:p[1]})]);
	}
	function renderNav(){
		clear(R.nav); R.counts = {}; R.navBtn = {};
		var i, f, c;
		var srch = DC.search.entry(), back = S.backTo === 'settings' ? ['gear', DC.t('Back to Settings')] : ['down', DC.t('Back to Tasks')];
		app.className = 'app v-' + S.view;
		R.tabTasks.classList.toggle('on', S.view === 'tasks');
		R.tabSet.classList.toggle('on', S.view === 'settings');
		R.tabSearch.classList.toggle('on', S.view === 'search');
		R.tabTasks.setAttribute('aria-current', S.view === 'tasks' ? 'page' : 'false');
		R.tabSet.setAttribute('aria-current', S.view === 'settings' ? 'page' : 'false');
		R.tabSearch.setAttribute('aria-current', S.view === 'search' ? 'page' : 'false');
		R.tabSearch.hidden = !srch;
		clear(R.tabBack).appendChild(icon(back[0], 'still'));
		R.tabBack.setAttribute('aria-label', back[1]); R.tabBack.title = back[1];
		for(i = 0; i < FILTERS.length; i++){
			f = FILTERS[i];
			c = h('span', {'class':'cnt num'});
			R.counts[f.id] = c;
			R.navBtn[f.id] = h('button', {'class':'ib nv st-' + f.id + (S.view === 'tasks' && S.filter === f.id ? ' on' : ''), type:'button',
				onclick:(function(id){ return function(){ DC.leave(function(){ S.filter = id; resetSel(); go('tasks'); }); }; })(f.id)}, [icon(f.icon, 'still'), h('span', {text:f.label}), c]);
			R.nav.appendChild(R.navBtn[f.id]);
		}
		R.nav.appendChild(h('div', {'class':'gap'}));
		if(srch) R.nav.appendChild(h('button', {'class':'ib nv nv-srch' + (S.view === 'search' ? ' on' : ''), type:'button', 'aria-current':S.view === 'search' ? 'page' : null,
			title:DC.t('Search ({key})', {key:/Mac|iPhone|iPad/.test(navigator.platform || '') ? '⌘K' : 'Ctrl+K'}), onclick:openSearch}, [icon('search'), h('span', {text:DC.t('Search')})]));
		R.nav.appendChild(h('button', {'class':'ib nv nv-set' + (S.view === 'settings' ? ' on' : ''), type:'button', onclick:function(){ DC.leave(function(){ go('settings'); }); }}, [icon('gear'), h('span', {text:DC.t('Settings')})]));
		renderCounts();
	}
	DC.renderNav = function(){ if(R.nav) renderNav(); };
	/* The search page: from the sidebar, the phone's tab, Ctrl/⌘+K and the add window (DC.search.open) */
	function openSearch(){
		if(S.view === 'search'){ DC.search.focus(); return; }
		DC.leave(function(){ go('search'); DC.search.focus(); });
	}
	DC.openSearch = openSearch;
	/* Empty filters are hidden from the phone's filter strip so the useful ones fit without scrolling. */
	function renderCounts(){
		var n = {all:S.tasks.length}, i, f;
		if(!R.counts) return;
		for(i = 0; i < S.tasks.length; i++){ f = filterOf(S.tasks[i]); n[f] = (n[f] || 0) + 1; }
		for(i = 0; i < FILTERS.length; i++){
			f = FILTERS[i].id;
			setText(R.counts[f], String(n[f] || ''));
			R.navBtn[f].classList.toggle('zero', !n[f] && f !== 'all');
		}
	}
	function go(view){
		/* The phone's search page goes back to the tab it was opened from */
		if(view === 'search' && S.view !== 'search') S.backTo = S.view;
		if(view === 'search' && S.view !== 'search') DC.track('search_open');
		S.dirty = null; S.view = view; DC.detail.close(); renderNav(); renderView(); window.scrollTo(0, 0);
	}
	DC.go = go;
	/* A settings page with unsaved changes sets S.dirty; moving away from it asks first. */
	DC.leave = function(fn){
		if(!S.dirty || !S.dirty()){ S.dirty = null; fn(); return; }
		DC.confirm(DC.t('Discard unsaved changes?'), 'gear', DC.t('This page has changes that are not saved yet. Leaving will undo them.'), DC.t('Discard changes'), function(){ S.dirty = null; fn(); }, true);
	};
	window.addEventListener('beforeunload', function(e){ if(S.dirty && S.dirty()){ e.preventDefault(); e.returnValue = ''; } });
	function renderView(){
		clear(R.main); clear(R.tabSlot); R.rows = {}; R.list = null; R.paintEnd = null;
		if(S.view === 'tasks') viewTasks();
		else if(S.view === 'search') DC.search.view(R.main, R.tabSlot);
		else DC.settings.view(R.main);
		saveRoute();
	}
	DC.renderView = function(){ renderView(); };
	/* The linked task's details stay in the address while they are open (a reload comes back to them) */
	function openLinked(){
		var id = S.openTask;
		S.openTask = null;
		if(S.byId[id]){ DC.detail.open(id); S.linkTask = id; }
		else DC.toast(DC.t('This task is no longer in the list'));
		saveRoute();
	}
	DC.onDetailClosed = function(){ if(S.linkTask){ S.linkTask = null; saveRoute(); } };
	/* Another page of the app in the address while it is open: a Deskpane widget opening a task or a filter in the window
	   that already shows Download Center changes only the part after #. The address written by saveRoute (replaceState)
	   does not come here. */
	window.addEventListener('hashchange', function(){
		/* While the first-use notices are open the window waits for them */
		if(/^#add\//.test(location.hash)){ takeAddLink(); if(S.live && !S.firstUse) openAddLink(); return; }
		if(!S.live) return;
		DC.leave(function(){
			readRoute(); resetSel();
			go(S.view);
			if(S.openTask && S.haveTasks) openLinked();
		});
	});
	/* The page shown is kept in the address (#tasks/down, #settings/notify) so a reload or Open in new tab stays on it. It is
	   replaced, never pushed: Back inside the QTS desktop must not walk through the app's pages. Written after the view has
	   rendered, because settings fall back to Downloads when the tab is not available to this account. */
	/* #add/<text> (the bookmarklet, a magnet link the browser hands over): the text leaves the address at once, so it stays out
	   of the history, and waits in memory until the page is signed in */
	var ADD_MAX = 65536;
	function takeAddLink(){
		var m = /^#add\/([\s\S]*)$/.exec(location.hash), text;
		if(!m) return;
		try{ history.replaceState(history.state, '', location.pathname + location.search); }catch(e){}
		try{ text = decodeURIComponent(m[1]); }catch(e){ S.addLink = {error:DC.t('This link cannot be read.')}; return; }
		S.addLink = text.length > ADD_MAX ? {error:DC.t('This link is too long to add.')} : {text:text};
	}
	/* Filled in, never sent by itself: nothing is added until the person clicks Start download */
	function openAddLink(){
		var l = S.addLink;
		S.addLink = null;
		if(!l || !S.me || !DC.can('tasks:add')) return;
		if(l.error){ DC.toast(l.error); return; }
		DC.track('add_link');
		DC.addFlow.fromLink(l.text);
	}
	function readRoute(){
		var link = /^#task\/([0-9a-f]{40,64})$/.exec(location.hash), m = /^#(tasks|settings|search)(?:\/([a-z]+))?$/.exec(location.hash) || [];
		/* #task/<id> (a link from a Deskpane widget): the task list, then that task's details once the list has arrived */
		if(link){ S.view = 'tasks'; S.filter = 'all'; S.openTask = link[1]; return; }
		S.view = m[1] || 'tasks'; S.filter = 'all';
		/* #search keeps no keyword; an account without the search page lands on the task list */
		if(S.view === 'search' && !DC.search.entry()) S.view = 'tasks';
		if(m[1] === 'tasks' && m[2]) S.filter = filterById(m[2]).id;
		if(m[1] === 'settings'){ S.setOpen = !!m[2]; if(m[2]) S.setTab = m[2]; }
	}
	function saveRoute(){
		var r = S.view === 'settings' ? '#settings' + (S.setOpen || !DC.phone() ? '/' + S.setTab : '') : S.view === 'search' ? '#search' : S.filter !== 'all' ? '#tasks/' + S.filter : '';
		if(S.view === 'tasks' && S.linkTask && DC.detail.current() === S.linkTask) r = '#task/' + S.linkTask;
		if(location.hash === r) return;
		try{ history.replaceState(history.state, '', location.pathname + location.search + r); }catch(e){}
	}

	/* ---------- tasks view ---------- */
	function viewTasks(){
		R.lhead = h('div', {'class':'lhead'});
		/* The name filter is built once per visit to the list and kept while the head re-renders, so it keeps focus and caret */
		R.find = h('input', {type:'search', id:'nameFilter', value:S.find || '', placeholder:DC.t('Filter by name'), 'aria-label':DC.t('Filter by name'), autocomplete:'off', spellcheck:'false',
			oninput:function(){
				S.find = this.value.replace(/^\s+|\s+$/g, '');
				if(S.find && !S.findSeen){ S.findSeen = true; DC.track('name_filter'); }
				S.sortAt = 0;
				renderList();
			},
			onkeydown:function(e){ if(e.key === 'Escape' && this.value){ e.stopPropagation(); this.value = ''; S.find = ''; renderList(); } }});
		R.findBox = h('div', {'class':'lfind'}, [icon('search'), R.find]);
		R.lhead.appendChild(R.findBox);
		R.list = h('div', {'class':'list', role:'list'});
		R.launch = null;
		if(DC.can('tasks:add')){
			/* One pill opens the add window; '/' and pasting a link on the task list do the same */
			R.launch = h('button', {'class':'launch', type:'button', 'aria-haspopup':'dialog', title:DC.t('Add download (/)'), onclick:function(){ DC.addFlow.compose(); }}, [
				h('span', {'class':'lk', 'aria-hidden':'true'}, [icon('link'), icon('magnet'), icon('torrent')]),
				h('span', {'class':'lplus'}, icon('plus')), h('span', {'class':'ltxt', text:DC.t('Add download')})]);
		}
		add(R.main, [R.lhead, R.list]);
		renderList();
	}
	function filterById(id){ for(var i = 0; i < FILTERS.length; i++) if(FILTERS[i].id === id) return FILTERS[i]; return FILTERS[0]; }
	function sortVal(t){
		var s = DC.uiState(t);
		if(S.sort === 'status') return STATUS_RANK[s];
		if(S.sort === 'progress') return t.progress;
		if(S.sort === 'eta') return s === 'down' && t.eta > 0 ? t.eta : Infinity;
		if(S.sort === 'added') return t.created_at || 0;
		/* Tasks still downloading have no finish time and stay last either way */
		if(S.sort === 'finished') return t.finished_at || Infinity;
		return t.active_secs || 0;
	}
	/* Live values change every second, so a sorted list is re-ordered at most every 10 s to keep rows from jumping under the pointer. */
	/* The name filter: part of the name, any case */
	function named(t, q){ return !q || String(t.name || '').toLowerCase().indexOf(q) >= 0; }
	function visible(){
		var f = filterById(S.filter).id, out = [], keys = [], i, t, now = Date.now(), dir, q = (S.find || '').toLowerCase(), queue = S.sort === 'queue', fresh;
		fresh = !queue && (!S.sortAt || now - S.sortAt > 10000);
		for(i = 0; i < S.tasks.length; i++){
			t = S.tasks[i];
			if((f !== 'all' && filterOf(t) !== f) || !named(t, q)) continue;
			/* Sorted with its place in the queue, which decides between equal ones */
			if(queue) out.push(t); else keys.push({t:t, i:i, v:fresh ? sortVal(t) : S.rank[t.id] === undefined ? 1e6 + i : S.rank[t.id]});
		}
		if(queue) return out;
		dir = fresh ? S.dir || SORT_DIR[S.sort] : 1;
		keys.sort(function(a, b){
			if(a.v === b.v) return a.i - b.i;
			if(fresh && (a.v === Infinity || b.v === Infinity)) return a.v === Infinity ? 1 : -1;
			return a.v < b.v ? -dir : dir;
		});
		for(i = 0; i < keys.length; i++) out.push(keys[i].t);
		if(fresh){
			S.rank = {}; S.sortAt = now;
			for(i = 0; i < out.length; i++) S.rank[out[i].id] = i;
		}
		return out;
	}
	DC.visibleTasks = function(){ return visible(); };
	function setSort(key, dir){
		if(key !== S.sort) DC.track('sort_' + key);
		S.sort = key; S.dir = dir || null; S.sortAt = 0;
		var v = key + ':' + (dir || '');
		DC.ls('dc-sort', v);
		DC.savePref('sort', v);
		renderList();
	}
	function dirTip(dir){
		if(S.sort === 'status') return dir > 0 ? DC.t('Needs attention first; click to reverse') : DC.t('Completed first; click to reverse');
		if(S.sort === 'added' || S.sort === 'finished') return dir > 0 ? DC.t('Oldest first; click for newest first') : DC.t('Newest first; click for oldest first');
		return dir > 0 ? DC.t('Smallest first; click for largest first') : DC.t('Largest first; click for smallest first');
	}
	function selIds(){ var out = [], k; for(k in S.sel) if(S.sel.hasOwnProperty(k) && S.sel[k]) out.push(k); return out; }
	function idsOf(v){ var a = [], i; for(i = 0; i < v.length; i++) a.push(v[i].id); return a; }
	/* Whether the list still shows exactly these tasks, in this order */
	function shown(v){
		var ids = R.shown || [], i;
		if(ids.length !== v.length) return false;
		for(i = 0; i < v.length; i++) if(v[i].id !== ids[i]) return false;
		return true;
	}
	/* S.anchor is the task clicked last: where a Shift-click range starts */
	function resetSel(){ S.sel = {}; S.picking = false; S.anchor = null; }
	function endPick(){ resetSel(); renderList(); }
	/* Checks or clears one task; with range, every task shown between the one clicked last and this one, in the order on screen
	   (the list may be due for re-sorting, so not the order visible() would give now) */
	function pick(id, on, range){
		var ids = [], rows = R.list ? R.list.children : [], a = -1, b = -1, i, k, r;
		if(range && S.anchor && S.anchor !== id){
			for(i = 0; i < rows.length; i++){
				k = rows[i].getAttribute('data-id');
				if(!k) continue;
				if(k === S.anchor) a = ids.length;
				if(k === id) b = ids.length;
				ids.push(k);
			}
		}
		if(a >= 0 && b >= 0){
			if(a > b){ i = a; a = b; b = i; }
			for(i = a; i <= b; i++) S.sel[ids[i]] = on;
			DC.track('pick_range');
		}else S.sel[id] = on;
		S.anchor = id;
		for(k in R.rows) if(R.rows.hasOwnProperty(k)){ r = R.rows[k]; r.cb.checked = !!S.sel[k]; r.el.classList.toggle('sel', r.cb.checked); }
		renderHead();
	}
	function pickAll(v, all){
		S.sel = {};
		if(!all){ for(var k = 0; k < v.length; k++) S.sel[v[k].id] = true; DC.track('pick_all'); }
		S.picking = true; renderList();
	}
	/* Selecting: Select beside the sort menu, a checkbox (shown on hover on wide screens), a long press, or Ctrl/⌘-click enters it, and
	   a click on a row then checks it. Wide screens show a bar with Select all in place of the title; on phones the bar moves to the
	   bottom with labelled buttons, and the title row offers Select all and Done. */
	function renderHead(){
		var ids = selIds(), f = filterById(S.filter), v = visible(), picking = ids.length > 0 || !!S.picking, none = !ids.length, all, i, sel, dir, c, n;
		/* Everything but the name filter, which stays in place (moving a focused field would drop its focus) */
		for(c = R.lhead.firstChild; c; c = n){ n = c.nextSibling; if(c !== R.findBox) R.lhead.removeChild(c); }
		R.findBox.hidden = picking;
		/* The order can only be changed on the whole queue: not while the name filter hides part of it */
		S.canOrder = S.sort === 'queue' && !S.find;
		R.list.classList.toggle('selecting', picking);
		R.list.classList.toggle('qsort', S.canOrder);
		app.classList.toggle('picking', picking);
		function bb(name, label, fn, cls){ return h('button', {'class':'ib sq bb' + (cls ? ' ' + cls : ''), type:'button', 'aria-label':label, title:label, disabled:none, onclick:fn}, [icon(name), h('span', {text:label})]); }
		if(picking){
			all = v.length > 0 && ids.length === v.length;
			R.lhead.appendChild(h('div', {'class':'selhead'}, [
				h('button', {'class':'ib linkish', type:'button', onclick:function(){ pickAll(v, all); }}, all ? DC.t('Select none') : DC.t('Select all')),
				h('b', {'class':'num', text:none ? DC.t('Select tasks') : DC.t('{n} selected', {n:ids.length})}),
				h('button', {'class':'ib linkish done-b', type:'button', onclick:endPick}, DC.t('Done'))
			]));
			R.lhead.appendChild(h('div', {'class':'bulk', role:'toolbar', 'aria-label':DC.t('Batch actions')}, [
				h('button', {'class':'ib linkish selall', type:'button', onclick:function(){ pickAll(v, all); }}, all ? DC.t('Select none') : DC.t('Select all')),
				h('b', {text:DC.t('{n} selected', {n:ids.length})}),
				DC.can('tasks:control') ? bb('play', DC.t('Start'), function(){ bulk('resume'); }) : null,
				DC.can('tasks:control') ? bb('hold', DC.t('Pause'), function(){ bulk('pause'); }) : null,
				S.canOrder && DC.can('tasks:control') ? bb('up', DC.t('Move up'), function(){ bulk('up'); }) : null,
				S.canOrder && DC.can('tasks:control') ? bb('dn', DC.t('Move down'), function(){ bulk('down'); }) : null,
				DC.can('tasks:control') && anyTorrent(ids) ? bb('link', DC.t('Add public tracker list'), bulkPublic) : null,
				DC.can('tasks:remove') ? bb('trash', DC.t('Delete'), function(){ askDelete(ids); }, 'dan') : null,
				h('span', {'class':'bx'}, ibtn('close', DC.t('Deselect'), endPick))
			]));
			if(DC.can('tasks:control')){
				if(S.sort !== 'queue') R.lhead.appendChild(h('p', {'class':'dq-off', text:DC.t('To change the download order, sort by “Queue order”.')}));
				else if(S.find) R.lhead.appendChild(h('p', {'class':'dq-off', text:DC.t('To change the download order, clear the name filter.')}));
				else if(DC.phone()) R.lhead.appendChild(h('p', {'class':'dq-hint'}, [icon('grip'), h('span', {text:DC.t('Press and hold the handle at the right of a task, then drag to change the order.')})]));
			}
			return;
		}
		sel = h('select', {id:'sortKey', 'aria-label':DC.t('Sort by'), onchange:function(){ setSort(this.value, null); }});
		dir = S.dir || SORT_DIR[S.sort];
		for(i = 0; i < SORTS.length; i++) sel.appendChild(h('option', {value:SORTS[i][0], text:SORTS[i][1]}));
		sel.value = S.sort;
		R.lhead.insertBefore(h('h1', {text:f.label}), R.findBox);
		R.lhead.insertBefore(h('span', {'class':'sub num', text:DC.t('{n} tasks', {n:v.length})}), R.findBox);
		add(R.lhead, [
			h('div', {'class':'sorter'}, [h('label', {'for':'sortKey', text:DC.t('Sort')}), sel,
				S.sort === 'queue' ? null : ibtn(dir > 0 ? 'up' : 'dn', dirTip(dir), function(){ setSort(S.sort, -dir); }),
				v.length ? h('button', {'class':'ib pickbtn', type:'button', onclick:function(){ S.picking = true; DC.track('pick_mode'); renderList(); }}, DC.t('Select')) : null,
				/* Every completed task shown, through the usual delete dialog (files kept unless asked, Undo) */
				S.filter === 'done' && v.length && DC.can('tasks:remove') ? h('button', {'class':'ib pickbtn clrbtn', type:'button', onclick:function(){
					var ids = idsOf(visible());
					DC.track('clear_done');
					if(ids.length) askDelete(ids);
				}}, DC.t('Clear completed')) : null]),
			R.launch]);
	}
	/* Keeps existing row nodes so state icons only replay when the state really changes. */
	function renderList(){
		if(!R.list) return;
		DC.reorder.cancel();
		var v = visible(), old = R.rows || {}, keep = {}, i, k, f, r, el, ref;
		renderHead();
		R.shown = idsOf(v);
		if(!v.length){
			clear(R.list); R.rows = {};
			f = filterById(S.filter);
			if(S.find){
				R.list.appendChild(h('div', {'class':'empty'}, [icon('search'), h('b', {text:DC.t('No task names contain “{text}”', {text:S.find})}),
					h('button', {'class':'ib pickbtn', type:'button', onclick:function(){ R.find.value = ''; S.find = ''; renderList(); R.find.focus(); }}, DC.t('Clear filter'))]));
				return;
			}
			R.list.appendChild(h('div', {'class':'empty'}, S.filter === 'all'
				? [icon('down'), h('b', {text:DC.t('No downloads yet')}), DC.phone() ? DC.t('Click + at the bottom right to paste URLs, or choose a .torrent file.') : DC.t('Click “Add download” to paste URLs, or drag .torrent files into this window.')]
				: [icon(f.icon), h('b', {text:DC.t('No tasks in “{filter}”', {filter:f.label})})]));
			return;
		}
		if(R.list.querySelector('.empty')) clear(R.list);
		R.rows = {};
		for(i = 0; i < v.length; i++){
			r = old[v[i].id];
			if(r){ R.rows[v[i].id] = r; r.cb.checked = !!S.sel[v[i].id]; r.el.classList.toggle('sel', r.cb.checked); updateRow(v[i]); }
			else buildRow(v[i]);
			keep[v[i].id] = 1;
		}
		for(k in old) if(old.hasOwnProperty(k) && !keep[k] && old[k].el.parentNode === R.list) R.list.removeChild(old[k].el);
		ref = R.list.firstChild;
		for(i = 0; i < v.length; i++){
			el = R.rows[v[i].id].el;
			if(el === ref) ref = ref.nextSibling;
			else R.list.insertBefore(el, ref);
		}
	}
	DC.renderList = function(){ renderList(); };
	function buildRow(t){
		var r = {id:t.id}, i, press;
		/* A checkbox's click comes after it changed, also from the keyboard */
		r.cb = h('input', {type:'checkbox', 'aria-label':DC.t('Select {name}', {name:t.name}), checked:!!S.sel[t.id], onclick:function(e){ e.stopPropagation(); pick(r.id, this.checked, e.shiftKey && !DC.phone()); }});
		r.ic = h('span', {'class':'sicon'});
		r.bar = h('div', {'class':'bar'});
		r.nameEl = h('b', {text:t.name || t.source});
		r.meta = h('div', {'class':'meta num'});
		r.act = h('div', {'class':'ract'});
		r.el = h('div', {'class':'row', role:'listitem', tabindex:'0', 'data-id':t.id,
			onpointerdown:function(e){ DC.reorder.rowDown(r.id, e); },
			/* With a mouse, Ctrl (⌘ on a Mac, where Ctrl-click is the context menu) checks one more and Shift checks a range */
			onclick:function(e){
				var wide = !DC.phone();
				if(DC.reorder.justDragged()) return;
				if(r.long){ r.long = false; return; }
				if(wide && (e.ctrlKey || e.metaKey || e.shiftKey)){
					if(!S.picking && !selIds().length) DC.track('pick_mode');
					S.picking = true; pick(r.id, !r.cb.checked, e.shiftKey);
					return;
				}
				if(S.picking || selIds().length){ pick(r.id, !r.cb.checked); return; }
				DC.detail.open(r.id);
			},
			/* Shift-click would otherwise highlight the text between the two clicks */
			onmousedown:function(e){ if(e.shiftKey && !DC.phone()) e.preventDefault(); },
			onkeydown:function(e){
				if(e.target !== r.el) return;
				if(e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')){ if(DC.reorder.step(r.id, e.key === 'ArrowUp' ? -1 : 1)) e.preventDefault(); return; }
				if(e.key === 'Enter') DC.detail.open(r.id); if(e.key === ' '){ e.preventDefault(); pick(r.id, !r.cb.checked); } },
			oncontextmenu:function(e){ if(DC.phone()) e.preventDefault(); },
			ontouchstart:function(){ press = setTimeout(function(){ r.long = true; if(DC.phone()){ S.picking = true; DC.track('pick_mode'); } pick(r.id, !r.cb.checked); }, 500); },
			ontouchend:function(){ clearTimeout(press); }, ontouchmove:function(){ clearTimeout(press); }},
			[r.cb, r.ic, h('div', {'class':'rmain'}, [
				h('div', {'class':'rname'}, [r.nameEl, DC.isAdmin() && t.owner !== DC.me() ? h('span', {'class':'owner', text:t.owner}) : null]),
				r.bar, r.meta]), r.act]);
		if(S.sel[t.id]) r.el.classList.add('sel');
		if(S.fresh && S.fresh[t.id]){ r.el.classList.add('arrive'); delete S.fresh[t.id]; }
		R.rows[t.id] = r;
		updateRow(t);
		return r.el;
	}
	/* Opens File Station on the folder the task's data is in right now (the server looks at the disk: the temporary folder
	   while downloading, the destination once moved), with the file selected for single-file tasks.
	   Inside the QTS desktop this is the desktop's own openApp message (the protocol of QMessageClient.js, as the official
	   Download Station used it); in a plain tab the desktop is opened with the same app and config in its URL (the QTS login
	   page passes a= and c= through to main.html the same way). File Station paths are share-relative with a leading slash. */
	DC.openFolder = function(t){
		DC.track('open_folder');
		var framed = DC.embedded && window.parent && window.parent !== window, w = null;
		/* A tab opened when the answer arrives would count as a popup: open it now and point it there afterwards */
		if(!framed) w = window.open('', '_blank');
		DC.api.get('tasks/' + encodeURIComponent(t.id) + '/folder').then(function(r){
			var cfg = {path:'/' + String(r.path || '').replace(/^\/+/, '')}, wid, msg, url;
			if(r.file) cfg.file = r.file;
			if(framed){
				wid = (/[?&]windowId=([^&#]*)/.exec(location.href) || [])[1] || '';
				msg = {CATEGORY:'QTS_DESKTOP', TYPE:'function', FN:'openApp', OPTION:{appId:'fileExplorer', config:cfg}, APP_ID:wid, CALLBACK:'fn_dc' + new Date().getTime()};
				try{ window.parent.postMessage(JSON.stringify(msg), location.protocol + '//' + location.host); return; }catch(e){}
			}
			url = '/cgi-bin/main.html?a=fileExplorer&c=' + encodeURIComponent(JSON.stringify(cfg));
			if(w){ w.opener = null; w.location.href = url; }
			else window.open(url, '_blank', 'noopener');
		}, function(){ if(w) w.close(); });
	};
	/* How long a magnet link has been getting its file list; nothing under a minute */
	function waitText(since){
		var s = DC.elapsed(since);
		return s >= 60 ? DC.t('Waiting for {time}', {time:DC.fspan(s)}) : null;
	}
	DC.waitText = waitText;
	/* Everything updateRow draws of a task, so a row whose signature stayed the same is left alone. A field drawn from now on
	   belongs in here; times drawn relative to now go in as the text they give. */
	function rowSig(t){
		return [S.sort, t.name || t.source, t.proto, t.state, t.user_paused, t.seed_waiting, t.sched_paused, t.wake_time, t.source_health, t.queue_rank,
			t.progress, t.done, t.size, t.down_rate, t.up_rate, t.eta, t.ratio, t.location || t.folder, t.move_to || t.folder, t.error && t.error.message,
			t.state === 'metadata' ? [waitText(t.metadata_since), t.peers, t.peers_known] : '',
			S.sort === 'elapsed' ? t.active_secs : S.sort === 'added' ? DC.ftime(t.created_at) : S.sort === 'finished' ? DC.ftime(t.finished_at) : ''].join('\n');
	}
	/* The cells of a torrent's bar; those lit just now carry a class of their own until the next refresh */
	function paintCells(r, order, frac){
		var cells = r.pieces.children, i, on, c;
		r.lit = false;
		for(i = 0; i < 48; i++){
			on = (order && order[i] < frac) || frac >= 1;
			c = on ? (cells[i].className || !r.primed ? 'on' : 'on new') : '';
			if(c === 'on new') r.lit = true;
			if(cells[i].className !== c) cells[i].className = c;
		}
		r.primed = true;
	}
	function updateRow(t){
		var r = R.rows[t.id], i, frac, pct, s = DC.uiState(t), key, sig;
		if(!r) return;
		frac = s === 'done' ? 1 : Math.max(0, Math.min(1, (t.progress || 0) / 100));
		sig = rowSig(t);
		if(r.sig === sig){ if(r.lit) paintCells(r, t._order, frac); return; }
		r.sig = sig;
		setText(r.nameEl, t.name || t.source);
		/* Bar kind can change when a magnet turns into a torrent with files */
		if(r.barKind !== t.proto){
			clear(r.bar); r.pieces = null; r.fill = null;
			if(t.proto === 'bt'){
				r.pieces = h('div', {'class':'pieces', 'aria-hidden':'true'});
				for(i = 0; i < 48; i++) r.pieces.appendChild(h('i'));
				r.bar.appendChild(r.pieces);
			}else{ r.fill = h('i'); r.bar.appendChild(h('div', {'class':'flow', 'aria-hidden':'true'}, r.fill)); }
			r.barKind = t.proto; r.primed = false; r.lit = false;
		}
		key = s + '|' + (t.user_paused ? 1 : 0) + (s === 'seed' && t.seed_waiting ? '|w' : '');
		if(r.state !== key){
			r.el.className = r.el.className.replace(/\bst-\w+/g, '').replace(/\s+$/, '') + ' st-' + s;
			clear(r.ic).appendChild(icon(ST[s].icon));
			r.ic.title = s === 'seed' && t.seed_waiting ? DC.t('Waiting to seed') : ST[s].label;
			clear(r.act);
			if(DC.can('tasks:control')){
				if(s === 'down' || s === 'wait' || s === 'seed' || s === 'check') r.act.appendChild(ibtn('hold', s === 'seed' ? DC.t('Stop seeding') : DC.t('Pause'), function(){ act(r.id, 'pause'); }));
				if(s === 'pause') r.act.appendChild(ibtn('play', DC.t('Resume'), function(){ act(r.id, 'resume'); }));
				if(s === 'error') r.act.appendChild(ibtn('retry', DC.t('Retry'), function(){ act(r.id, 'retry'); }));
			}
			if(s === 'done') r.act.appendChild(ibtn('folder', DC.t('Open folder'), function(){ DC.openFolder(S.byId[r.id] || t); }));
			r.act.appendChild(ibtn('more', DC.t('Details'), function(){ DC.detail.open(r.id); })).className += ' more-b';
			if(DC.reorder.movable(t)) r.act.appendChild(DC.reorder.grip(t));
			r.state = key;
		}
		if(r.pieces) paintCells(r, t._order, frac);
		else r.fill.style.width = (frac * 100).toFixed(1) + '%';
		clear(r.meta);
		/* A torrent nobody seems to share says so first, in words as well as colour */
		if(t.source_health === 'no_sharing' || t.source_health === 'likely_dead')
			r.meta.appendChild(h('span', {'class':'tag ' + (t.source_health === 'likely_dead' ? 'lv-dead' : 'lv-none'), text:t.source_health === 'likely_dead' ? DC.t('Probably dead') : DC.t('Not shared')}));
		/* Plain strings would merge into one text node; every piece gets its own span so the gap separates them */
		function meta(kids){ for(var j = 0; j < kids.length; j++) if(kids[j] !== null && kids[j] !== undefined && kids[j] !== '') r.meta.appendChild(typeof kids[j] === 'string' ? h('span', {text:kids[j]}) : kids[j]); }
		pct = Math.floor(t.progress || 0) + '%';
		if(t.state === 'metadata') meta([DC.t('Getting file list…'), waitText(t.metadata_since), t.peers ? DC.t('{n} users', {n:t.peers}) : t.peers_known === 0 ? DC.t('No users found yet') : t.peers_known > 0 ? DC.t('Found {n}, none reachable', {n:t.peers_known}) : null]);
		else if(s === 'down') meta([h('span', {'class':'em', text:pct}), h('span', {'class':'opt', text:DC.fsize(t.done) + ' / ' + DC.fsize(t.size)}), DC.fspeed(t.down_rate), DC.feta(t.eta)]);
		else if(S.sort === 'progress' && s !== 'done' && s !== 'error') r.meta.appendChild(h('span', {'class':'em', text:pct}));
		else if(s === 'wait') meta([t.sched_paused ? DC.t('Paused by schedule') : S.sort === 'queue' && t.queue_rank ? h('span', {'class':'qrank', text:DC.reorder.waitText(t.proto, t.queue_rank)}) : DC.t('Queued'), t.size ? DC.fsize(t.size) : null]);
		else if(s === 'pause') meta([t.wake_time ? DC.t('Resumes at {time}', {time:DC.fclock(t.wake_time)}) : DC.t('Paused at {pct}', {pct:pct}), t.size ? DC.fsize(t.size) : null]);
		/* Waiting for a seeding slot (torrent.max_seeding): it uploads nothing until it gets one */
		else if(s === 'seed' && t.seed_waiting) meta([h('span', {'class':'em', text:DC.t('Waiting to seed')}), DC.t('Share ratio {ratio}', {ratio:(t.ratio || 0).toFixed(2)}), DC.fsize(t.size)]);
		else if(s === 'seed') meta([h('span', {'class':'em', text:DC.t('Share ratio {ratio}', {ratio:(t.ratio || 0).toFixed(2)})}), DC.t('Upload {speed}', {speed:DC.fspeed(t.up_rate)}), DC.fsize(t.size)]);
		else if(s === 'done') meta([DC.fsize(t.size), h('span', {'class':'opt', text:t.location || t.folder})]);
		else if(s === 'check') meta([DC.t('Checking downloaded data {pct}', {pct:pct}), DC.fsize(t.size)]);
		else if(s === 'move') meta([DC.t('Move to {folder}…', {folder:t.move_to || t.folder}), DC.fsize(t.size)]);
		else meta([h('span', {'class':'err', text:(t.error && t.error.message) || DC.t('An error occurred')})]);
		if(S.sort === 'elapsed') r.meta.appendChild(h('span', {text:DC.t('Downloaded for {time}', {time:DC.fdur(t.active_secs)})}));
		if(S.sort === 'added' && t.created_at) r.meta.appendChild(h('span', {text:DC.t('Added {time}', {time:DC.ftime(t.created_at)})}));
		if(S.sort === 'finished' && t.finished_at) r.meta.appendChild(h('span', {text:DC.t('Finished {time}', {time:DC.ftime(t.finished_at)})}));
	}
	function refresh(){
		renderTop();
		if(!R.counts) return;
		renderCounts();
		if(R.list){
			var v = visible(), i;
			/* While a task is in hand the rows keep their order; only their contents change */
			if(!shown(v) && !DC.reorder.active()) renderList();
			else for(i = 0; i < v.length; i++) updateRow(v[i]);
		}
		if(DC.detail.current()) DC.detail.live();
		/* Results that are in the list now say so */
		if(S.view === 'search') DC.search.tasksChanged();
	}
	DC.refresh = refresh;

	/* ---------- actions ---------- */
	function act(id, what){
		var p = what === 'pause' ? DC.api.post('tasks/' + id + '/pause', {}) : what === 'retry' ? DC.api.post('tasks/' + id + '/retry', {}) : DC.api.post('tasks/' + id + '/resume', {});
		return p.then(function(r){ if(r.task) DC.upsertTask(r.task); DC.pollNow(); }, function(e){ DC.toast(DC.errText(e)); });
	}
	DC.act = act;
	function bulk(what){
		DC.track('bulk');
		var ids = selIds(), body = {ids:ids, action:what}, at = {}, i;
		if(!ids.length) return;
		/* Moving several keeps their order: send them in queue order */
		for(i = 0; i < S.tasks.length; i++) at[S.tasks[i].id] = i;
		ids.sort(function(a, b){ return at[a] - at[b]; });
		DC.api.post('tasks/bulk', body).then(function(r){
			if(what === 'up' || what === 'down'){ DC.pollNow(); return; }
			DC.toast(what === 'resume' ? DC.t('{n} tasks started', {n:r.count || ids.length}) : DC.t('{n} tasks paused', {n:r.count || ids.length}));
			DC.pollNow();
		}, function(e){ DC.toast(DC.errText(e)); });
	}
	function anyTorrent(ids){
		for(var i = 0; i < ids.length; i++) if(S.byId[ids[i]] && S.byId[ids[i]].proto === 'bt') return true;
		return false;
	}
	/* The public tracker list for every selected torrent; URL tasks, private torrents and those that have it are skipped */
	function bulkPublic(){
		var ids = selIds();
		if(!ids.length) return;
		DC.track('trk_bulk');
		DC.api.post('tasks/bulk', {ids:ids, action:'add_public_trackers'}).then(function(r){
			DC.toast(r.skipped ? DC.t('Added the public tracker list to {n} tasks; {m} skipped', {n:r.count || 0, m:r.skipped}) : DC.t('Added the public tracker list to {n} tasks', {n:r.count || 0}));
			DC.pollNow();
		}, function(e){ DC.toast(DC.errText(e)); });
	}
	/* Delete with an in-page dialog; files are kept unless asked, and kept-file deletes can be undone for 6 seconds. */
	function askDelete(ids){
		var cb = h('input', {type:'checkbox', id:'delFiles'}), tempUrl = false, i, t;
		for(i = 0; i < ids.length; i++){ t = S.byId[ids[i]]; if(t && t.proto !== 'bt' && DC.uiState(t) !== 'done') tempUrl = true; }
		DC.modal(DC.t('Delete {n} tasks', {n:ids.length}), 'trash', [
			h('p', {'class':'lead', text:tempUrl ? DC.t('The task will be removed from the list. Temporary files of unfinished URL tasks are deleted too.') : DC.t('The tasks are removed from the list; downloaded files are kept by default.')}),
			DC.can('files:delete') ? h('label', {'class':'toggle', 'for':'delFiles'}, [cb, h('span', null, [DC.t('Also delete downloaded files'), h('small', {text:DC.t('Deleted files cannot be recovered')})])]) : null
		], function(close){
			return [btn(null, DC.t('Cancel'), close), btn(null, DC.t('Delete'), function(e){
				var files = cb.checked, b = e.currentTarget;
				DC.busy(b, true);
				DC.api.post('tasks/bulk', {ids:ids, action:'remove', delete_files:files}).then(function(r){
					close(); DC.detail.close();
					resetSel();
					var i;
					for(i = 0; i < ids.length; i++) delete S.byId[ids[i]];
					S.tasks = S.tasks.filter(function(t){ return !!S.byId[t.id]; });
					renderList(); renderCounts();
					DC.toast(files ? DC.t('{n} tasks and their files deleted', {n:r.count === undefined ? ids.length : r.count}) : DC.t('{n} tasks deleted', {n:r.count === undefined ? ids.length : r.count}), files ? null : {label:DC.t('Undo'), fn:function(){
						var n = 0, k, ps = [];
						for(k = 0; k < ids.length; k++) ps.push(DC.api.post('tasks/' + ids[k] + '/undo', {}, {quiet:true}).then(function(){ n++; }, function(){}));
						Promise.all(ps).then(function(){ DC.toast(n ? DC.t('Restored') : DC.t('This cannot be undone')); DC.pollNow(); });
					}});
					DC.pollNow();
				}, function(err){ DC.busy(b, false); DC.toast(DC.errText(err)); });
			}, 'dan pri')];
		});
	}
	DC.askDelete = askDelete;
	DC.markFresh = function(id){ S.fresh = S.fresh || {}; S.fresh[id] = true; };
	/* The sidebar count of All pops when a task lands in the queue */
	DC.bumpCount = function(){ var c = R.counts && R.counts.all; if(!c) return; c.classList.remove('bump'); void c.offsetWidth; c.classList.add('bump'); };

	/* ---------- global: drag-and-drop, shortcuts ---------- */
	var dragDepth = 0;
	function hasFiles(e){ var t = e.dataTransfer && e.dataTransfer.types, i; if(!t) return false; for(i = 0; i < t.length; i++) if(t[i] === 'Files') return true; return false; }
	window.addEventListener('dragenter', function(e){
		if(!S.me || !hasFiles(e) || !DC.can('tasks:add')) return;
		dragDepth++;
		if(!R.dropEl){ R.dropEl = h('div', {'class':'drop'}, h('div', null, [icon('torrent', 'play'), h('div', {text:DC.t('Drop to add torrents')})])); DC.layer().appendChild(R.dropEl); }
	});
	window.addEventListener('dragleave', function(){ dragDepth = Math.max(0, dragDepth - 1); if(!dragDepth && R.dropEl){ DC.remove(R.dropEl); R.dropEl = null; } });
	window.addEventListener('dragover', function(e){ if(hasFiles(e)) e.preventDefault(); });
	window.addEventListener('drop', function(e){
		if(!hasFiles(e)) return;
		e.preventDefault(); dragDepth = 0;
		if(R.dropEl){ DC.remove(R.dropEl); R.dropEl = null; }
		if(!S.me || !DC.can('tasks:add')) return;
		DC.track('add_drop');
		DC.addFlow.openTorrents(e.dataTransfer.files);
	});
	document.addEventListener('pointerup', function(){ if(R.paintEnd) R.paintEnd(); });
	document.addEventListener('keydown', function(e){
		var tag = (e.target.tagName || '').toLowerCase();
		if(e.key === 'Escape' && !DC.reorder.active()){
			if(R.dismissModal) R.dismissModal();
			else if(R.closeModal) R.closeModal();
			else if(DC.detail.current()) DC.detail.close();
			else if(S.view === 'tasks' && (S.picking || selIds().length)) endPick();
		}
		if(S.me && e.key === '/' && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && DC.can('tasks:add')){
			e.preventDefault();
			if(S.view !== 'tasks') go('tasks');
			DC.addFlow.compose();
		}
		/* Ctrl+K (⌘K on a Mac) opens the search page, outside input fields and dialogs */
		if(S.me && S.live && (e.key === 'k' || e.key === 'K') && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && tag !== 'input' && tag !== 'textarea' && tag !== 'select'
			&& !e.target.isContentEditable && !R.closeModal && DC.search.entry()){
			e.preventDefault();
			openSearch();
		}
	});

	applyTheme(DC.ls('dc-theme') || 'auto', false);
	applyGlass(!DC.embedded || DC.ls('dc-glass') === null ? 55 : +DC.ls('dc-glass'), false);
	takeAddLink();
	DC.boot();
})();
