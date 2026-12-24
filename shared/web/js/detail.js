/* Task inspector: overview, files, preview, peers and log. A right-hand glass drawer; a near full-screen sheet on phones. */
(function(){
	'use strict';
	var DC = window.DC, h = DC.h, add = DC.add, clear = DC.clear, setText = DC.setText, icon = DC.icon, ibtn = DC.ibtn, btn = DC.btn;
	var D = {id:null, tab:'info', el:null, scrim:null, extra:null, peerTimer:null, subURL:null};

	/* The preview's subtitle track lives in a blob URL until the file, the tab or the drawer changes */
	function dropSubs(){
		if(D.subURL){ URL.revokeObjectURL(D.subURL); D.subURL = null; }
	}
	function close(){
		clearTimeout(D.peerTimer);
		dropSubs();
		if(D.el){ DC.remove(D.el); DC.remove(D.scrim); D.el = null; }
		document.documentElement.classList.remove('dr-dock');
		var was = D.id;
		D.id = null;
		if(was && DC.onDetailClosed) DC.onDetailClosed();
	}
	/* Wide windows keep the inspector beside the list (no dimming, other rows stay clickable); narrower ones overlay it.
	   1320 keeps the list wider than the 860px sidebar breakpoint once the 440px for the inspector is taken off. */
	function wide(){ return document.body.clientWidth >= 1320; }
	function dock(){
		if(!D.el) return;
		var on = wide();
		document.documentElement.classList.toggle('dr-dock', on);
		D.scrim.hidden = on;
		D.el.setAttribute('aria-modal', on ? 'false' : 'true');
	}
	window.addEventListener('resize', dock);
	function task(){ return D.id ? DC.task(D.id) : null; }
	function open(id){
		var t = DC.task(id), head, again = !!D.el && wide();
		if(!t) return;
		close();
		D.id = id; D.tab = 'info'; D.extra = null; D.state = null; D.src = null; D.info = {}; D.extraAt = 0; D.findUntil = 0; D.trkOpen = false;
		D.scrim = h('div', {'class':'scrim', onclick:close});
		D.tabs = h('div', {'class':'tabs', role:'tablist'});
		D.body = h('div', {'class':'dr-body'});
		D.icon = h('span', {'class':'sicon'});
		D.title = h('b', {text:t.name || t.source});
		D.sub = h('small');
		D.act = h('span', {'class':'dr-act'});
		head = h('div', {'class':'dr-head'}, [h('div', {'class':'grab', 'aria-hidden':'true'}), D.icon, h('div', null, [D.title, D.sub]), ibtn('close', DC.t('Close'), close)]);
		D.el = h('aside', {'class':'drawer', role:'dialog', 'aria-modal':'true', 'aria-label':t.name || t.source}, [
			head, D.tabs, D.body,
			h('div', {'class':'dr-foot'}, [D.act, D.folderBtn = btn('folder', DC.t('Open folder'), function(){ var x = task(); if(x) DC.openFolder(x); }),
				DC.can('tasks:remove') ? btn('trash', DC.t('Delete'), function(){ DC.askDelete([D.id]); }, 'dan') : null])
		]);
		DC.pullToClose(D.el, head, close);
		/* Switching rows in the docked inspector replaces it in place instead of sliding in again */
		if(again) D.el.classList.add('still');
		DC.layer().appendChild(D.scrim); DC.layer().appendChild(D.el);
		dock();
		header(t); renderTabs(); renderBody();
		DC.track('details');
		loadExtra();
		if(!again) D.el.querySelector('.dr-head .ib').focus();
	}
	function loadExtra(){
		var id = D.id;
		D.extraBusy = true;
		DC.api.get('tasks/' + id, null, {quiet:true}).then(function(r){
			if(D.id !== id) return;
			D.extraBusy = false;
			D.extra = r; D.extraAt = Date.now();
			if(r.task) DC.upsertTask(r.task);
			if(D.tab === 'info' || D.tab === 'log') renderBody();
		}, function(){ if(D.id === id){ D.extraBusy = false; D.extraAt = Date.now(); } });
	}
	/* What the source status is based on changes slowly: read again every 30 seconds while it is shown, sooner when the list says the level moved */
	function freshExtra(t){
		var hx = D.extra && D.extra.health, age = Date.now() - (D.extraAt || 0);
		if(D.extraBusy || !D.extraAt) return;
		if(age > 30000 || hx && hx.level && t.source_health && hx.level !== t.source_health && age > 3000) loadExtra();
	}
	function header(t){
		var s = DC.uiState(t), key = s + '|' + (t.user_paused ? 1 : 0) + '|' + t.state;
		setText(D.sub, DC.t('{kind}, added by {owner}', {kind:DC.KIND_LABEL[t.kind] || '', owner:t.owner}));
		setText(D.title, t.name || t.source);
		if(D.state === key) return;
		D.state = key;
		D.icon.className = 'sicon st-' + s;
		clear(D.icon).appendChild(icon(DC.ST[s].icon));
		/* The one thing most often done from the details: pause, resume or retry, as the first footer button. */
		clear(D.act);
		if(DC.can('tasks:control')){
			if(s === 'down' || s === 'wait' || s === 'check') D.act.appendChild(btn('hold', DC.t('Pause'), function(){ DC.act(t.id, 'pause'); }, 'pri'));
			else if(s === 'seed') D.act.appendChild(btn('hold', DC.t('Stop seeding'), function(){ DC.act(t.id, 'pause'); }, 'pri'));
			else if(s === 'pause') D.act.appendChild(btn('play', DC.t('Resume'), function(){ DC.act(t.id, 'resume'); }, 'pri'));
			else if(s === 'error') D.act.appendChild(btn('retry', DC.t('Retry'), function(){ DC.act(t.id, 'retry'); }, 'pri'));
		}
	}
	function renderTabs(){
		var tabs = [['info', DC.t('Overview')], ['files', DC.t('Files')], ['preview', DC.t('Preview')], ['peers', DC.t('Connections')], ['log', DC.t('Log')]], i;
		clear(D.tabs);
		for(i = 0; i < tabs.length; i++){
			D.tabs.appendChild(h('button', {'class':'tab' + (D.tab === tabs[i][0] ? ' on' : ''), role:'tab', type:'button', 'aria-selected':D.tab === tabs[i][0] ? 'true' : 'false',
				onclick:(function(id){ return function(){ D.tab = id; DC.track('tab_' + id); renderTabs(); renderBody(); if(id === 'log') loadExtra(); }; })(tabs[i][0])}, tabs[i][1]));
		}
	}
	/* Called on every list refresh: live tabs re-render, interactive ones keep their state. */
	function live(){
		var t = task();
		if(!t){ if(D.id && !DC.task(D.id)) close(); return; }
		header(t);
		if(D.tab === 'info') renderBody();
	}
	function renderBody(){
		var t = task();
		if(!t) return;
		clearTimeout(D.peerTimer);
		dropSubs();
		if(D.tab === 'info') info(t);
		else if(D.tab === 'files') filesTab(t);
		else if(D.tab === 'preview') previewTab(t);
		else if(D.tab === 'peers') peersTab(t);
		else logTab(t);
	}

	/* Another proxy for a URL task: a running download reconnects through it and continues where it was. */
	function changeProxy(t){
		DC.api.get('proxies').then(function(r){
			var opts = [['auto', r.by_site ? (r['default'] ? DC.t('Automatic (by site, otherwise {name})', {name:r['default']}) : DC.t('Automatic (by site, otherwise no proxy)')) : (r['default'] ? DC.t('Default ({name})', {name:r['default']}) : DC.t('Default (no proxy)'))]], k;
			if(r.can_direct) opts.push(['none', DC.t('No proxy')]);
			for(k = 0; k < (r.profiles || []).length; k++) opts.push([r.profiles[k].id, r.profiles[k].name]);
			var sel = DC.select('dpProxy', opts, t.proxy || 'auto');
			DC.modal(DC.t('Change proxy'), 'link', [h('p', {'class':'lead', text:DC.t('A running task reconnects and continues from what it has already downloaded.')}), DC.field(DC.t('Proxy'), null, sel, 'dpProxy')], function(close){
				var ok = btn(null, DC.t('Change'), function(){
					DC.busy(ok, true);
					DC.api.patch('tasks/' + t.id, {proxy:sel.value}).then(function(res){
						close();
						if(res.task) DC.upsertTask(res.task);
						DC.toast(DC.t('Proxy changed'));
						loadExtra();
					}, function(e){ DC.busy(ok, false); DC.toast(DC.errText(e)); });
				}, 'pri');
				return [btn(null, DC.t('Cancel'), close), ok];
			});
		}, function(e){ DC.toast(DC.errText(e)); });
	}

	/* URL tasks: whether the server's certificate is checked. Turning the check off asks first and says what it gives up; a task that
	   stopped over its certificate starts again. */
	function certCheck(t, retry){
		var box = DC.toggle('dpSkipCert', DC.t('Skip certificate check'),
			DC.t('Downloads even when the server\'s certificate cannot be verified. Anyone between the NAS and the server could then read or change the download, including account details sent with it.'), retry || !!t.skip_cert_check);
		DC.modal(retry ? DC.t('Skip certificate check and retry') : DC.t('Change certificate check'), 'link',
			[h('p', {'class':'lead', text:DC.t('A running task reconnects and continues from what it has already downloaded.')}), box], function(close){
			var ok = btn(null, retry ? DC.t('Retry') : DC.t('Change'), function(){
				var on = box.querySelector('input').checked;
				DC.busy(ok, true);
				DC.api.patch('tasks/' + t.id, {skip_cert_check:on}).then(function(res){
					close();
					if(res.task) DC.upsertTask(res.task);
					DC.toast(on ? DC.t('The certificate is no longer checked for this task') : DC.t('The certificate is checked again for this task'));
					DC.pollNow();
				}, function(e){ DC.busy(ok, false); DC.toast(DC.errText(e)); });
			}, 'pri');
			return [btn(null, DC.t('Cancel'), close), ok];
		});
	}

	function info(t){
		var s = DC.uiState(t), ex = D.extra || {}, srcs = ex.sources || [], srcText, i, admin = DC.isAdmin(), ctl = DC.can('tasks:control'), kv = [], src, tor = null;
		if(srcs.length){
			srcText = [];
			for(i = 0; i < srcs.length; i++) srcText.push((srcs[i].active ? '● ' : '○ ') + (srcs[i].name || srcs[i].source) + (srcs[i].active ? DC.t(' (in use)') : ''));
			srcText = srcText.join('\n');
		}else srcText = t.source;
		var waitSeed = s === 'seed' && t.seed_waiting, stateText = waitSeed ? DC.t('Waiting to seed') : DC.ST[s].label;
		/* URL tasks: the proxy in use (resolved by the server for the detail view), changeable while not finished */
		var xt = ex.task || {}, pxText = null;
		if(t.proxy){
			if(!ex.task) pxText = '…';
			else if(xt.proxy_error) pxText = DC.t('Unavailable: {error}', {error:xt.proxy_error});
			else if(xt.proxy_name) pxText = t.proxy === 'auto' ? DC.t('{name} (automatic)', {name:xt.proxy_name}) : xt.proxy_name;
			else pxText = DC.t('No proxy');
		}
		if(t.state === 'metadata') stateText = DC.waitText(t.metadata_since) ? DC.t('Getting file list ({time} so far)', {time:DC.fspan(DC.elapsed(t.metadata_since))}) : DC.t('Getting file list');
		if(t.sched_paused) stateText += DC.t(' (paused by schedule)');
		if(t.wake_time && s === 'pause') stateText += DC.t(', resumes at {time}', {time:DC.fclock(t.wake_time)});
		if(t.error) stateText += DC.t(': {error}', {error:t.error.message});
		var inTemp = t.in_temp && s !== 'done' && s !== 'move';
		/* One line: its label, its text and how it is drawn (see infoLine) */
		function line(label, text, as, act){ kv.push([label, text, as || '', act || '']); }
		line(DC.t('Status'), stateText, t.error && t.error.certificate && !t.skip_cert_check && ctl ? 'cert' : '');
		line(DC.t('Progress'), DC.t('{pct}%, {done} / {size}', {pct:Math.floor(t.progress || 0), done:DC.fsize(t.done), size:DC.fsize(t.size)}));
		/* A torrent waiting to seed transfers nothing: no speed to show */
		if(!waitSeed) line(DC.t('Speed'), DC.t('Download {down}, upload {up}', {down:DC.fspeed(t.down_rate), up:DC.fspeed(t.up_rate)}));
		line(DC.t('Download time'), DC.fdur(t.active_secs) + (s === 'down' && t.eta > 0 ? DC.t('; ') + DC.feta(t.eta) : ''));
		if(t.proto === 'bt'){
			line(DC.t('Share ratio'), DC.t('{ratio}, {size} uploaded', {ratio:(t.ratio || 0).toFixed(2), size:DC.fsize(t.up_total)}));
			line(DC.t('Connections'), DC.t('{peers} peers, {seeds} seeds', {peers:t.peers || 0, seeds:t.seeds || 0}));
		}
		if(xt.private) line(DC.t('Private torrent'), DC.t('Finds peers only through its tracker'));
		line(admin ? DC.t('Temporary location') : DC.t('Save to'), t.folder, 'path');
		if(inTemp && t.location) line(DC.t('Files being downloaded'), t.location, 'path');
		if(t.move_to) line(DC.t('Move to when finished'), t.move_to, 'path');
		if(s === 'done' || s === 'seed' && !t.in_temp) line(DC.t('File location'), t.location, 'path');
		line(srcs.length > 1 ? DC.t('Sources (merged)') : DC.t('Source'), srcText, 'mono');
		if(t.auto_remove) line(DC.t('When finished'), t.auto_remove === 'completed' ? DC.t('Remove from the list when the download finishes') : DC.t('Remove from the list when seeding finishes'));
		if(t.comment) line(DC.t('Help'), t.comment);
		line(DC.t('Added on'), DC.ftime(t.created_at));
		/* Administrators: how this task appears in the diagnostic export (Settings › About and updates) */
		if(t.diag_code) line(DC.t('Diagnostic code'), t.diag_code, 'code');
		if(t.finished_at) line(DC.t('Finished at'), DC.ftime(t.finished_at));
		if(admin) line(DC.t('Owner'), t.owner + (t.caller && t.caller !== 'Download Center' ? DC.t(' ({caller})', {caller:t.caller}) : ''));
		if(typeof t.skip_cert_check === 'boolean') line(DC.t('Certificate check'), t.skip_cert_check ? DC.t('Skipped') : DC.t('Checked'), 'edit', ctl && s !== 'done' ? 'cert' : '');
		if(pxText) line(DC.t('Proxy'), pxText, 'edit', ctl && s !== 'done' ? 'proxy' : '');
		if(admin && t.engine) line(DC.t('Engine'), t.engine);
		src = sourceBox(t, s);
		if(t.proto === 'bt' && t.files_total > 0) tor = section('tor', t.name, function(){
			return h('div', {'class':'srcs'}, [h('a', {'class':'ib btn', href:DC.api.url('tasks/' + t.id + '/torrent'), download:(t.name || 'task') + '.torrent'}, [icon('torrent'), h('span', {text:DC.t('Download .torrent file')})])]);
		});
		arrange(D.body, [src, section('kv', JSON.stringify(kv), function(){
			var dl = h('dl', {'class':'kv num'}), k;
			for(k = 0; k < kv.length; k++) add(dl, [h('dt', {text:kv[k][0]}), infoLine(kv[k][1], kv[k][2], kv[k][3])]);
			return dl;
		}), tor]);
	}
	/* A part of the overview, asked for with every refresh of the list and built anew only when what it shows has changed */
	function section(name, key, build){
		var p = D.info[name];
		if(!p || p.key !== key) p = D.info[name] = {key:key, el:build()};
		return p.el;
	}
	/* Puts exactly these elements into the box, in this order; those already in place are not touched, so their animations run on */
	function arrange(box, els){
		var c = box.firstChild, i, nx;
		while(c){ nx = c.nextSibling; if(els.indexOf(c) < 0) box.removeChild(c); c = nx; }
		for(c = box.firstChild, i = 0; i < els.length; i++){
			if(!els[i]) continue;
			if(els[i] === c) c = c.nextSibling; else box.insertBefore(els[i], c);
		}
	}
	/* The value of a line in the overview. It may stay on the page for as long as its text is the same, so what its buttons do
	   starts from the task as it is then. */
	function infoLine(text, as, act){
		var el, parts, k;
		if(as === 'path'){
			/* Paths break after a slash rather than mid-name, and can be copied */
			el = h('span', {'class':'mono pre path'}); parts = String(text || '').split('/');
			for(k = 0; k < parts.length; k++){ if(k){ el.appendChild(document.createTextNode('/')); el.appendChild(h('wbr')); } el.appendChild(document.createTextNode(parts[k])); }
			return h('dd', {'class':'pathdd'}, [el, ibtn('copy', DC.t('Copy path'), function(){ DC.copyText(text, el); })]);
		}
		if(as === 'code'){
			el = h('span', {'class':'mono', text:text});
			return h('dd', {'class':'pathdd'}, [el, ibtn('copy', DC.t('Copy code'), function(){ DC.copyText(text, el); })]);
		}
		if(as === 'cert') return h('dd', null, [h('span', {text:text}), h('div', {'class':'srcs'}, [btn(null, DC.t('Skip certificate check and retry'), function(){ if(task()) certCheck(task(), true); })])]);
		if(as === 'edit') return h('dd', {'class':'inline'}, [h('span', {text:text}),
			act === 'cert' ? ibtn('edit', DC.t('Change certificate check'), function(){ if(task()) certCheck(task(), false); }) :
			act === 'proxy' ? ibtn('edit', DC.t('Change proxy'), function(){ if(task()) changeProxy(task()); }) : null]);
		return h('dd', {'class':as === 'mono' ? 'mono pre' : null, text:text});
	}

	/* ---------- source status: whether anybody still shares a torrent that finds no peers ---------- */
	var LEVELS = {
		searching:{cls:'lv-search', icon:'waves', label:DC.t('Still looking for peers')},
		no_sharing:{cls:'lv-none', icon:'waves', label:DC.t('Nobody seems to be sharing it')},
		likely_dead:{cls:'lv-dead', icon:'waves-off', label:DC.t('Probably no longer shared')}
	};
	var ZONES = [34, 44, 22];
	/* The time the gauge measures, moving on between reads while the task runs */
	function srcWait(hx){
		var base = hx.incomplete_secs > 0 ? hx.incomplete_secs : hx.waiting_secs || 0;
		return base + (hx.running ? Math.max(0, Math.floor((Date.now() - D.extraAt) / 1000)) : 0);
	}
	function srcReason(t, hx, lvl, w){
		if(hx.reason === 'unregistered') return DC.t('A tracker reports that this torrent no longer exists, and nobody is sharing it.');
		if(hx.incomplete_secs > 0) return DC.t('Connected to {n} peers, but together they have only {pct}% of the download.', {n:t.peers || 0, pct:Math.floor(Math.max(0, hx.availability) * 100)});
		if(lvl === 'searching') return t.peers_known ? DC.t('Found {n} peers, but none could be reached.', {n:t.peers_known}) : DC.t('No peers found yet; Download Center keeps looking.');
		return DC.t('No peer for {time}, and nobody reports sharing it.', {time:DC.fspan(w)});
	}
	function srcNext(hx, lvl, w, s){
		if(lvl === 'likely_dead') return DC.t('Download Center keeps looking and never deletes it by itself. If you no longer want it, use Delete below.');
		if(!hx.running) return s === 'pause' ? DC.t('Paused; the time while paused does not count.') : DC.t('Waiting for its turn; this time does not count.');
		if(lvl === 'searching' && w < hx.no_sharing_secs) return DC.t('If nothing turns up in {time}, it will count as not shared.', {time:DC.fspan(hx.no_sharing_secs - w)});
		return DC.t('If nothing turns up in {time}, it will count as probably no longer shared.', {time:DC.fspan(Math.max(0, hx.likely_dead_secs - w))});
	}
	/* Where w sits on the gauge: the fill of each zone (0..1) and the dot's place along the zones */
	function gaugeAt(w, ns, ld){
		var starts = [0, ns, ld], spans = [Math.max(ns, 1), Math.max(ld - ns, 1), Math.max(ld, 1)], fills = [], z, at = 0, last = 0;
		for(z = 0; z < 3; z++){
			fills.push(Math.max(0, Math.min(1, (w - starts[z]) / spans[z])));
			if(fills[z] > 0) last = z;
		}
		for(z = 0; z < last; z++) at += ZONES[z];
		return {fills:fills, zone:last, at:(at + ZONES[last] * fills[last]) / 100};
	}
	/* What the level is based on, in plain words; the dot says what each line counts as (yes: someone shares it,
	   some: found, but not sharing, bad: the tracker says it is gone, none: nothing found or unknown) */
	function srcEvidence(t, hx, xt){
		var rows = [], trs = hx.trackers || [], i, tr, gone = null, own = 0, pub = [], none = 0, ago, seeds;
		/* go: the line leads to the trackers in Connections */
		function row(kind, label, text, go){ rows.push([kind, label, text, !!go]); }
		if(t.peers > 0) row('some', DC.t('Connection'), DC.t('Connected to {n} peers', {n:t.peers}));
		else if(hx.ever_connected && hx.last_connected_at) row('some', DC.t('Connection'), DC.t('Last connected {time} ago', {time:DC.fspan(DC.elapsed(hx.last_connected_at))}));
		else row('none', DC.t('Connection'), DC.t('Never connected to a peer since it was added'));
		if(hx.dht){
			if(!hx.dht.available) row('none', DC.t('Peer search'), DC.t('Can\'t search for peers right now'));
			else if(hx.dht.found > 0) row('some', DC.t('Peer search'), DC.t('The last search found {n} peers', {n:hx.dht.found}));
			else if(hx.dht.searched_secs >= 60) row('none', DC.t('Peer search'), DC.t('Searched for {time}; nobody found', {time:DC.fspan(hx.dht.searched_secs)}));
			else row('none', DC.t('Peer search'), DC.t('Searching; nobody found yet'));
		}
		for(i = 0; i < trs.length; i++){
			tr = trs[i];
			if(tr.state === 'unregistered' && !gone) gone = tr;
			if(tr.state === 'working' && tr.seeds > 0){ if(tr.public) pub.push(tr); else own++; }
			if(tr.state === 'working' && tr.seeds === 0) none++;
		}
		/* Some trackers of the public list report a seeder for any torrent: one of them alone is not taken at its word */
		seeds = own || pub.length >= 2 ? own + pub.length : 0;
		if(!trs.length) row('none', DC.t('Trackers'), xt && xt.tracker_count > 0 ? DC.t('Not asked yet') : t.kind === 'magnet' ? DC.t('This magnet link has no tracker') : DC.t('This torrent has no tracker'));
		else if(gone && !seeds) row('bad', DC.t('Trackers'), gone.message ? DC.t('{host} reports that this torrent does not exist ({message})', {host:gone.host, message:gone.message}) : DC.t('{host} reports that this torrent does not exist', {host:gone.host}), true);
		else if(seeds) row('yes', DC.t('Trackers'), DC.t('{n} of {total} report complete copies', {n:seeds, total:trs.length}), true);
		else if(pub.length) row('some', DC.t('Trackers'), DC.t('Only {host} reports a complete copy', {host:pub[0].host}), true);
		else if(none) row('none', DC.t('Trackers'), none === trs.length ? DC.t('All {n} report no complete copies', {n:trs.length}) : DC.t('{n} of {total} report no complete copies; the others do not answer', {n:none, total:trs.length}), true);
		else row('none', DC.t('Trackers'), DC.t('None of the {n} trackers has answered', {n:trs.length}), true);
		if(hx.last_seen_complete > 0){
			ago = DC.elapsed(hx.last_seen_complete);
			row(ago < 86400 ? 'yes' : 'some', DC.t('Complete copies'), DC.t('Someone last had the whole download {time} ago', {time:DC.fspan(ago)}));
		}else if(hx.availability >= 0) row('none', DC.t('Complete copies'), DC.t('No complete copy seen yet'));
		return rows;
	}
	function toTrackerList(){ DC.track('src_tracker'); D.tab = 'peers'; renderTabs(); renderBody(); setTimeout(function(){ var el = D.body.querySelector('.trk'); if(el) el.scrollIntoView({block:'start', behavior:'smooth'}); }, 50); }
	function evidenceList(rows){
		var dl = h('dl', {'class':'ev'}), i, el;
		for(i = 0; i < rows.length; i++){
			el = h('div', {'class':'ev-row ' + rows[i][0] + (rows[i][3] ? ' link' : '')}, [h('dt', {text:rows[i][1]}), h('dd', {text:rows[i][2]}), rows[i][3] ? icon('chev', 'go') : h('span')]);
			if(rows[i][3]){
				el.setAttribute('role', 'button'); el.setAttribute('tabindex', '0');
				el.addEventListener('click', toTrackerList);
				el.addEventListener('keydown', function(e){ if(e.key === 'Enter' || e.key === ' '){ e.preventDefault(); toTrackerList(); } });
			}
			dl.appendChild(el);
		}
		return dl;
	}
	/* Look for peers again now; afterwards the button rests for the minute the NAS needs between two searches */
	function findPeers(t){
		if(D.finding || Date.now() < D.findUntil) return;
		DC.track('trk_find');
		D.finding = true; D.src.actKey = '';
		DC.api.post('tasks/' + t.id + '/find-peers', {}).then(function(r){
			D.finding = false; D.src.actKey = '';
			if(r.refreshed){ D.findUntil = Date.now() + 60000; DC.toast(DC.t('Looking for peers again')); loadExtra(); }
			else if(r.reason === 'too_soon'){ D.findUntil = Date.now() + (r.retry_after || 60) * 1000; DC.toast(DC.t('Looked just now; try again in {s} s.', {s:r.retry_after || 60})); }
			else if(r.reason === 'connected') DC.toast(DC.t('Already connected to peers; no need to look again.'));
			else DC.toast(DC.t('The task is not running; resume it first.'));
			live();
		}, function(e){ D.finding = false; D.src.actKey = ''; DC.toast(DC.errText(e)); live(); });
	}
	function srcActions(t, hx, xt){
		var priv = !!xt.private, miss = priv ? 0 : xt.public_missing || 0, cool = Date.now() < D.findUntil, find = null;
		if(hx.running){
			find = btn('retry', D.finding ? DC.t('Looking for peers…') : DC.t('Look for peers again'), function(){ findPeers(task() || t); }, miss > 0 ? null : 'pri');
			find.disabled = D.finding || cool;
		}
		return [miss > 0 ? btn('link', DC.t('Add public tracker list ({n})', {n:miss}), function(){ addPublic(task() || t); }, 'pri') : null,
			find, priv ? null : btn('plus', DC.t('Add tracker…'), function(){ trackerDialog(task() || t); })];
	}
	/* The block at the top of the overview, kept between the redraws of every second: only what changed is touched,
	   so the dot's ripple and the icon's motion run on. Returns null when the block is not shown. */
	function sourceBox(t, s){
		var ex = D.extra || {}, hx = ex.health, xt = ex.task, lvl, L, w, g, k, kids, S = D.src, ns, ld, key, acts, ev, cool, now = Date.now();
		if(t.proto !== 'bt' || s === 'done' || s === 'seed' || s === 'move'){ D.src = null; return null; }
		lvl = s === 'error' ? '' : t.source_health || (hx && hx.level) || '';
		if(!(lvl && lvl !== 'ok' || s === 'error') || !hx){ if(lvl && lvl !== 'ok') freshExtra(t); D.src = null; return null; }
		freshExtra(t);
		L = LEVELS[lvl];
		ns = hx.no_sharing_secs; ld = hx.likely_dead_secs;
		w = srcWait(hx);
		/* Rebuilt when the level, the thresholds or what is shown changes */
		key = [lvl, hx.reason, ns, ld, s === 'error'].join('|');
		if(!S || S.key !== key){
			S = D.src = {key:key, actKey:''};
			kids = [];
			if(L){
				S.reason = h('p');
				kids.push(h('div', {'class':'srcbox-head'}, [h('span', {'class':'sicon'}, icon(L.icon)), h('div', null, [h('b', {text:L.label}), S.reason])]));
				S.next = h('p', {'class':'src-next'});
				if(hx.reason === 'unregistered') kids.push(S.next);
				else{
					S.fills = []; S.dot = h('span', {'class':'gauge-dot'});
					for(k = 0; k < 3; k++) S.fills.push(h('i'));
					S.gauge = h('div', {'class':'gauge', role:'img'}, [
						h('div', {'class':'gauge-track'}, [h('span', {'class':'gauge-zone z1'}, S.fills[0]), h('span', {'class':'gauge-zone z2'}, S.fills[1]), h('span', {'class':'gauge-zone z3'}, S.fills[2]), S.dot]),
						h('div', {'class':'gauge-ticks', 'aria-hidden':'true'}, [h('span', {text:DC.fspan(ns)}), h('span', {text:DC.fspan(ld)}), h('span')]),
						S.next]);
					kids.push(S.gauge);
				}
			}
			S.ev = h('div');
			kids.push(S.ev);
			S.box = h('section', {'class':'srcbox' + (L ? ' ' + L.cls : ''), 'aria-label':DC.t('Source status')}, kids);
			S.acts = h('div', {'class':'srcacts'});
			S.note = h('p', {'class':'note', role:'status'});
			S.el = h('div', {'class':'srcwrap'}, [S.box, S.acts, S.note]);
		}
		if(L){
			setText(S.reason, srcReason(t, hx, lvl, w));
			setText(S.next, srcNext(hx, lvl, w, s));
			if(S.gauge && S.at !== w + '|' + hx.running){
				S.at = w + '|' + hx.running;
				g = gaugeAt(w, ns, ld);
				for(k = 0; k < 3; k++) S.fills[k].style.width = (g.fills[k] * 100).toFixed(2) + '%';
				S.dot.style.left = 'calc((100% - 6px) * ' + g.at.toFixed(4) + ' + ' + (3 * g.zone) + 'px)';
				S.gauge.classList.toggle('still', !hx.running);
				S.gauge.setAttribute('aria-label', DC.t('Waited {time}. After {first} it counts as not shared, after {second} as probably no longer shared.', {time:DC.fspan(w), first:DC.fspan(ns), second:DC.fspan(ld)}));
			}
		}
		ev = srcEvidence(t, hx, xt); key = JSON.stringify(ev);
		if(S.evKey !== key){ S.evKey = key; clear(S.ev).appendChild(evidenceList(ev)); }
		acts = DC.can('tasks:control') && xt;
		key = [acts ? 1 : 0, xt && xt.private, xt && xt.public_missing, hx.running, D.finding, now < D.findUntil].join('|');
		if(S.actKey !== key){
			S.actKey = key;
			DC.clear(S.acts);
			if(acts) DC.add(S.acts, srcActions(t, hx, xt));
			S.acts.hidden = !acts;
		}
		cool = !!hx.running && now < D.findUntil;
		if(S.note.hidden === cool) S.note.hidden = !cool;
		if(cool) setText(S.note, DC.t('Looked just now; try again in {s} s.', {s:Math.ceil((D.findUntil - now) / 1000)}));
		return S.el;
	}
	function trackersAdded(r){
		if(r.added && r.public_added) return DC.t('Added {n} trackers and the public tracker list', {n:r.added});
		if(r.added) return DC.t('Added {n} trackers', {n:r.added});
		if(r.public_added) return DC.t('Public tracker list added');
		return DC.t('The task already has these trackers');
	}
	/* The overview is drawn again every second: a flag, not the button, says a request is under way */
	function addPublic(t){
		if(D.trkBusy) return;
		DC.track('trk_public');
		D.trkBusy = true;
		DC.api.post('tasks/' + t.id + '/trackers', {public:true}).then(function(r){
			D.trkBusy = false;
			DC.toast(trackersAdded(r));
			loadExtra();
		}, function(e){ D.trkBusy = false; DC.toast(DC.errText(e)); });
	}
	/* One tracker per line; blank lines and repeats are dropped before sending, and an address the NAS refuses keeps the dialog open */
	function trackerDialog(t){
		DC.track('trk_dialog');
		var xt = (D.extra && D.extra.task) || {}, miss = xt.public_missing || 0;
		var ta = h('textarea', {id:'trkList', rows:'6', 'class':'secretarea mono', 'aria-label':DC.t('Trackers'), placeholder:'udp://tracker.example.org:6969/announce',
			autocapitalize:'off', autocomplete:'off', spellcheck:'false'});
		var cb = miss > 0 ? h('input', {type:'checkbox', id:'trkPub'}) : null, err = h('p', {'class':'note warn', role:'alert', hidden:true});
		function lines(){
			var out = [], a = ta.value.split(/\r?\n/), i, l;
			for(i = 0; i < a.length; i++){ l = a[i].trim(); if(l && out.indexOf(l) < 0) out.push(l); }
			return out;
		}
		DC.modal(DC.t('Add trackers'), 'plus', [
			h('p', {'class':'lead', text:DC.t('One tracker per line. Addresses start with http://, https:// or udp://.')}), ta,
			cb ? h('label', {'class':'toggle', 'for':'trkPub'}, [cb, h('span', null, [DC.t('Also add the public tracker list ({n})', {n:miss})])]) : null,
			err
		], function(close){
			var ok = btn(null, DC.t('Add'), function(){
				DC.track('trk_add');
				DC.busy(ok, true);
				err.hidden = true;
				DC.api.post('tasks/' + t.id + '/trackers', {trackers:lines(), public:!!(cb && cb.checked)}, {quiet:true}).then(function(r){
					close();
					DC.toast(trackersAdded(r));
					loadExtra();
				}, function(e){ DC.busy(ok, false); upd(); err.textContent = DC.errText(e); err.hidden = false; });
			}, 'pri');
			function upd(){ ok.disabled = !lines().length && !(cb && cb.checked); }
			ta.addEventListener('input', upd);
			if(cb) cb.addEventListener('change', upd);
			upd();
			return [btn(null, DC.t('Cancel'), close), ok];
		}, {nofocus:true, wide:true, guard:function(){ return !!ta.value.trim(); }});
		ta.focus();
	}

	var PRIO =[[7, DC.t('High')], [4, DC.t('Medium')], [1, DC.t('Low')], [0, DC.t('Don\'t download')]];
	/* Imported tasks keep the official package's unfinished-file suffix on disk; it is not part of the name */
	function shown(p){ return String(p || '').replace(/\.dsdownload$/i, ''); }
	/* A multi-file torrent puts everything under one folder: list the files relative to it */
	function rootOf(files){
		var first = /^([^\/]+)\//.exec(files.length > 1 ? files[0].path : ''), i;
		if(!first) return '';
		for(i = 1; i < files.length; i++) if(files[i].path.indexOf(first[0]) !== 0) return '';
		return first[0];
	}
	function filesTab(t){
		clear(D.body);
		D.body.appendChild(h('div', {'class':'loading'}, [icon('check'), DC.t('Loading…')]));
		DC.api.get('tasks/' + t.id + '/files').then(function(r){
			if(D.tab !== 'files' || D.id !== t.id) return;
			var files = r.files || [], list = h('div', {'class':'items'}), dirty = false, save, levels = !!(DC.S.me.caps && DC.S.me.caps.file_priority_levels) && t.engine === DC.S.me.bt_engine, i;
			var editable = t.proto === 'bt' && DC.can('tasks:control') && t.state !== 'metadata', root = rootOf(files);
			clear(D.body);
			if(!files.length){ D.body.appendChild(h('p', {'class':'note', text:t.state === 'metadata' ? DC.t('Still getting the file list.') : DC.t('No file information yet.')})); return; }
			function mark(){ dirty = true; if(save) save.disabled = false; }
			for(i = 0; i < files.length; i++){
				(function(f, idx){
					var pct = f.size ? Math.floor(f.done * 100 / f.size) : 0, ctl;
					if(levels && editable){
						ctl = DC.select('fp' + idx, PRIO, String(f.priority >= 6 ? 7 : f.priority >= 3 ? 4 : f.priority > 0 ? 1 : 0), function(){ f.priority = +this.value; mark(); });
						list.appendChild(h('div', {'class':'item'}, [icon('files'), h('span', null, [shown(f.path.slice(root.length)), h('em', {'class':'num', text:' ' + DC.fsize(f.size) + DC.t(', {pct}%', {pct:pct})})]), ctl]));
					}else{
						list.appendChild(h('label', {'class':'item', 'for':'df' + idx}, [h('input', {type:'checkbox', id:'df' + idx, checked:f.priority > 0, disabled:!editable, onchange:function(){ f.priority = this.checked ? 1 : 0; mark(); }}),
							h('span', {text:shown(f.path.slice(root.length))}), h('em', {'class':'num', text:DC.fsize(f.size) + (f.done && f.priority > 0 ? DC.t(', {pct}%', {pct:pct}) : '')})]));
					}
				})(files[i], i);
			}
			add(D.body, [
				root ? h('p', {'class':'note mono', text:DC.t('Folder: {folder}', {folder:root.slice(0, -1)})}) : null,
				editable ? h('p', {'class':'note', text:levels ? DC.t('Files set to “Don\'t download” will no longer be downloaded. Parts already downloaded stay on the disk.') : DC.t('Unchecked files will no longer be downloaded. Parts already downloaded stay on the disk.')}) : null, list]);
			if(editable){
				save = btn(null, DC.t('Apply'), function(){
					var body, sel = [], k, n = 0;
					if(levels){ body = {}; for(k = 0; k < files.length; k++){ body[String(files[k].index)] = files[k].priority; if(files[k].priority > 0) n++; } }
					else{ for(k = 0; k < files.length; k++) if(files[k].priority > 0) sel.push(files[k].index); body = sel; n = sel.length; }
					if(!n){ DC.toast(DC.t('Select at least one file')); return; }
					DC.busy(save, true);
					DC.api.patch('tasks/' + t.id, {files:body}).then(function(res){ DC.busy(save, false); save.disabled = true; dirty = false; if(res.task) DC.upsertTask(res.task); DC.toast(DC.t('Files to download updated')); }, function(e){ DC.busy(save, false); DC.toast(DC.errText(e)); });
				}, 'pri');
				save.disabled = true;
				D.body.appendChild(h('div', {'class':'savebar'}, [save]));
			}
		}, function(e){ clear(D.body); D.body.appendChild(h('p', {'class':'note warn', text:DC.errText(e)})); });
	}

	function previewTab(t){
		clear(D.body);
		D.body.appendChild(h('div', {'class':'loading'}, [icon('check'), DC.t('Loading…')]));
		DC.api.get('tasks/' + t.id + '/preview-info').then(function(r){
			if(D.tab !== 'preview' || D.id !== t.id) return;
			var files = r.files || [], chooser = null, area = h('div'), i, best = 0;
			clear(D.body);
			if(!files.length){ D.body.appendChild(h('p', {'class':'note', text:DC.t('No files to preview yet.')})); return; }
			/* Default to the largest audio or video file, else to the largest file */
			best = -1;
			for(i = 0; i < files.length; i++) if((files[i].type === 'video' || files[i].type === 'audio') && (best < 0 || files[i].size > files[best].size)) best = i;
			if(best < 0){ best = 0; for(i = 1; i < files.length; i++) if(files[i].size > files[best].size) best = i; }
			if(files.length > 1){
				chooser = h('select', {id:'pvFile', 'aria-label':DC.t('File to preview'), onchange:function(){ show(files[+this.value]); }});
				for(i = 0; i < files.length; i++) chooser.appendChild(h('option', {value:String(i), text:shown(files[i].path)}));
				chooser.value = String(best);
				D.body.appendChild(h('div', {'class':'inline pvsel'}, chooser));
			}
			D.body.appendChild(area);
			if(r.sequential_supported && DC.can('tasks:control') && t.state !== 'done'){
				D.body.appendChild(h('label', {'class':'toggle', 'for':'pvStream'}, [h('input', {type:'checkbox', id:'pvStream', checked:!!r.sequential, onchange:function(){
					var on = this.checked;
					if(on) DC.track('stream_on');
					DC.api.patch('tasks/' + t.id, {sequential:on}).then(function(){ DC.toast(on ? DC.t('Download in order (watch while downloading)') : DC.t('Back to normal download')); }, function(e){ DC.toast(DC.errText(e)); });
				}}), h('span', null, [DC.t('Watch while downloading'), h('small', {text:DC.t('Download in order with the beginning and end first; the total download time may be longer')})])]));
			}
			/* The bar has two layers: the readable start of the file and everything downloaded so far. Files that cannot be
			   previewed at all only show how much is downloaded. */
			function bars(f, viewable){
				var c = f.size ? f.contiguous / f.size : 0, d = f.size ? Math.max(f.downloaded, f.contiguous) / f.size : 0, txt;
				if(viewable === false) return [h('div', {'class':'pvbar', 'aria-hidden':'true'}, [h('b', {style:'width:' + (d * 100).toFixed(1) + '%'})]),
					h('p', {'class':'sum num', text:DC.t('{pct}% downloaded.', {pct:Math.floor(d * 100)})})];
				txt = c >= 1 ? DC.t('Download finished; the whole file can be previewed.') : DC.sentences(DC.t('The first {pct}% ({size}) can be previewed.', {pct:Math.floor(c * 100), size:DC.fsize(f.contiguous)}), d > c + 0.001 ? DC.t('The other downloaded parts are not contiguous; wait for the gaps to fill.') : '');
				return [h('div', {'class':'pvbar', 'aria-hidden':'true'}, [h('i', {style:'width:' + (c * 100).toFixed(1) + '%'}), h('b', {style:'width:' + (d * 100).toFixed(1) + '%'})]),
					c < 1 ? h('div', {'class':'pvkey'}, [h('span', null, [h('i', {'class':'k1'}), DC.t('Previewable')]), h('span', null, [h('i', {'class':'k2'}), DC.t('Downloaded')])]) : null,
					h('p', {'class':'sum num', text:txt})];
			}
			/* A video with a same-name .srt/.vtt beside it gets a Subtitles switch. The file is rebuilt as clean WebVTT (DC.subs)
			   in a blob track; the switch and the player's own captions menu stay in step, and both choices are remembered. */
			function subtitles(video, sf){
				var name = shown(DC.baseName(sf.path)), on = DC.pref('subtitles') !== false, raw = null, guessed = false, track = null, box,
					input = h('input', {type:'checkbox', id:'pvSubs', checked:on, disabled:true, onchange:function(){
						on = this.checked;
						if(track) track.mode = on ? 'showing' : 'hidden';
						encRow.hidden = !(on && guessed);
						DC.savePref('subtitles', on);
					}}),
					note = h('small', {'class':'mono', text:name}),
					encRow = h('div', {'class':'pvenc', hidden:true});
				box = h('div', {'class':'pvsubs'}, [h('label', {'class':'toggle', 'for':'pvSubs'}, [input, h('span', null, [DC.t('Subtitles'), note])]), encRow]);
				add(area, box);
				function off(text){
					dropSubs();
					if(track && track.mode !== 'disabled') track.mode = 'disabled';
					clear(video);
					track = null; input.disabled = true; input.checked = false; encRow.hidden = true;
					note.className = ''; note.textContent = text;
				}
				function attach(d){
					var vtt = d && DC.subs.toVTT(d.text), el;
					if(!vtt){ off(DC.t('{name} could not be read as subtitles.', {name:name})); return false; }
					if(track) track.mode = 'disabled';
					dropSubs();
					clear(video);
					D.subURL = URL.createObjectURL(new Blob([vtt], {type:'text/vtt'}));
					el = h('track', {kind:'subtitles', label:DC.t('Subtitles'), src:D.subURL});
					video.appendChild(el);
					track = el.track;
					track.mode = on ? 'showing' : 'hidden';
					return true;
				}
				function encodings(enc){
					var names = {'utf-8':DC.t('Unicode (UTF-8)'), big5:DC.t('Traditional Chinese (Big5)'), gb18030:DC.t('Simplified Chinese (GB18030)'),
						shift_jis:DC.t('Japanese (Shift_JIS)'), 'euc-kr':DC.t('Korean (EUC-KR)'), 'windows-1252':DC.t('Western European (Windows-1252)')}, i,
						sel = h('select', {id:'pvEnc', onchange:function(){
							if(!attach(DC.subs.decodeAs(raw, this.value))) return;
							DC.savePref('subtitle_encoding', this.value);
							DC.track('subs_enc');
						}});
					for(i = 0; i < DC.subs.ENCODINGS.length; i++) sel.appendChild(h('option', {value:DC.subs.ENCODINGS[i], text:names[DC.subs.ENCODINGS[i]]}));
					sel.value = enc;
					add(encRow, [h('label', {'for':'pvEnc', text:DC.t('Text encoding')}), sel]);
				}
				/* The player's captions menu: follow it when it shows or hides our track */
				if(video.textTracks && video.textTracks.addEventListener) video.textTracks.addEventListener('change', function(){
					var s = !!track && track.mode === 'showing';
					if(!track || s === on) return;
					on = s; input.checked = s; encRow.hidden = !(on && guessed);
					DC.savePref('subtitles', on);
				});
				if(sf.contiguous < sf.size){ off(DC.t('Subtitles can be shown once {name} has finished downloading.', {name:name})); return; }
				DC.api.bytes('tasks/' + t.id + '/preview?file=' + sf.index, 4194304).then(function(buf){
					var d;
					if(!document.body.contains(box)) return;
					raw = buf;
					d = DC.subs.decode(buf, DC.pref('subtitle_encoding'), DC.lang);
					if(!attach(d)) return;
					guessed = d.guessed;
					if(guessed) encodings(d.enc);
					encRow.hidden = !(on && guessed);
					input.disabled = false;
					DC.track('preview_subs');
				}, function(){ if(document.body.contains(box)) off(DC.t('{name} could not be read as subtitles.', {name:name})); });
			}
			function show(f){
				var src = DC.api.url('tasks/' + t.id + '/preview', {file:f.index}), pre, media, sub;
				dropSubs();
				clear(area);
				if(f.contiguous <= 0){ add(area, [h('p', {'class':'note', text:DC.t('The beginning of this file has not been downloaded yet, so it cannot be previewed for now.')}), bars(f)]); return; }
				if((f.type === 'video' || f.type === 'audio') && f.playable){
					media = h(f.type === 'video' ? 'video' : 'audio', {'class':f.type === 'video' ? 'pvmedia' : 'pvaudio', controls:true, preload:'metadata', src:src, onplay:function(){ if(!this._played){ this._played = true; DC.track('preview_play'); } }});
					add(area, [media, bars(f)]);
					sub = DC.subs.match(files, f);
					if(sub) subtitles(media, sub);
				}else if(f.type === 'video' || f.type === 'audio'){
					add(area, [h('p', {'class':'note', text:DC.t('The browser cannot play this format directly. Download the downloaded part and play it on your computer.')}), bars(f),
						h('a', {'class':'ib btn', href:DC.api.url('tasks/' + t.id + '/preview', {file:f.index, download:1}), download:shown(DC.baseName(f.path))}, [icon('down'), h('span', {text:DC.t('Download previewable part')})])]);
				}else if(f.type === 'image'){
					add(area, [h('img', {'class':'pvimg', src:src, alt:shown(DC.baseName(f.path))}), bars(f)]);
				}else if(f.type === 'text'){
					pre = h('pre', {'class':'pvtext mono', text:DC.t('Loading…')});
					add(area, [pre, bars(f)]);
					DC.api.text('tasks/' + t.id + '/preview?file=' + f.index, 65536).then(function(txt){ pre.textContent = txt.length >= 65536 ? txt + '\n…' : txt; }, function(e){ pre.textContent = DC.errText(e); });
				}else if(f.type === 'archive' && f.playable){
					var list = h('div', {'class':'items'});
					add(area, [h('p', {'class':'note', text:DC.t('Here is what can be read so far.')}), list, bars(f)]);
					DC.api.get('tasks/' + t.id + '/archive', {file:f.index}).then(function(a){
						var k, es = a.entries || [];
						if(!es.length) list.appendChild(h('div', {'class':'item'}, [icon('files'), h('span', {text:DC.t('Cannot read the folder list yet.')}), h('em')]));
						for(k = 0; k < es.length && k < 500; k++) list.appendChild(h('div', {'class':'item'}, [icon(es[k].dir ? 'folder' : 'files'), h('span', {'class':'mono', text:es[k].name}), h('em', {'class':'num', text:es[k].dir ? '' : DC.fsize(es[k].size)})]));
					}, function(e){ list.appendChild(h('p', {'class':'note warn', text:DC.errText(e)})); });
				}else if(f.type === 'archive'){
					add(area, [h('p', {'class':'note', text:/\.(iso|img|dmg)(\.dsdownload)?$/i.test(f.path) ? DC.t('Disc images cannot be previewed. After the download finishes, you can mount them in File Station.') : DC.t('This type of archive cannot be previewed while downloading.')}), bars(f, false)]);
				}else add(area, [h('p', {'class':'note', text:DC.t('This type of file cannot be previewed.')}), bars(f, false)]);
			}
			show(files[best]);
		}, function(e){ clear(D.body); D.body.appendChild(h('p', {'class':'note warn', text:DC.errText(e)})); });
	}

	/* ---------- connections: live traffic, recorded from the moment the tab opens ----------
	   Download rises above the middle line and upload hangs below it, each half with its own labelled scale.
	   Torrents also get one strip per peer; all strips share one scale so an idle peer reads as flat. */
	var NS = 'http://www.w3.org/2000/svg', WIN = 120000, POLL = 1000, MAXPEERS = 200;
	var UNITS = [['KB', 1024], ['MB', 1048576], ['GB', 1073741824]], STEPS = [1, 2, 5, 10, 20, 50, 100, 200, 500];
	function svg(tag, attrs, kids){
		var el = document.createElementNS(NS, tag), k;
		for(k in attrs) if(attrs.hasOwnProperty(k) && attrs[k] !== null && attrs[k] !== undefined) el.setAttribute(k, attrs[k]);
		return add(el, kids);
	}
	/* The scale only moves between round values, so it holds still while the speed wobbles */
	function nice(v, floor){
		var i, j, m;
		v = Math.max(v, floor);
		for(i = 0; i < UNITS.length; i++){
			m = v / UNITS[i][1];
			for(j = 0; j < STEPS.length; j++) if(m <= STEPS[j]) return {v:STEPS[j] * UNITS[i][1], label:STEPS[j] + ' ' + UNITS[i][0] + '/s'};
		}
		return {v:v, label:DC.fspeed(v)};
	}
	/* The samples of the window in rings of CAP places: the times once in the clock, and for the task and every peer the rates
	   measured at the same places. A sample overwrites the oldest one, so nothing is moved or copied each second. */
	var CAP = 128;
	function clock(){ return {t:[], n:0, end:0, xs:[], W:-1}; }
	function rates(){ return {d:[], u:[], n:0}; }
	/* The place of sample i (0 = the oldest) of the newest n */
	function at(ck, n, i){ return (ck.end - n + i + CAP) % CAP; }
	function tick(ck, now){
		ck.t[ck.end] = now;
		ck.end = (ck.end + 1) % CAP;
		if(ck.n < CAP) ck.n++;
		while(ck.t[at(ck, ck.n, 0)] < now - WIN - POLL * 3) ck.n--;
		ck.W = -1;
	}
	/* The rates measured at the clock's last tick; a peer keeps its samples only while every answer lists it */
	function record(ck, r, d, u){
		var i = at(ck, 1, 0);
		r.d[i] = d; r.u[i] = u;
		r.n = Math.min(r.n + 1, ck.n);
	}
	function peak(ck, r, key){ var m = 0, a = r[key], i, k; for(i = 0; i < r.n; i++){ k = at(ck, r.n, i); if(a[k] > m) m = a[k]; } return m; }
	/* Line and area paths of one series; a gap (hidden page, failed request) breaks the line instead of bridging it */
	function trace(ck, r, key, y, base){
		var line = '', area = '', s = '', a = r[key], first, prev = -1, i, k;
		function flush(){ line += s; area += s + 'L' + ck.xs[prev] + ' ' + base + 'L' + ck.xs[first] + ' ' + base + 'Z'; }
		for(i = 0; i < r.n; i++){
			k = at(ck, r.n, i);
			if(prev >= 0 && ck.t[k] - ck.t[prev] > POLL * 2.5){ flush(); prev = -1; }
			if(prev < 0){ first = k; s = 'M'; } else s += 'L';
			s += ck.xs[k] + ' ' + y(a[k]).toFixed(1);
			prev = k;
		}
		if(prev >= 0) flush();
		return {line:line, area:area};
	}
	/* Draws rates into a series set {dA, dL, uA, uL}; returns the y functions for the head dots */
	function plot(s, ck, r, W, H, pad, sd, su){
		var mid = su ? H / 2 : H - 1, half = mid - pad, last = ck.t[at(ck, 1, 0)], p, i, k;
		function x(t){ return W - (last - t) / WIN * W; }
		function yd(v){ return mid - Math.min(v / sd.v, 1) * half; }
		function yu(v){ return mid + Math.min(v / su.v, 1) * half; }
		/* Every peer's graph is equally wide: where the samples lie is worked out once a second for all of them */
		if(ck.W !== W){
			ck.W = W;
			for(i = 0; i < ck.n; i++){ k = at(ck, ck.n, i); ck.xs[k] = x(ck.t[k]).toFixed(1); }
		}
		p = trace(ck, r, 'd', yd, mid);
		s.dA.setAttribute('d', p.area); s.dL.setAttribute('d', p.line);
		if(su){
			p = trace(ck, r, 'u', yu, mid);
			s.uA.setAttribute('d', p.area); s.uL.setAttribute('d', p.line);
		}
		return {x:x, yd:yd, yu:yu, mid:mid, half:half};
	}
	function series(bt, grad){
		return {
			dA:svg('path', {'class':'area d', fill:grad ? 'url(#dcFlowD)' : null}), dL:svg('path', {'class':'line d'}),
			uA:bt ? svg('path', {'class':'area u', fill:grad ? 'url(#dcFlowU)' : null}) : null, uL:bt ? svg('path', {'class':'line u'}) : null
		};
	}
	function readout(cls, label){
		var v = h('b', {'class':'rdv num'});
		return {v:v, el:h('div', {'class':'rd ' + cls}, [h('span', {'class':'rdl'}, [h('i', {'aria-hidden':'true'}), label]), v])};
	}
	function setSpeed(el, b){
		var p = DC.fspeedParts(b);
		if(el.textContent !== p[0] + p[1]) add(clear(el), [p[0], h('small', {text:p[1]})]);
	}
	function flowChart(bt){
		var c = {bt:bt, H:bt ? 132 : 96};
		c.s = series(bt, true);
		c.grid = svg('g', {'class':'grid'});
		c.mark = svg('line', {'class':'mark', y1:0, y2:c.H});
		c.markText = svg('text', {'class':'mark', y:12, 'text-anchor':'end'}, DC.t('Recording started'));
		c.dP = svg('circle', {'class':'head d', r:3.5});
		c.uP = bt ? svg('circle', {'class':'head u', r:3.5}) : null;
		c.svg = svg('svg', {'class':'flowsvg', height:c.H, role:'img', 'aria-label':bt ? DC.t('Download and upload speed over the last two minutes') : DC.t('Download speed over the last two minutes')}, [
			svg('defs', null, [
				svg('linearGradient', {id:'dcFlowD', x1:0, y1:0, x2:0, y2:1}, [svg('stop', {offset:0, 'class':'g0'}), svg('stop', {offset:1, 'class':'g1'})]),
				bt ? svg('linearGradient', {id:'dcFlowU', x1:0, y1:1, x2:0, y2:0}, [svg('stop', {offset:0, 'class':'g0'}), svg('stop', {offset:1, 'class':'g1'})]) : null
			]),
			c.grid, c.mark, c.markText, c.s.dA, c.s.uA, c.s.dL, c.s.uL, c.dP, c.uP
		]);
		c.top = h('span', {'class':'flowlbl top num', 'aria-hidden':'true'});
		c.bot = bt ? h('span', {'class':'flowlbl bot num', 'aria-hidden':'true'}) : null;
		c.dn = readout('d', DC.t('Download speed'));
		c.up = bt ? readout('u', DC.t('Upload speed')) : null;
		c.el = h('div', {'class':'traffic'}, [
			h('div', {'class':'flowread'}, [c.dn.el, c.up ? c.up.el : null]),
			h('div', {'class':'flowplot'}, [c.svg, c.top, c.bot]),
			h('div', {'class':'flowaxis', 'aria-hidden':'true'}, [h('span', {text:DC.t('2 min ago')}), h('span', {text:DC.t('Now')})])
		]);
		return c;
	}
	function drawFlow(c, ck, r, t0){
		var W = c.svg.getBoundingClientRect().width, H = c.H, p, sd, su = null, g, xs, cur;
		if(!W || !r.n) return;
		cur = at(ck, 1, 0);
		sd = nice(peak(ck, r, 'd'), 64 * 1024);
		if(c.bt) su = nice(peak(ck, r, 'u'), 64 * 1024);
		p = plot(c.s, ck, r, W - 4, H, 8, sd, su);
		if(c.W !== W){
			c.W = W;
			c.svg.setAttribute('viewBox', '0 0 ' + W + ' ' + H);
			clear(c.grid);
			g = function(y, cls){ c.grid.appendChild(svg('line', {'class':cls, x1:0, x2:W, y1:y, y2:y})); };
			g(Math.round(p.mid - p.half) + 0.5, 'cap');
			g(Math.round(p.mid) - 0.5, 'base');
			if(su) g(Math.round(p.mid + p.half) - 0.5, 'cap');
		}
		c.dP.setAttribute('cx', W - 4); c.dP.setAttribute('cy', p.yd(r.d[cur]));
		if(su){ c.uP.setAttribute('cx', W - 4); c.uP.setAttribute('cy', p.yu(r.u[cur])); }
		/* Where recording began: everything left of it is before the tab was opened */
		xs = Math.round(p.x(t0)) + 0.5;
		c.mark.setAttribute('x1', xs); c.mark.setAttribute('x2', xs);
		c.mark.style.display = xs > 0 ? '' : 'none';
		c.markText.setAttribute('x', xs - 6);
		c.markText.style.display = xs > 96 ? '' : 'none';
		setText(c.top, sd.label);
		if(su) setText(c.bot, su.label);
		setSpeed(c.dn.v, r.d[cur]);
		if(c.up) setSpeed(c.up.v, r.u[cur]);
	}

	function peersTab(t){
		var id = t.id, bt = t.proto === 'bt', gen = D.flowGen = (D.flowGen || 0) + 1, t0 = Date.now();
		var chart = flowChart(bt), ck = clock(), all = rates(), kvBox = h('div'), kvKey = null, trkBox = h('div'), trkKey = '', list = null, note = null, rows = {}, order = [], sorted = false, pubOpen = false;
		clear(D.body);
		add(D.body, [chart.el, kvBox, trkBox]);
		if(bt){
			list = h('div', {'class':'items peers'}, h('div', {'class':'item phead', 'aria-hidden':'true'}, [h('span'), h('span', {text:DC.t('Peer and client')}),
				h('em', null, [h('span', {text:'↓'}), h('span', {text:'↑'}), h('span', {text:DC.t('Progress')})])]));
			note = h('p', {'class':'note', text:DC.t('All peer graphs share one scale: download goes up, upload goes down.')});
			list.hidden = note.hidden = true;
			add(D.body, [list, note]);
		}
		function current(){ return D.tab === 'peers' && D.id === id && D.flowGen === gen; }
		function peerRow(){
			var r = {rates:rates(), seed:null, W:-1, s:series(true, false)};
			r.ip = h('b', {'class':'mono'}); r.client = h('small');
			r.dn = h('span'); r.up = h('span'); r.pct = h('span');
			r.mid = svg('line', {'class':'mid', x1:0, y1:12, y2:12});
			r.svg = svg('svg', {'class':'spark', height:24, 'aria-hidden':'true'}, [r.mid, r.s.dA, r.s.uA, r.s.dL, r.s.uL]);
			r.ic = icon('user');
			r.el = h('div', {'class':'item'}, [r.ic, h('span', null, [r.ip, r.client]), h('em', {'class':'num'}, [r.dn, r.up, r.pct]), r.svg]);
			return r;
		}
		function updPeers(ps){
			var seen = {}, i, k, p, r, md = 0, mu = 0, sd, su, W;
			ps = ps.slice();
			/* The first answer is ordered by traffic; later peers join at the end so rows never jump while being read */
			if(!sorted){ ps.sort(function(a, b){ return (b.down_rate + b.up_rate) - (a.down_rate + a.up_rate); }); sorted = true; }
			for(i = 0; i < ps.length; i++){
				p = ps[i]; k = p.ip + ':' + p.port;
				if(seen[k]) continue;
				seen[k] = true;
				r = rows[k];
				if(!r){
					if(order.length >= MAXPEERS) continue;
					r = rows[k] = peerRow(); order.push(k); list.appendChild(r.el);
					r.ip.textContent = p.ip;
				}
				if(r.seed !== !!p.seeder){
					r.seed = !!p.seeder;
					var ic = icon(r.seed ? 'seed' : 'user');
					r.el.replaceChild(ic, r.ic); r.ic = ic;
				}
				setText(r.client, p.client || '');
				setText(r.dn, DC.fspeed(p.down_rate)); setText(r.up, DC.fspeed(p.up_rate));
				setText(r.pct, Math.floor((p.progress || 0) * 100) + '%');
				record(ck, r.rates, p.down_rate || 0, p.up_rate || 0);
			}
			for(i = order.length - 1; i >= 0; i--){
				if(seen[order[i]]) continue;
				DC.remove(rows[order[i]].el); delete rows[order[i]]; order.splice(i, 1);
			}
			list.hidden = note.hidden = !order.length;
			if(!order.length) return;
			for(i = 0; i < order.length; i++){ r = rows[order[i]].rates; md = Math.max(md, peak(ck, r, 'd')); mu = Math.max(mu, peak(ck, r, 'u')); }
			sd = nice(md, 16 * 1024); su = nice(mu, 16 * 1024);
			W = rows[order[0]].svg.getBoundingClientRect().width;
			if(!W) return;
			for(i = 0; i < order.length; i++){
				r = rows[order[i]];
				if(r.W !== W){ r.W = W; r.svg.setAttribute('viewBox', '0 0 ' + W + ' 24'); r.mid.setAttribute('x2', W); }
				plot(r.s, ck, r.rates, W, 24, 1, sd, su);
			}
		}
		/* A tracker's message is the tracker's own text, except what the torrent engine says itself: about a certificate it cannot
		   verify and about UDP trackers behind an HTTP proxy. Those are shown in the page's language */
		var TRK_CERT = 'its certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date';
		var TRK_UDP = 'an HTTP proxy cannot carry UDP trackers';
		function trkMsg(m){
			if(m === TRK_CERT) return DC.t('its certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date');
			return m === TRK_UDP ? DC.t('an HTTP proxy cannot carry UDP trackers') : m;
		}
		/* What each tracker reports, from the source status (read again every 30 seconds); the public list folds into one row */
		function trkRow(tr){
			var st = {working:['ok', DC.t('Working'), ''], unregistered:['bad', DC.t('Reports that this torrent does not exist'), 'bad'], not_contacted:['', DC.t('Not contacted yet'), '']}[tr.state];
			if(!st) st = ['warn', tr.message ? DC.t('Cannot be reached: {error} (failed {n} times)', {error:trkMsg(tr.message), n:tr.fails}) : DC.t('Cannot be reached (failed {n} times)', {n:tr.fails}), 'warn'];
			function count(n){ return n >= 0 ? h('em', {role:'cell', text:String(n)}) : h('em', {'class':'none', role:'cell', text:'—'}); }
			return h('div', {'class':'trk-row', role:'row'}, [h('span', {'class':'trk-dot ' + st[0], role:'cell'}),
				h('span', {role:'cell'}, [h('b', {text:tr.host || tr.url, title:tr.url}), h('small', {'class':st[2], text:st[1]})]), count(tr.seeds), count(tr.leechers)]);
		}
		function updTrk(){
			var hx = D.extra && D.extra.health, trs = (hx && hx.trackers) || [], own = [], pub = [], seeding = 0, i, key, kids, more;
			if(D.extraAt && !D.extraBusy && Date.now() - D.extraAt > 30000) loadExtra();
			key = JSON.stringify(trs) + '|' + D.trkOpen;
			if(key === trkKey) return;
			trkKey = key;
			clear(trkBox);
			if(!trs.length) return;
			for(i = 0; i < trs.length; i++){
				(trs[i].public ? pub : own).push(trs[i]);
				if(trs[i].public && trs[i].state === 'working' && trs[i].seeds > 0) seeding++;
			}
			kids = [h('div', {'class':'trk-head', role:'row'}, [h('span', {role:'columnheader'}), h('span', {role:'columnheader', text:DC.t('Tracker')}), h('span', {role:'columnheader', text:DC.t('Seeds')}), h('span', {role:'columnheader', text:DC.t('Downloading')})])];
			for(i = 0; i < own.length; i++) kids.push(trkRow(own[i]));
			if(pub.length){
				more = h('button', {'class':'trk-more', type:'button', 'aria-expanded':D.trkOpen ? 'true' : 'false', onclick:function(){ D.trkOpen = !D.trkOpen; updTrk(); }},
					[h('span', {text:DC.t('Public tracker list: {n} trackers, {m} report complete copies', {n:pub.length, m:seeding})}), icon('chev')]);
				kids.push(h('div', {'class':'trk-fold', role:'row'}, h('span', {role:'cell'}, more)));
				if(D.trkOpen) for(i = 0; i < pub.length; i++) kids.push(trkRow(pub[i]));
			}
			add(trkBox, [h('p', {'class':'trk-sub', text:DC.t('What the trackers report')}), h('div', {'class':'trk', role:'table', 'aria-label':DC.t('Trackers')}, kids),
				h('p', {'class':'note trk-note', text:DC.t('Downloader counts include this NAS.')})]);
		}
		function updKv(n){
			var x = task(), ex = D.extra || {}, tk = ex.trackers || [], pub = ex.public_trackers || [], xt = ex.task, det = null, addTrk, key;
			if(!bt) return;
			updTrk();
			/* The table above lists every tracker; without it (a finished torrent) the added ones are listed here */
			if(ex.health && (ex.health.trackers || []).length) tk = pub = [];
			addTrk = xt && !xt.private && DC.can('tasks:control');
			key = JSON.stringify([n, (x && x.seeds) || 0, tk, pub, addTrk]);
			if(key === kvKey) return;
			kvKey = key;
			clear(kvBox);
			/* Drawn again whenever the number of peers changes: the public list stays open once opened */
			if(pub.length) det = h('details', {open:pubOpen, ontoggle:function(){ pubOpen = det.open; }}, [h('summary', {text:DC.t('{n} trackers', {n:pub.length})}), h('div', {'class':'mono pre', text:pub.join('\n')})]);
			kvBox.appendChild(h('dl', {'class':'kv num'}, [
				h('dt', {text:DC.t('Connected')}), h('dd', {text:DC.t('{n} users', {n:n})}),
				h('dt', {text:DC.t('Seeds')}), h('dd', {text:DC.t('{n}', {n:(x && x.seeds) || 0})}),
				tk.length ? h('dt', {text:DC.t('Extra trackers')}) : null, tk.length ? h('dd', {'class':'mono pre', text:tk.join('\n')}) : null,
				det ? h('dt', {text:DC.t('Public tracker list')}) : null, det ? h('dd', null, det) : null
			]));
			if(addTrk) kvBox.appendChild(h('div', {'class':'srcs'}, btn('plus', DC.t('Add tracker…'), function(){ trackerDialog(task() || t); })));
		}
		function load(){
			if(!current()) return;
			/* Nothing is sampled while the page is hidden; the chart shows that stretch as a gap */
			if(document.hidden){ D.peerTimer = setTimeout(load, POLL); return; }
			var asked = Date.now();
			DC.api.get('tasks/' + id + '/peers', null, {quiet:true}).then(function(r){
				if(!current()) return;
				var ps = r.peers || [];
				tick(ck, Date.now());
				record(ck, all, r.down_rate || 0, r.up_rate || 0);
				if(bt){ updKv(ps.length); updPeers(ps); }
				drawFlow(chart, ck, all, t0);
				D.peerTimer = setTimeout(load, Math.max(250, POLL - (Date.now() - asked)));
			}, function(){ if(current()) D.peerTimer = setTimeout(load, POLL * 3); });
		}
		updKv(t.peers || 0);
		load();
	}

	function logTab(t){
		var lines = (D.extra && D.extra.log) || [], ul = h('ul', {'class':'log num'}), i;
		clear(D.body);
		if(!lines.length){ D.body.appendChild(h('p', {'class':'note', text:DC.t('No records yet.')})); return; }
		for(i = 0; i < lines.length; i++) ul.appendChild(h('li', null, [h('time', {text:DC.ftime(lines[i].time)}), h('span', {text:lines[i].msg})]));
		D.body.appendChild(ul);
	}

	DC.detail = {open:open, close:close, live:live, current:function(){ return D.id; }};
})();
