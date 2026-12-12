/* Add flow: one paste field (any kind of link), then a dialog that decides files, folders, account and auto-removal. */
(function(){
	'use strict';
	var DC = window.DC, h = DC.h, add = DC.add, clear = DC.clear, icon = DC.icon, ibtn = DC.ibtn, btn = DC.btn, R = DC.R;

	var KIND_ICON = {empty:'link', url:'link', mixed:'link', page:'link', magnet:'magnet', torrent:'torrent', bad:'error', search:'search'};
	var KIND_TEXT = {url:DC.t('URL'), page:DC.t('Web page'), magnet:DC.t('Magnet'), torrent:DC.t('Torrent file')};
	var UNSUPPORTED = {'mega.nz':'MEGA', 'mega.co.nz':'MEGA'};

	function hostOf(u){ var m = /^[a-z]+:\/\/(?:[^@\/]*@)?(?:www\.)?([^\/:?#]+)/i.exec(u); return m ? m[1].toLowerCase() : ''; }
	function hostMatch(host, list){
		var i;
		for(i = 0; i < list.length; i++) if(host === list[i] || host.slice(-list[i].length - 1) === '.' + list[i]) return true;
		return false;
	}
	/* File-hosting link: {name, acct} where acct says whether the user has an account for it (unknown = true);
	   free marks services that need no account (public Google Drive links). */
	function hosterInfo(s){ return {name:s.title || s.id, id:s.id, acct:!s.no_account, free:!!s.no_account}; }
	function hosterOf(u){
		var host = hostOf(u), k, svcs = (DC.S.me && DC.S.me.hosters) || [], i, s;
		if(!host) return null;
		for(k in UNSUPPORTED) if(host === k || host.slice(-k.length - 1) === '.' + k) return {name:UNSUPPORTED[k], acct:false, unsupported:true};
		for(i = 0; i < svcs.length; i++){
			s = svcs[i];
			if(s.hosts && hostMatch(host, s.hosts)) return hosterInfo(s);
		}
		return null;
	}
	/* The service the server matched a link to, by its id */
	function hosterById(id){
		var svcs = (DC.S.me && DC.S.me.hosters) || [], i;
		for(i = 0; i < svcs.length; i++) if(svcs[i].id === id) return hosterInfo(svcs[i]);
		return {name:id, id:id, acct:true};
	}
	function nameFrom(u){
		var m = /[?&]dn=([^&]+)/.exec(u), p;
		try{
			if(m) return decodeURIComponent(m[1].replace(/\+/g, ' '));
			p = u.replace(/[?#].*$/, '').split('/');
			return decodeURIComponent(p[p.length - 1] || p[2] || u).replace(/\.torrent$/i, '');
		}catch(e){ return u; }
	}
	/* thunder:// (Xunlei), flashget:// and qqdl:// carry the real URL in base64; the server decodes them too. A URL that is not
	   UTF-8 (GBK file names) keeps its bytes, percent-encoded. */
	function unwrap(u){
		var i, m, b, s, head, tail, out;
		for(i = 0; i < 3; i++){
			m = /^(thunder|flashget|qqdl):\/\/([^&]+)/i.exec(u);
			if(!m) return u;
			head = {thunder:'AA', flashget:'[FLASHGET]'}[m[1].toLowerCase()] || '';
			tail = {thunder:'ZZ', flashget:'[FLASHGET]'}[m[1].toLowerCase()] || '';
			try{ b = window.atob(decodeURIComponent(m[2]).replace(/\/+$/, '').replace(/-/g, '+').replace(/_/g, '/')); }catch(e){ return u; }
			if(b.length < head.length + tail.length || b.slice(0, head.length) !== head || b.slice(b.length - tail.length) !== tail) return u;
			b = b.slice(head.length, b.length - tail.length).replace(/^\s+|\s+$/g, '');
			try{ s = decodeURIComponent(escape(b)); }catch(e2){
				out = [];
				for(m = 0; m < b.length; m++) out.push(b.charCodeAt(m) >= 0x80 ? '%' + b.charCodeAt(m).toString(16).toUpperCase() : b.charAt(m));
				s = out.join('');
			}
			if(!s) return u;
			u = s;
		}
		return u;
	}
	function detect(text){
		var re = /(magnet:\?[^\s"'<>]+|(?:https?|s?ftps?|scp|thunder|flashget|qqdl):\/\/[^\s"'<>]+)/ig, m, out = [], seen = {}, kinds = {}, keys = [], k, l, host;
		if(!text.replace(/\s+/g, '')) return {kind:'empty', items:[]};
		while((m = re.exec(text))){
			l = unwrap(m[1].replace(/[),.;。，、）」』]+$/, ''));
			if(seen[l]) continue;
			seen[l] = 1;
			host = /^magnet:/i.test(l) ? null : hosterOf(l);
			if(/^magnet:/i.test(l)) k = 'magnet';
			else if(/\.torrent(\?.*)?$/i.test(l)) k = 'torrent';
			else if(!host && /^https?:/i.test(l) && /(\/|\.html?|\.php|\.aspx?)$/i.test(l.replace(/[?#].*$/, ''))) k = 'page';
			else k = 'url';
			out.push({kind:k, text:l, name:nameFrom(l), host:host}); kinds[k] = 1;
		}
		if(!out.length) return {kind:'bad'};
		for(k in kinds) keys.push(k);
		return {kind:keys.length === 1 ? keys[0] : 'mixed', items:out, loose:text.replace(re, '').replace(/\s+/g, '').length > 0};
	}

	/* ---------- paste field: inline on wide screens, in a sheet on phones ---------- */
	/* on (optional) replaces the default handlers: {type(), enter(), files(fileList), paste()} */
	function pasteBox(sheet, on){
		var pb = {lastKind:null, sheet:sheet};
		on = on || {};
		pb.kind = h('div', {'class':'kind'}, icon('link'));
		pb.input = h('textarea', {'class':'addInput', rows:'1', 'aria-label':DC.t('URLs or magnet links to download'), placeholder:DC.t('Paste URLs or magnet links'), autocapitalize:'off', autocomplete:'off', spellcheck:'false', enterkeyhint:'go',
			oninput:function(){ onInput(pb); if(on.type) on.type(); }, onkeydown:function(e){ if(e.key === 'Enter' && !e.shiftKey){ e.preventDefault(); if(on.enter) on.enter(); else submit(pb); } },
			onpaste:function(){ if(on.paste) setTimeout(function(){ onInput(pb); on.paste(); }, 0); }});
		/* No accept filter: iOS greys out .torrent files it has no type for, so the extension is checked after picking. */
		pb.file = h('input', {type:'file', hidden:true, multiple:true, onchange:function(){
			var files = this.files;
			DC.track('add_pick');
			if(on.files) on.files(files); else openTorrents(files);
			this.value = '';
		}});
		pb.hint = h('div', {'class':'addHint'});
		return pb;
	}
	/* What this NAS can download, from the engines' capabilities (a missing engine drops its kinds) */
	function protocols(){
		var me = DC.S.me || {}, c = me.url_caps || {}, out = [];
		if(c.urls) out.push('HTTP', 'HTTPS');
		if(c.ftp) out.push('FTP', 'FTPS');
		if(c.sftp) out.push('SFTP');
		if(c.scp) out.push('SCP');
		if(me.bt_engine) out.push(DC.t('Magnet link'), DC.t('Torrent file'));
		return out.join(DC.t(', '));
	}
	function hintIdle(pb){
		var list = protocols();
		clear(pb.hint).className = 'addHint';
		if(!pb.sheet) pb.hint.appendChild(h('span', {text:DC.t('Paste one or more URLs, magnet links, text containing links, or a web page URL. You can also drag .torrent files into the window.')}));
		if(pb.searchable) pb.hint.appendChild(h('span', {text:DC.t('Or type a few words to search for torrents.')}));
		if(list) pb.hint.appendChild(h('span', {'class':'protos', text:DC.t('Supported: {list}', {list:list})}));
	}
	/* One line of words without a link (2 to 200 characters), while a search source can be searched: the add window offers
	   to search for them instead of saying there is nothing to add */
	function searchWords(text){
		var s = String(text || '').replace(/^\s+|\s+$/g, ''), n = s.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, '_').length;
		if(!DC.search || !DC.search.ready() || n < 2 || n > 200 || /[\r\n]/.test(s)) return '';
		return s;
	}
	function onInput(pb){
		var el = pb.input, d = detect(el.value), one, hint = pb.hint, words = pb.searchable && d.kind === 'bad' ? searchWords(el.value) : '', kind = words ? 'search' : d.kind;
		el.style.height = 'auto'; el.style.height = Math.min(el.scrollHeight, pb.sheet ? 200 : 120) + 'px';
		if(pb.go) pb.go.disabled = d.kind === 'empty' || d.kind === 'bad';
		if(kind !== pb.lastKind){
			pb.lastKind = kind;
			pb.kind.className = 'kind k-' + kind;
			clear(pb.kind).appendChild(icon(KIND_ICON[kind], kind === 'empty' ? '' : 'play'));
		}
		if(words !== (pb.words || '')){ pb.words = words; if(pb.onWords) pb.onWords(); }
		if(d.kind === 'empty'){ hintIdle(pb); return; }
		if(words){ hint.className = 'addHint'; hint.textContent = DC.t('Press Enter to search torrents for “{text}”.', {text:words}); return; }
		hint.className = 'addHint' + (d.kind === 'bad' ? ' bad' : '');
		one = d.items && d.items.length === 1 ? d.items[0] : null;
		if(d.kind === 'bad') hint.textContent = DC.t('No downloadable link found. Supported: {list}.', {list:protocols()});
		else if(!one) hint.textContent = d.loose ? DC.t('Found {n} links in the text. Select the items to download below.', {n:d.items.length}) : DC.t('{n} links. Select the items to download below.', {n:d.items.length});
		else if(one.kind === 'page') hint.textContent = DC.t('This is a web page. The download links on it are listed below.');
		else if(one.kind === 'magnet') hint.textContent = DC.t('Choose where to save, then click “Start download”. Once the file list is available, you can choose which files to download.');
		else if(one.kind === 'torrent') hint.textContent = DC.t('This is a .torrent file URL; the file will be downloaded first.');
		else if(one.host) hint.textContent = one.host.unsupported ? DC.t('{service} is not supported yet.', {service:one.host.name})
			: one.host.free ? DC.t('Downloads from {service}. Files shared with “Anyone with the link” need no account.', {service:one.host.name})
			: DC.t('Signs in with your {service} account to download.', {service:one.host.name});
		else hint.textContent = DC.t('Choose where to save, then click “Start download”.');
	}
	function submit(pb){
		var d = detect(pb.input.value);
		if(d.kind === 'empty' || d.kind === 'bad'){ pb.input.focus(); return; }
		DC.track(d.loose && d.items.length > 1 ? 'add_text' : 'add_paste');
		if(d.loose && d.items.length > 1){
			/* Pasted text: let the server classify the links (file hosts, pages) */
			DC.api.post('tasks/extract', {text:pb.input.value}).then(function(r){
				var items = [], i, l;
				for(i = 0; i < (r.links || []).length; i++){
					l = r.links[i];
					items.push({kind:l.kind, text:l.url, name:l.name || nameFrom(l.url), host:l.hoster ? hosterById(l.hoster) : (l.kind === 'magnet' ? null : hosterOf(l.url))});
				}
				openAdd(items.length ? items : d.items);
			}, function(){ openAdd(d.items); });
			return;
		}
		openAdd(d.items);
	}
	function openTorrents(fileList){
		var files = [], bad = [], i;
		for(i = 0; i < (fileList ? fileList.length : 0); i++){
			if(/\.torrent$/i.test(fileList[i].name)) files.push(fileList[i]);
			else bad.push(fileList[i].name);
		}
		if(bad.length && !files.length){ DC.toast(DC.t('{file} is not a .torrent file', {file:bad[0]})); return; }
		if(!files.length) return;
		var items = [];
		for(i = 0; i < files.length; i++) items.push({kind:'torrentfile', file:files[i], text:files[i].name, name:files[i].name.replace(/\.torrent$/i, '')});
		openAdd(items);
	}

	/* ---------- folder picker: an inline panel under its button, so it works inside dialogs. A row takes that folder, the
	   arrow beside it opens it, the path on top leads back up; it opens on the folder that holds the current choice. A
	   folder that is gone gives way to the nearest one that still exists. opts: noFree (the caller shows free space
	   itself), noneLabel (the choice for no folder, with allowNone). ---------- */
	var FP_FILTER = 30, FP_MAX = 300;
	function parentOf(p){ return p && p.indexOf('/') >= 0 ? p.replace(/\/[^\/]*$/, '') : ''; }
	function folderPicker(id, initial, allowNone, onChange, opts){
		opts = opts || {};
		var fp = {value:initial || ''}, gen = 0, cur = null, busyT = null, api = opts.api || DC.api;
		var noneLabel = opts.noneLabel || DC.t('Don\'t move (keep in temporary location)');
		var label = h('span', {'class':'fp-path'});
		var trigger = h('button', {'class':'ib fpick-btn', type:'button', id:id, 'aria-expanded':'false', 'aria-controls':id + 'Panel',
			onclick:function(){ if(panel.hidden) open(parentOf(fp.value), fp.value); else close(false); }}, [icon('folder'), label, icon('chev', 'chev')]);
		var back = ibtn('back', DC.t('Up one level'), function(){ if(cur && cur.path) open(parentOf(cur.path), cur.path); });
		var crumbs = h('div', {'class':'fpcrumbs'});
		var note = h('p', {'class':'note warn', role:'status', hidden:true});
		var filter = h('input', {type:'search', 'class':'fpfilter', placeholder:DC.t('Filter folders'), 'aria-label':DC.t('Filter folders'), hidden:true,
			oninput:function(){ if(cur) fill(cur.r.folders || [], null); }});
		var list = h('div', {'class':'fplist'});
		var free = h('p', {'class':'note num fpfree', hidden:true});
		var msg = h('span', {'class':'fpmsg'});
		var noneB = allowNone ? h('button', {'class':'ib linkish', type:'button', onclick:function(){ set(''); }}, [icon('close'), noneLabel]) : null;
		var newB = h('button', {'class':'ib linkish', type:'button', hidden:true, onclick:function(){ newB.hidden = true; newRow.hidden = false; newIn.value = ''; newIn.focus(); }}, [icon('plus'), DC.t('New folder')]);
		var useB = btn(null, '', function(){ if(cur && cur.path) set(cur.path); }, 'pri');
		useB.hidden = true;
		var newIn = h('input', {type:'text', maxlength:'255', placeholder:DC.t('New folder name'), 'aria-label':DC.t('New folder name'), autocapitalize:'off',
			onkeydown:function(e){ if(e.key === 'Enter'){ e.preventDefault(); create(); } }});
		var createB = btn(null, DC.t('Create'), function(){ create(); }, 'pri');
		var newRow = h('div', {'class':'fpnew', hidden:true}, [newIn, createB, btn(null, DC.t('Cancel'), function(){ hideNew(true); })]);
		var foot = h('div', {'class':'fpfoot'}, [noneB, newB, msg, useB]);
		var panel = h('div', {'class':'fpick', id:id + 'Panel', role:'group', 'aria-label':DC.t('Choose a folder'), hidden:true}, [
			h('div', {'class':'fphead'}, [back, crumbs]), note, filter, list, free,
			foot, newRow]);

		function paint(){
			var v = fp.value, k = v.lastIndexOf('/');
			clear(label);
			trigger.title = v;
			if(!v){ label.className = 'fp-path none'; label.textContent = allowNone ? noneLabel : DC.t('Select…'); return; }
			label.className = 'fp-path mono';
			if(k >= 0) label.appendChild(h('span', {'class':'fp-dir', text:v.slice(0, k + 1)}));
			label.appendChild(h('span', {'class':'fp-leaf', text:v.slice(k + 1)}));
		}
		function set(v){
			fp.value = v; paint(); close(true);
			if(onChange) onChange(v);
		}
		function close(focus){
			gen++; clearTimeout(busyT);
			panel.hidden = true; panel.classList.remove('busy');
			trigger.setAttribute('aria-expanded', 'false');
			hideNew(false);
			if(focus) trigger.focus();
		}
		function hideNew(focus){ newRow.hidden = true; newB.hidden = !canMake(); if(focus) newB.focus(); }
		function canMake(){ return !!(cur && cur.path && cur.r.choosable !== false && DC.isAdmin()); }
		/* path: the folder to show; focusPath: the row to focus (the folder we came from, or the current choice);
		   missing: a folder that turned out not to exist on the way here */
		function open(path, focusPath, missing){
			var my = ++gen;
			if(panel.hidden){ cur = null; panel.hidden = false; trigger.setAttribute('aria-expanded', 'true'); }
			clearTimeout(busyT);
			if(cur) busyT = setTimeout(function(){ panel.classList.add('busy'); }, 150);
			else{
				crumbsFor(path); back.hidden = !path;
				note.hidden = filter.hidden = free.hidden = foot.hidden = newRow.hidden = true;
				clear(list).appendChild(h('div', {'class':'loading'}, [icon('check'), DC.t('Loading…')]));
			}
			panel.setAttribute('aria-busy', 'true');
			api.get('folders', path ? {path:path} : null).then(function(r){
				if(my === gen) render(path, r, focusPath, missing);
			}, function(e){
				if(my !== gen) return;
				if(path && (e.code === 'folder_not_found' || e.code === 'folder_not_allowed')) open(parentOf(path), null, missing || path);
				else failed(path, e);
			});
		}
		function done(){ clearTimeout(busyT); panel.classList.remove('busy'); panel.removeAttribute('aria-busy'); }
		function render(path, r, focusPath, missing){
			var here = !!path && r.choosable !== false, target;
			done();
			cur = {path:path, r:r};
			crumbsFor(path);
			back.hidden = !path;
			note.hidden = !missing;
			note.textContent = missing ? DC.t('“{path}” was not found; showing the folder above it.', {path:missing}) : '';
			filter.value = '';
			filter.hidden = (r.folders || []).length <= FP_FILTER;
			target = fill(r.folders || [], focusPath);
			free.hidden = !(path && r.free >= 0 && !opts.noFree);
			free.textContent = free.hidden ? '' : DC.t('{size} available.', {size:DC.fsize(r.free)});
			useB.hidden = !here;
			useB.lastChild.textContent = here ? DC.t('Use “{name}”', {name:path.slice(path.lastIndexOf('/') + 1)}) : '';
			msg.textContent = !path ? '' : r.writable === false ? DC.t('This folder cannot be written to. Choose another folder.') : !here ? DC.t('Choose one of the folders below.') : '';
			hideNew(false);
			foot.hidden = !(noneB || here || msg.textContent || !newB.hidden);
			if(target){ target.focus({preventScroll:true}); if(target.scrollIntoView) target.scrollIntoView({block:'nearest'}); }
		}
		function failed(path, e){
			done();
			crumbsFor(path);
			back.hidden = !path;
			note.hidden = true; filter.hidden = true; free.hidden = true; useB.hidden = true; newB.hidden = true; newRow.hidden = true; msg.textContent = '';
			foot.hidden = !noneB;
			clear(list).appendChild(h('div', {'class':'fperr'}, [h('p', {'class':'note warn', text:DC.errText(e)}), btn('retry', DC.t('Retry'), function(){ open(path, null); })]));
		}
		/* The rows matching the filter, at most FP_MAX of them; returns the row to focus (focusPath's, else the first) */
		function fill(fs, focusPath){
			var q = filter.value.replace(/^\s+|\s+$/g, '').toLowerCase(), hits = [], i, row, first = null, want = null;
			for(i = 0; i < fs.length; i++) if(!q || fs[i].name.toLowerCase().indexOf(q) >= 0) hits.push(fs[i]);
			clear(list);
			for(i = 0; i < hits.length && i < FP_MAX; i++){
				row = rowOf(hits[i]);
				list.appendChild(row);
				if(!first) first = row.firstChild;
				if(focusPath && hits[i].path === focusPath) want = row.firstChild;
			}
			if(hits.length > FP_MAX) list.appendChild(h('p', {'class':'note', text:DC.t('{n} more folders are not listed. Use the filter to narrow them down.', {n:hits.length - FP_MAX})}));
			if(!hits.length) list.appendChild(h('p', {'class':'note', text:q ? DC.t('No matching folders.') : DC.t('No subfolders.')}));
			return want || first;
		}
		function rowOf(f){
			var sel = !!fp.value && f.path === fp.value, ok = f.choosable !== false, meta = '';
			if(f.writable === false) meta = DC.t('Read only');
			else if(sel) meta = DC.t('Current choice');
			else if(f.free >= 0) meta = DC.t('{size} free', {size:DC.fsize(f.free)});
			return h('div', {'class':'fprow' + (sel ? ' sel' : '') + (ok ? '' : ' ro')}, [
				h('button', {'class':'ib fpitem', type:'button', 'aria-current':sel ? 'true' : null, onclick:function(){ if(ok) set(f.path); else open(f.path, null); }},
					[icon(f.writable === false ? 'lock' : sel ? 'done' : 'folder'), h('span', {'class':'nm', text:f.name}), meta ? h('small', {'class':'num', text:meta}) : null]),
				h('button', {'class':'fpgo', type:'button', 'aria-label':DC.t('Open “{name}”', {name:f.name}), title:DC.t('Open “{name}”', {name:f.name}), onclick:function(){ open(f.path, null); }}, icon('chev'))
			]);
		}
		/* Shared folders › Share › … › Parent › Folder: long paths keep their first folder and the last two */
		function crumbsFor(path){
			var segs = path ? path.split('/') : [], items = [], i;
			clear(crumbs);
			items.push(crumb(DC.t('Shared folders'), '', segs[0] || null, !segs.length));
			for(i = 0; i < segs.length; i++){
				if(segs.length > 4 && i >= 1 && i < segs.length - 2){
					if(i === 1) items.push(h('span', {'class':'fpell', 'aria-hidden':'true', text:'…'}));
					continue;
				}
				items.push(crumb(segs[i], segs.slice(0, i + 1).join('/'), i + 1 < segs.length ? segs.slice(0, i + 2).join('/') : null, i === segs.length - 1));
			}
			for(i = 0; i < items.length; i++){
				if(i) crumbs.appendChild(h('span', {'class':'sep', 'aria-hidden':'true', text:'›'}));
				crumbs.appendChild(items[i]);
			}
		}
		function crumb(text, p, child, last){
			if(last) return h('b', {text:text, title:text, 'aria-current':'location'});
			return h('button', {type:'button', text:text, title:text, onclick:function(){ open(p, child); }});
		}
		function create(){
			var name = newIn.value.replace(/^\s+|\s+$/g, '');
			if(!name || !cur || !cur.path){ newIn.focus(); return; }
			DC.busy(createB, true);
			api.post('folders', {path:cur.path, name:name}).then(function(res){ DC.busy(createB, false); set(res.path); },
				function(e){ DC.busy(createB, false); DC.toast(DC.errText(e)); newIn.focus(); });
		}
		/* Escape closes (and leaves the dialog open); arrows move between rows, → opens a folder, ← goes up */
		function keys(e){
			var t = e.target, rows, i;
			if(e.key === 'Escape'){
				if(panel.hidden) return;
				e.stopPropagation(); e.preventDefault();
				if(!newRow.hidden && newRow.contains(t)) hideNew(true);
				else close(true);
				return;
			}
			if(!t.classList || !t.classList.contains('fpitem')) return;
			rows = list.querySelectorAll('.fpitem');
			for(i = 0; i < rows.length && rows[i] !== t; i++){}
			if(e.key === 'ArrowDown' && i + 1 < rows.length){ e.preventDefault(); rows[i + 1].focus(); }
			else if(e.key === 'ArrowUp' && i > 0){ e.preventDefault(); rows[i - 1].focus(); }
			else if(e.key === 'ArrowRight'){ e.preventDefault(); t.nextSibling.click(); }
			else if(e.key === 'ArrowLeft' && cur && cur.path){ e.preventDefault(); open(parentOf(cur.path), cur.path); }
		}
		paint();
		fp.el = h('div', {'class':'fpwrap', onkeydown:keys}, [trigger, panel]);
		fp.set = function(v){ fp.value = v; paint(); };
		return fp;
	}
	DC.folderPicker = folderPicker;

	/* ---------- the add dialog ---------- */
	var STATUS_LABEL = {in_list:DC.t('Already in the list'), downloaded:DC.t('Downloaded before'), same_torrent:DC.t('Already in the list'), same_content:DC.t('A torrent with the same content is already in the list')};
	function pickList(picks, onChange){
		var list = h('div', {'class':'items files'}), boxes = [], exts = {}, extList = [], i, tools = null, e;
		function set(fn){ for(var k = 0; k < picks.length; k++){ if(picks[k].blocked) continue; picks[k].sel = fn(picks[k]); boxes[k].checked = picks[k].sel; } onChange(); }
		for(i = 0; i < picks.length; i++){
			(function(pk, idx){
				var it = pk.it, x = DC.extOf(it.name), label;
				if(x && !exts[x]){ exts[x] = 1; extList.push(x); }
				var cb = h('input', {type:'checkbox', id:'pk' + idx, checked:pk.sel, disabled:pk.blocked, onchange:function(){ pk.sel = this.checked; onChange(); }});
				boxes.push(cb);
				if(pk.status && STATUS_LABEL[pk.status]) label = STATUS_LABEL[pk.status];
				else if(it.host) label = it.host.unsupported ? DC.t('{service} is not supported', {service:it.host.name}) : it.host.free ? it.host.name : DC.t('{service} account', {service:it.host.name});
				else if(it.kind === 'torrentfile') label = DC.t('Torrent file');
				else if(it.kind === 'url' && hostOf(it.text)) label = /^(s?ftps?|scp):/i.test(it.text) ? it.text.split(':')[0].toUpperCase() + ' · ' + hostOf(it.text) : hostOf(it.text);
				else if(it.kind === 'torrent' && hostOf(it.text)) label = DC.t('Torrent file from {host}', {host:hostOf(it.text)});
				else label = KIND_TEXT[it.kind];
				list.appendChild(h('label', {'class':'item', 'for':'pk' + idx}, [cb, h('span', {text:it.name || it.text}), h('em', {'class':pk.status && pk.status !== 'new' || pk.blocked ? 'dup' : '', text:label})]));
			})(picks[i], i);
		}
		if(picks.length > 1){
			tools = h('div', {'class':'tools'}, h('button', {type:'button', onclick:function(){ set(function(pk){ return pk.it.kind !== 'page'; }); }}, DC.t('Select all')));
			for(i = 0; i < extList.length && i < 6; i++){
				e = extList[i];
				tools.appendChild(h('button', {type:'button', onclick:(function(x){ return function(){ set(function(pk){ return DC.extOf(pk.it.name) === x; }); }; })(e)}, DC.t('Only .{ext}', {ext:e})));
			}
			tools.appendChild(h('button', {type:'button', onclick:function(){ set(function(){ return false; }); }}, DC.t('Select none')));
		}
		return [tools, list];
	}
	function loading(text){ return h('div', {'class':'loading'}, [icon('check'), text]); }
	/* The NAS reads at most 16 MiB of each torrent file, in requests of up to 32 MiB (daemon/internal/api/tasks.go); room
	   is left for the form's other fields. Larger batches go up in parts, a larger file is refused here. */
	var MAX_FILE = 16 * 1048576, MAX_UPLOAD = 32 * 1048576, UPLOAD_ROOM = 256 * 1024;
	function tooBig(file){ return (file && file.size || 0) > MAX_FILE; }
	function tooLargeText(){ return DC.t('This torrent file is too large to add. Torrent files of up to {size} can be added.', {size:DC.fsize(MAX_FILE)}); }
	function upErr(e){ return e && e.code === 'too_large' ? tooLargeText() : DC.errText(e); }
	function uploadBatches(files){
		var out = [], cur = [], size = 0, i, n;
		for(i = 0; i < files.length; i++){
			n = files[i].size || 0;
			if(cur.length && size + n > MAX_UPLOAD - UPLOAD_ROOM){ out.push(cur); cur = []; size = 0; }
			cur.push(files[i]); size += n;
		}
		if(cur.length) out.push(cur);
		return out;
	}
	function torrentForm(files){
		var fd = new FormData(), i;
		for(i = 0; i < files.length; i++) fd.append('file', files[i], files[i].name || 'download.torrent');
		return fd;
	}
	/* Same torrent already listed: fold the new trackers in instead of a second task. */
	/* A private torrent is never merged: its trackers would reach a task that announces elsewhere */
	function openMerge(it, taskName, doMerge, priv){
		DC.modal(it.name || it.text, it.kind === 'magnet' ? 'magnet' : 'torrent', [
			h('p', {'class':'lead', text:DC.t('This torrent is already in the list.')}),
			h('p', {'class':'note', text:priv ? DC.t('This is the same private torrent as “{task}”. Private torrents are not merged, so nothing is added.', {task:taskName || DC.t('Existing task')})
				: DC.t('This is the same torrent as “{task}”. Trackers from the new source will be merged into the existing task; nothing is downloaded twice.', {task:taskName || DC.t('Existing task')})})
		], function(close){
			if(priv) return [btn(null, DC.t('Close'), close, 'pri')];
			return [btn(null, DC.t('Cancel'), close), btn(null, DC.t('Merge into existing task'), function(e){ DC.busy(e.currentTarget, true); doMerge(close); }, 'pri')];
		});
	}
	/* The add dialog. With opts.compose it is the whole add flow in one window: the paste field sits on top and the files,
	   links and options below follow what is pasted (re-rendered in place, no second window); one line of words there turns
	   the main button into Search. Without it (dropped .torrent files, page links, search results) it opens straight on the
	   given items. opts.stay keeps the page shown after adding (the search page), opts.onAdded(results) hears what was added.
	   opts.via 'link' (a window a link opened) sends every request of the window with X-DC-Via: link until it closes, edited
	   or not, so the server treats them as a program's. */
	function openAdd(items, pageUrl, opts){
		opts = opts || {};
		var compose = !!opts.compose, api = opts.via === 'link' ? DC.api.as('link') : DC.api;
		var me = DC.S.me, admin = DC.isAdmin(), defs = me.defaults || {};
		var one = null, single = null, files = null, picks = null, meta = null, free = -1, closed = false, contentOf = '', probeTimer = null, dupNote = false, privSame = '', waitProbe = false;
		var hasBt = false, hasUrl = false, hasLink = false, gen = 0, title = '', start = null, typing = null;
		var body = h('div', {'class':'addbody'}), sum = h('div', {'class':'sum num'}), leadEl = h('p', {'class':'lead'});
		var lastFolder = DC.pref('last_folder') || defs.folder || '';
		var folder = admin ? folderPicker('addFolder', lastFolder, false, function(){ refreshFree(); }, {noFree:true, api:api}) : null;
		var move = admin ? folderPicker('addMove', defs.move_to || '', true, function(){ refreshFree(); }, {api:api}) : null;
		var moveLabel = h('label', {'for':'addMove', text:DC.t('Move to when finished')});
		/* Site account for URL downloads, as in the official dialog: automatic by host, none, a saved account, or typed in for this task only. */
		var manualOpt = h('option', {value:'manual', text:DC.t('Enter manually…')}), acctLoaded = false;
		var acct = h('select', {id:'addAcct', onchange:function(){ manual.hidden = this.value !== 'manual'; }}, [h('option', {value:'auto', text:DC.t('Auto (find saved account by site)')}), h('option', {value:'none', text:DC.t('None')}), manualOpt]);
		var acctLabel = h('label', {'for':'addAcct', text:DC.t('Site accounts')});
		var manual = h('div', {'class':'opts', hidden:true}, [
			h('label', {'for':'addUser', text:DC.t('Account')}), h('input', {type:'text', id:'addUser', autocomplete:'off', autocapitalize:'off', spellcheck:'false'}),
			h('label', {'for':'addPass', text:DC.t('Password')}), h('input', {type:'password', id:'addPass', autocomplete:'new-password'})]);
		/* Proxy for URL downloads: automatic (site rules, else the default), none, or a saved profile. Torrents use the profile set for
		   them in the settings; the row stays hidden when no profile exists and going direct is allowed. */
		var pxSel = h('select', {id:'addProxy'}), pxLabel = h('label', {'for':'addProxy', text:DC.t('Proxy')}), pxInfo = null;
		pxSel.hidden = pxLabel.hidden = true;
		function loadProxies(){
			if(pxInfo) return;
			pxInfo = {profiles:[], can_direct:true, loading:true};
			api.get('proxies', null, {quiet:true}).then(function(r){
				var k, autoText;
				pxInfo = r;
				if(r.by_site) autoText = r['default'] ? DC.t('Automatic (by site, otherwise {name})', {name:r['default']}) : DC.t('Automatic (by site, otherwise no proxy)');
				else autoText = r['default'] ? DC.t('Default ({name})', {name:r['default']}) : DC.t('Default (no proxy)');
				clear(pxSel).appendChild(h('option', {value:'auto', text:autoText}));
				if(r.can_direct) pxSel.appendChild(h('option', {value:'none', text:DC.t('No proxy')}));
				for(k = 0; k < (r.profiles || []).length; k++) pxSel.appendChild(h('option', {value:r.profiles[k].id, text:r.profiles[k].name}));
				syncOptions();
			}, function(){});
		}
		/* Links the NAS downloads itself (not magnets or .torrent links) may skip the server's certificate check; on by default
		   (decided by the user). A server that only leaves out its intermediate certificates does not need it: the NAS fetches those. */
		var certRow = DC.toggle('addSkipCert', DC.t('Skip certificate check'),
			DC.t('Downloads even when the server\'s certificate cannot be verified. Anyone between the NAS and the server could then read or change the download, including account details sent with it.'), true);
		var certBox = certRow.querySelector('input');
		certRow.hidden = true;
		function proxyOffered(){ return !!(pxInfo && !pxInfo.loading && ((pxInfo.profiles || []).length || pxInfo['default'] || pxInfo.by_site || !pxInfo.can_direct)); }
		var seededOpt = h('option', {value:'seeded', text:DC.t('Remove when seeded')});
		var auto = h('select', {id:'addAuto'}, [h('option', {value:'', text:DC.t('Keep in list')}), h('option', {value:'completed', text:DC.t('Remove when downloaded')}), seededOpt]);
		auto.value = defs.auto_remove || '';
		function loadAccounts(){
			if(acctLoaded) return;
			acctLoaded = true;
			api.get('accounts', null, {quiet:true}).then(function(r){
				var a, k;
				for(k = 0; k < (r.accounts || []).length; k++){
					a = r.accounts[k];
					if(a.kind === 'site' && a.enabled) acct.insertBefore(h('option', {value:'id:' + a.id, text:DC.t('{site} ({user})', {site:a.host, user:a.username})}), manualOpt);
				}
			}, function(){});
		}
		/* Options that depend on what is being added: the account only for URLs, the "seeded" choice for torrents */
		function syncOptions(){
			acct.hidden = acctLabel.hidden = !hasUrl;
			if(!hasUrl) manual.hidden = true; else { manual.hidden = acct.value !== 'manual'; loadAccounts(); loadProxies(); }
			pxSel.hidden = pxLabel.hidden = !hasUrl || !proxyOffered();
			certRow.hidden = !hasLink;
			seededOpt.hidden = seededOpt.disabled = !(hasBt || pageUrl);
			if(seededOpt.disabled && auto.value === 'seeded') auto.value = 'completed';
		}
		/* Everything downloads on the volume of where it ends up: the "move to" folder when there is one */
		function dest(){ return admin ? (move.value || folder.value) : ''; }
		function where(){ return admin ? (dest() || DC.t('Temporary location')) : (me.home_folder || 'home/Download'); }
		function freeText(){ return free >= 0 ? DC.t('{folder} has {size} available.', {folder:where(), size:DC.fsize(free)}) : ''; }
		function refreshFree(){
			if(!admin){
				api.get('stats', null, {quiet:true}).then(function(r){ if(r.folders && r.folders[0]){ free = r.folders[0].free; total(); } }, function(){});
				return;
			}
			var d = dest();
			if(!d) return;
			api.get('folders', {path:d, free_only:'1'}, {quiet:true}).then(function(r){ if(r.free !== undefined && d === dest()){ free = r.free; total(); } }, function(e){
				/* The folder used last time is gone: back to the default one */
				if(e.code === 'folder_not_found' && d === folder.value && defs.folder && folder.value !== defs.folder){ folder.set(defs.folder); refreshFree(); }
			});
		}
		function total(){
			var n = 0, sz = 0, j;
			if(picks){
				for(j = 0; j < picks.length; j++) if(picks[j].sel) n++;
				sum.textContent = DC.sentences(DC.t('{n} / {total} selected.', {n:n, total:picks.length}), freeText());
				if(start) start.disabled = !n;
				return;
			}
			if(!files){ sum.textContent = one ? freeText() : ''; return; }
			for(j = 0; j < files.length; j++) if(files[j].sel){ n++; sz += files[j].size; }
			sum.textContent = DC.sentences(DC.t('{n} / {total} files selected, {size} in total.', {n:n, total:files.length, size:DC.fsize(sz)}), freeText());
			if(start) start.disabled = !n;
		}
		function showFiles(){
			var flist = h('div', {'class':'items files'}), boxes = [], j;
			function setAll(fn){ for(var k = 0; k < files.length; k++){ files[k].sel = fn(files[k]); boxes[k].checked = files[k].sel; } total(); }
			for(j = 0; j < files.length; j++){
				(function(f, idx){
					var cb = h('input', {type:'checkbox', id:'af' + idx, checked:f.sel, onchange:function(){ f.sel = this.checked; total(); }});
					boxes.push(cb);
					flist.appendChild(h('label', {'class':'item', 'for':'af' + idx}, [cb, h('span', {text:f.path}), h('em', {'class':'num', text:DC.fsize(f.size)})]));
				})(files[j], j);
			}
			clear(body);
			if(dupNote) body.appendChild(h('p', {'class':'note warn', text:DC.t('A file with the same name already exists at the destination; it may have been downloaded before.')}));
			if(contentOf) body.appendChild(h('p', {'class':'note', text:DC.t('Will be used as another source of the existing task and download to the same folder.')}));
			if(privSame) body.appendChild(h('p', {'class':'note', text:DC.t('“{task}” in the list has the same files. Private torrents are not merged with other torrents, so this one is added as its own task.', {task:privSame})}));
			if(meta && meta.private) body.appendChild(h('p', {'class':'note root'}, [icon('lock'), h('span', {text:DC.t('Private torrent: it finds peers only through its tracker, which may accept only certain clients.')})]));
			/* The torrent's own top folder, which the file paths below leave out; the window title is only the link's or file's name */
			if(meta && meta.is_folder && meta.name) body.appendChild(h('p', {'class':'note root'}, [icon('folder'), h('span', {text:DC.t('Saved as folder: {name}', {name:meta.name})})]));
			if(files.length > 1) body.appendChild(h('div', {'class':'tools'}, [
				h('button', {type:'button', onclick:function(){ setAll(function(){ return true; }); }}, DC.t('Select all')),
				h('button', {type:'button', onclick:function(){ setAll(function(f){ return /\.(mp4|mkv|avi|mov|m4v|webm|ts|wmv|flv)$/i.test(f.path); }); }}, DC.t('Only videos')),
				h('button', {type:'button', onclick:function(){ setAll(function(){ return false; }); }}, DC.t('Select none'))]));
			add(body, [flist, sum]);
			total();
		}
		function showPicks(){ clear(body); add(body, [pickList(picks, total), sum]); total(); }
		function useMeta(r){
			meta = r.torrent;
			if(r.free !== undefined && r.free >= 0) free = r.free;
			files = [];
			for(var k = 0; k < (meta.files || []).length; k++) files.push({index:meta.files[k].index, path:meta.files[k].path.replace(/^[^\/]+\//, ''), size:meta.files[k].size, sel:true});
			showFiles();
		}
		function cancelProbe(){
			clearTimeout(probeTimer);
			if(one && one.kind === 'magnet' && !meta && probeTimer !== null) api.post('tasks/probe', {magnet:one.text, cancel:true}, {quiet:true}).then(null, function(){});
			probeTimer = null;
		}
		function magnetWaiting(){
			clear(body);
			if(dupNote) body.appendChild(h('p', {'class':'note warn', text:DC.t('A file with the same name already exists at the destination; it may have been downloaded before.')}));
			body.appendChild(loading(DC.t('Getting file list…')));
			body.appendChild(h('p', {'class':'note', text:DC.t('No need to wait: click “Start download” now to put it in the download queue. Once the file list is available, choose files under “Files” in the task details.')}));
		}
		function probeMagnet(my){
			var q = {magnet:one.text, folder:admin ? folder.value : ''};
			if(admin) q.move_to = move.value;
			api.post('tasks/probe', q).then(function(r){
				if(closed || my !== gen) return;
				if(r.state === 'ready'){ useMeta(r); return; }
				if(waitProbe){ waitProbe = false; magnetWaiting(); }
				probeTimer = setTimeout(function(){ probeMagnet(my); }, 2000);
			}, function(e){
				if(closed || my !== gen) return;
				/* Too many file lists are being fetched on the NAS: ask again by itself while the window is open */
				if(e.code === 'probe_limit'){
					waitProbe = true;
					clear(body);
					body.appendChild(h('p', {'class':'note warn', text:DC.errText(e)}));
					body.appendChild(h('p', {'class':'note', text:DC.t('The file list is asked for again by itself in a few seconds. You can also start the download now and choose files later in the task details.')}));
					probeTimer = setTimeout(function(){ probeMagnet(my); }, 5000);
					return;
				}
				/* Someone else's torrent cannot be added either: no "you can still start" then */
				clear(body); body.appendChild(h('p', {'class':'note warn', text:e.code === 'duplicate_other_owner' ? DC.errText(e) : DC.t('{error}. You can still start the download and choose files later in the task details.', {error:DC.errText(e)})}));
			});
		}
		function makePicks(list, statuses){
			var out = [], j, it, st, blocked;
			for(j = 0; j < list.length; j++){
				it = list[j]; st = statuses ? statuses[j] : null;
				blocked = !!(it.host && it.host.unsupported);
				out.push({it:it, status:st ? st.status : 'new', blocked:blocked, sel:it.kind !== 'page' && !blocked && (!st || st.status === 'new')});
			}
			return out;
		}
		function checkThen(list, done){
			var srcs = [], j, form, tf = list.length && list[0].kind === 'torrentfile';
			if(tf){
				/* Torrent files (only ever dropped or picked together) are checked in one multipart request */
				form = new FormData();
				for(j = 0; j < list.length; j++) form.append('file', list[j].file);
				if(admin && folder.value) form.append('folder', folder.value);
				api.upload('tasks/check', form, {quiet:true}).then(function(r){ done(r.items || []); }, function(){ done(null); });
				return;
			}
			for(j = 0; j < list.length; j++) srcs.push(list[j].text);
			api.post('tasks/check', {sources:srcs, folder:admin ? folder.value : ''}, {quiet:true}).then(function(r){ done(r.items || []); }, function(){ done(null); });
		}
		function loadTorrentFiles(my){
			if(tooBig(one.file)){ clear(body); body.appendChild(h('p', {'class':'note warn', text:tooLargeText()})); return; }
			var form = torrentForm([one.file]);
			if(admin && folder.value) form.append('folder', folder.value);
			if(admin) form.append('move_to', move.value || '');
			api.upload('tasks/probe', form).then(function(r){ if(!closed && my === gen) useMeta(r); }, function(e){ if(closed || my !== gen) return; clear(body); body.appendChild(h('p', {'class':'note warn', text:upErr(e)})); });
		}
		/* The title is the heading's last span; the first one is its icon */
		function setTitle(t){ var sp = box && box.querySelector('.mhead h2 > span:last-child'); if(sp) sp.textContent = t; if(box) box.setAttribute('aria-label', t); }

		/* (Re)fill everything that depends on the items. Late answers of an earlier load are dropped by the generation check. */
		function load(list, page){
			var my, i, n;
			cancelProbe();
			gen++; my = gen;
			items = list || []; pageUrl = page || null;
			single = !pageUrl && items.length === 1 ? items[0] : null;
			if(single && single.kind === 'page'){ pageUrl = single.text; items = []; single = null; }
			one = single && (single.kind === 'magnet' || single.kind === 'torrentfile') ? single : null;
			files = picks = meta = null; contentOf = ''; dupNote = false; privSame = ''; waitProbe = false;
			hasBt = false; hasUrl = hasLink = !!pageUrl;
			for(i = 0; i < items.length; i++){
				if(items[i].kind === 'magnet' || items[i].kind === 'torrentfile') hasBt = true;
				if((items[i].kind === 'url' || items[i].kind === 'torrent') && !items[i].host) hasUrl = true;
				if(items[i].kind === 'url') hasLink = true;
			}
			syncOptions();
			clear(body);
			if(start) start.disabled = true;
			n = items.length;
			title = pageUrl ? DC.t('Links on the page') : one ? (one.name || one.text) : (n === 1 ? (items[0].name || items[0].text) : n ? DC.t('Add {n} downloads', {n:n}) : DC.t('Add download'));
			if(compose) leadEl.textContent = n || pageUrl ? (pageUrl ? pageUrl : title) : '';
			else { setTitle(title); leadEl.textContent = pageUrl ? pageUrl : one ? (one.kind === 'magnet' ? DC.t('Magnet link') : DC.t('Torrent file')) : (n > 1 ? DC.t('Select the items to download, choose where to save them, and start.') : DC.t('Choose where to save, and the download starts.')); }
			leadEl.className = 'lead' + (pageUrl ? ' mono' : '') + (compose ? ' cmp-what' : '');
			leadEl.hidden = compose && !(n || pageUrl);
			if(!n && !pageUrl){ total(); return; }
			if(pageUrl){
				body.appendChild(loading(DC.t('Reading links on the page…')));
				api.post('tasks/extract', {url:pageUrl}).then(function(r){
					if(closed || my !== gen) return;
					var list2 = [], k, l;
					for(k = 0; k < (r.links || []).length; k++){ l = r.links[k]; list2.push({kind:l.kind, text:l.url, name:l.name || nameFrom(l.url), host:l.hoster ? hosterById(l.hoster) : null}); }
					if(!list2.length){ clear(body); body.appendChild(h('p', {'class':'note', text:DC.t('No download links found on this page.')})); return; }
					checkThen(list2, function(st){ if(closed || my !== gen) return; items = list2; picks = makePicks(list2, st); showPicks(); });
				}, function(e){ if(closed || my !== gen) return; clear(body); body.appendChild(h('p', {'class':'note warn', text:DC.errText(e)})); });
			}else if(one){
				body.appendChild(loading(one.kind === 'magnet' ? DC.t('Checking…') : DC.t('Reading torrent file…')));
				checkThen([one], function(st){
					if(closed || my !== gen) return;
					var s0 = st && st[0];
					if(s0 && (s0.status === 'same_torrent' || (s0.status === 'in_list' && s0.task_id))){
						var it = one;
						closeBox();
						openMerge(it, s0.task_name, function(closeMerge){
							DC.track('add_merge');
							var p = it.kind === 'magnet' ? api.post('tasks', {source:it.text}) : api.upload('tasks/torrent', torrentForm([it.file]));
							p.then(function(){ closeMerge(); DC.toast(DC.t('Merged into “{task}”', {task:s0.task_name || DC.t('Existing task')})); DC.pollNow(); }, function(e){ closeMerge(); DC.toast(DC.errText(e)); });
						}, !!s0.private);
						return;
					}
					if(s0 && s0.status === 'same_content' && s0.task_id && one.kind === 'torrentfile' && s0.private){
						privSame = (DC.task(s0.task_id) || {}).name || s0.task_id;
						loadTorrentFiles(my);
						return;
					}
					if(s0 && s0.status === 'same_content' && s0.task_id && one.kind === 'torrentfile'){
						var t = DC.task(s0.task_id);
						clear(body);
						body.appendChild(h('p', {'class':'note', text:DC.t('“{task}” in the list has the same files as this torrent. You can merge it as another source (only one source downloads at a time, switching automatically when stalled) or add it as a new task anyway.', {task:t ? t.name : s0.task_id})}));
						body.appendChild(h('div', {'class':'srcs'}, [
							btn(null, DC.t('Merge as another source'), function(){ contentOf = s0.task_id; loadTorrentFiles(my); }, 'pri'),
							btn(null, DC.t('Add anyway'), function(){ loadTorrentFiles(my); })]));
						return;
					}
					dupNote = !!(s0 && s0.status === 'downloaded');
					if(one.kind === 'magnet'){
						magnetWaiting();
						if(start) start.disabled = false;
						probeTimer = 0;
						probeMagnet(my);
					}else loadTorrentFiles(my);
				});
			}else{
				body.appendChild(loading(DC.t('Checking for duplicates…')));
				checkThen(items, function(st){ if(closed || my !== gen) return; picks = makePicks(items, st); showPicks(); });
			}
			refreshFree();
			total();
		}

		/* Compose mode: the paste field drives load() as the text changes */
		var pb = null, clip = !!(navigator.clipboard && navigator.clipboard.readText && window.isSecureContext);
		function abtn(name, text, label, fn){ return h('button', {'class':'ib abtn', type:'button', title:label, 'aria-label':label, onclick:fn}, [icon(name), h('span', {text:text})]); }
		function fromText(){
			clearTimeout(typing);
			var text = pb.input.value, d = detect(text);
			if(d.kind === 'empty' || d.kind === 'bad'){ load([]); syncStart(); return; }
			if(d.loose && d.items.length > 1){
				/* Pasted text: let the server classify the links (file hosts, pages) */
				var my = gen;
				api.post('tasks/extract', {text:text}).then(function(r){
					if(closed || my !== gen || pb.input.value !== text) return;
					var list = [], i, l;
					for(i = 0; i < (r.links || []).length; i++){
						l = r.links[i];
						list.push({kind:l.kind, text:l.url, name:l.name || nameFrom(l.url), host:l.hoster ? hosterById(l.hoster) : (l.kind === 'magnet' ? null : hosterOf(l.url))});
					}
					load(list.length ? list : d.items);
				}, function(){ if(!closed && pb.input.value === text) load(d.items); });
				return;
			}
			load(d.items);
		}
		/* Words to search for: the main button searches, and the window gives way to the search page */
		function syncStart(){
			var o = box && box.querySelector('.mbody > .opts');
			if(!start || !pb) return;
			start.lastChild.textContent = pb.words ? DC.t('Search') : DC.t('Start download');
			if(pb.words) start.disabled = false;
			/* Folders and the other choices mean nothing to a search */
			if(o) o.hidden = !!pb.words;
		}
		function toSearch(){
			var w = pb.words;
			closeBox();
			DC.search.open(w);
		}
		if(compose){
			pb = pasteBox(!!opts.sheet, {
				type:function(){ clearTimeout(typing); typing = setTimeout(fromText, 450); },
				enter:function(){ if(pb.words) toSearch(); else fromText(); },
				paste:fromText,
				files:function(fl){
					var list = [], bad = [], i;
					for(i = 0; i < fl.length; i++){
						if(/\.torrent$/i.test(fl[i].name)) list.push({kind:'torrentfile', file:fl[i], text:fl[i].name, name:fl[i].name.replace(/\.torrent$/i, '')});
						else bad.push(fl[i].name);
					}
					if(!list.length){ if(bad.length) DC.toast(DC.t('{file} is not a .torrent file', {file:bad[0]})); return; }
					pb.input.value = ''; onInput(pb);
					load(list);
				}
			});
			pb.searchable = !!(DC.search && DC.search.ready());
			pb.onWords = function(){ if(!pb.words && start) start.disabled = true; syncStart(); };
		}
		var pasteRow = compose ? [
			h('div', {'class':'add add-cmp' + (opts.sheet ? ' add-sheet' : '')}, [pb.kind, pb.input,
				clip ? abtn('paste', DC.t('Paste'), DC.t('Paste from clipboard'), function(){
					navigator.clipboard.readText().then(function(t){ DC.track('add_clip'); pb.input.value = t; onInput(pb); fromText(); pb.input.focus(); }, function(){ DC.toast(DC.t('Cannot read the clipboard. Paste into the input box instead')); pb.input.focus(); });
				}) : null,
				abtn('torrent', '.torrent', DC.t('Choose .torrent file'), function(){ pb.file.click(); }), pb.file]),
			pb.hint] : null;

		var box = null;
		var closeBox = DC.modal(compose ? DC.t('Add download') : '', compose ? 'plus' : 'link', [
			pasteRow,
			leadEl,
			body,
			h('div', {'class':'opts'}, [
				admin ? [h('label', {'for':'addFolder', text:DC.t('Temporary location')}), folder.el, moveLabel, move.el]
					: [h('span', {'class':'unit', text:DC.t('Save to')}), h('span', {'class':'mono', text:DC.t('{folder} (your home folder)', {folder:me.home_folder || 'home/Download'})})],
				acctLabel, acct,
				pxLabel, pxSel,
				h('label', {'for':'addAuto', text:DC.t('When finished')}), auto]),
			manual,
			certRow
		], function(close){
			start = btn(null, DC.t('Start download'), function(){ go(close); }, 'pri');
			start.disabled = true;
			return [btn(null, DC.t('Cancel'), close), start];
		}, {nofocus:compose, wide:compose, onclose:function(){ closed = true; clearTimeout(typing); cancelProbe(); },
			guard:function(){ return !!((pb && pb.input.value.replace(/\s+/g, '')) || (items && items.length) || pageUrl); }});
		var boxes = document.querySelectorAll('.modal');
		box = boxes.length ? boxes[boxes.length - 1] : null;
		if(box && compose) box.classList.add('compose');

		function accountBody(){
			if(!hasUrl) return null;
			var v = acct.value;
			if(v === 'auto' || v === 'none') return {mode:v};
			if(v === 'manual') return {mode:'manual', user:DC.val('addUser'), pass:DC.val('addPass')};
			return {mode:'id', id:v.slice(3)};
		}
		function options(){
			var o = {auto_remove:auto.value};
			if(admin){ o.folder = folder.value; o.move_to = move.value; }
			var a = accountBody();
			if(a) o.account = a;
			if(hasUrl && !pxSel.hidden && pxSel.value && pxSel.value !== 'auto') o.proxy = pxSel.value;
			if(hasLink) o.skip_cert_check = certBox.checked;
			return o;
		}
		function finished(r, n){
			var ok = 0, merged = 0, dup = 0, errs = [], j, res = r.results || [];
			if(!res.length && r.id) res = [{id:r.id, name:r.name, merged:r.merged}];
			for(j = 0; j < res.length; j++){
				if(res[j].error){ if(res[j].error.code === 'duplicate') dup++; else errs.push(res[j].error.message); continue; }
				if(res[j].merged) merged++; else { ok++; DC.markFresh(res[j].id); }
			}
			/* Remember a folder other than the default only: without a choice of its own the window follows the default */
			if(admin && folder.value){
				var keep = folder.value === defs.folder ? '' : folder.value;
				if((DC.pref('last_folder') || '') !== keep) DC.savePref('last_folder', keep);
			}
			closeBox();
			if(opts.onAdded) opts.onAdded(res);
			if(!opts.stay && DC.S.view !== 'tasks') DC.go('tasks');
			var parts = [];
			if(ok) parts.push(ok === 1 && n === 1 ? DC.t('Added: {name}', {name:res[0].name || title}) : DC.t('{n} downloads added', {n:ok}));
			if(merged) parts.push(DC.t('Merge into {n} existing tasks', {n:merged}));
			if(dup) parts.push(DC.t('{n} already in the list', {n:dup}));
			if(errs.length) parts.push(DC.t('{n} failed: {error}', {n:errs.length, error:errs[0]}));
			DC.toast(parts.join(DC.t('; ')) || DC.t('No downloads added'));
			if(ok === 1 && res.length === 1){
				var it0 = items && items.length === 1 ? items[0] : null;
				flyIn(res[0].name || title, it0 ? it0.kind : 'url', function(){ DC.bumpCount(); DC.pollNow(); });
			}else DC.pollNow();
		}
		function failed(e){ DC.busy(start, false); DC.toast(upErr(e)); }
		function go(){
			var o = options(), j, sel = [], list = [];
			if(pb && pb.words){ toSearch(); return; }
			if(hasUrl && acct.value === 'manual' && !DC.val('addUser')){ DC.toast(DC.t('Enter the site account')); return; }
			if(admin && !o.folder){ DC.toast(DC.t('Select a temporary location')); return; }
			DC.busy(start, true, DC.t('Adding…'));
			if(one){
				for(j = 0; files && j < files.length; j++) if(files[j].sel) sel.push(files[j].index);
				if(one.kind === 'magnet'){
					o.source = one.text;
					/* Without the file list yet the whole torrent is queued; files can be picked in the task detail once the metadata arrives */
					if(files && sel.length < files.length) o.files = sel;
					api.post('tasks', o).then(function(r){ finished(r, 1); }, failed);
				}else{
					if(tooBig(one.file)){ failed({code:'too_large'}); return; }
					var fd = torrentForm([one.file]);
					if(o.folder) fd.append('folder', o.folder);
					if(admin) fd.append('move_to', o.move_to || '');
					fd.append('auto_remove', o.auto_remove || '');
					if(files && sel.length < files.length) fd.append('files', sel.join(','));
					if(contentOf) fd.append('content_of', contentOf);
					api.upload('tasks/torrent', fd).then(function(r){ finished(r, 1); }, failed);
				}
				return;
			}
			var tfiles = [];
			for(j = 0; picks && j < picks.length; j++){
				if(!picks[j].sel) continue;
				if(picks[j].it.kind === 'torrentfile') tfiles.push(picks[j].it.file);
				else list.push(picks[j].it.text);
			}
			var results = {results:[]}, pending = 0;
			function part(r){ var k, res = r.results || (r.id ? [{id:r.id, name:r.name, merged:r.merged}] : []); for(k = 0; k < res.length; k++) results.results.push(res[k]); }
			function partErr(e){ results.results.push({error:{code:e.code, message:upErr(e)}}); }
			function step(){ if(--pending === 0) finished(results, list.length + tfiles.length); }
			if(list.length){ pending++; o.sources = list; api.post('tasks', o).then(function(r){ part(r); step(); }, function(e){ if(e.body && e.body.error && e.code === 'duplicate') results.results.push({error:{code:'duplicate', message:e.message}}); else partErr(e); step(); }); }
			/* Torrent files go up in requests the NAS accepts; one that is too large on its own is refused here */
			uploadBatches(tfiles).forEach(function(batch){
				if(batch.length === 1 && tooBig(batch[0])){ partErr({code:'too_large'}); return; }
				pending++;
				var form = torrentForm(batch);
				if(o.folder) form.append('folder', o.folder);
				if(admin) form.append('move_to', o.move_to || '');
				form.append('auto_remove', o.auto_remove || '');
				api.upload('tasks/torrent', form).then(function(r){ part(r); step(); }, function(e){ partErr(e); step(); });
			});
			if(!pending && results.results.length){ finished(results, list.length + tfiles.length); return; }
			if(!pending){ DC.busy(start, false); DC.toast(DC.t('Select at least one item')); }
		}

		if(compose){
			onInput(pb);
			if(opts.text){ pb.input.value = opts.text; onInput(pb); fromText(); } else load([]);
			setTimeout(function(){ if(!closed) pb.input.focus(); }, 60);
		}else load(items, pageUrl);
	}
	/* Opens the add window (desktop launcher, '/', the phone "+" and pasting a link on the task list all land here). */
	function compose(text){ openAdd([], null, {compose:true, sheet:DC.phone(), text:text || ''}); }
	/* The add window a link opened (#add/<text>: the bookmarklet, a magnet link the browser hands over): filled in, never sent
	   by itself, and guarded on the server like a program's request */
	function fromLink(text){ openAdd([], null, {compose:true, sheet:DC.phone(), text:text, via:'link'}); }
	function openPaste(){ compose(''); }
	/* A search result: its magnet link as if pasted, or its .torrent (bytes fetched through the NAS) as if chosen */
	function openMagnet(magnet, name, opts){ openAdd([{kind:'magnet', text:magnet, name:name || nameFrom(magnet)}], null, opts); }
	function openTorrentData(data, fileName, name, opts){
		var f;
		try{ f = new File([data], fileName, {type:'application/x-bittorrent'}); }catch(e){ f = new Blob([data], {type:'application/x-bittorrent'}); f.name = fileName; }
		openAdd([{kind:'torrentfile', file:f, text:fileName, name:name || fileName.replace(/\.torrent$/i, '')}], null, opts);
	}

	/* Pasting a link anywhere on the task list opens the add window with it: no need to aim for a field first */
	document.addEventListener('paste', function(e){
		if(!DC.S.me || R.closeModal || DC.S.view !== 'tasks' || !DC.can('tasks:add')) return;
		var tag = (e.target.tagName || '').toLowerCase();
		if(tag === 'input' || tag === 'textarea' || tag === 'select' || e.target.isContentEditable) return;
		var text = e.clipboardData && e.clipboardData.getData('text');
		if(!text) return;
		var d = detect(text);
		if(d.kind === 'empty' || d.kind === 'bad') return;
		e.preventDefault();
		compose(text);
	});
	/* One orchestrated moment for an add: the panel folds, a chip with the task flies from the launcher into the queue, the row
	   lands with a bounce and the All count pops. Without Web Animations or with reduced motion the row simply appears. */
	function flyIn(name, kind, done){
		var from = R.launch && R.launch.getBoundingClientRect(), to = R.list && R.list.getBoundingClientRect(), chip, reduce = false;
		try{ reduce = window.matchMedia('(prefers-reduced-motion: reduce)').matches; }catch(x){}
		if(!from || !to || reduce || !document.body.animate || DC.phone()){ done(); return; }
		chip = h('div', {'class':'fly', 'aria-hidden':'true'}, [icon(kind === 'magnet' ? 'magnet' : kind === 'torrent' ? 'torrent' : 'link'), h('span', {text:name})]);
		chip.style.left = from.left + 'px'; chip.style.top = from.top + 'px'; chip.style.maxWidth = Math.max(160, Math.min(360, to.width * .5)) + 'px';
		document.body.appendChild(chip);
		var dx = (to.left + 58) - from.left, dy = (to.top + 14) - from.top;
		var anim = chip.animate([
			{transform:'translate(0,0) scale(.9)', opacity:0},
			{transform:'translate(' + (dx * .25) + 'px,' + (dy * .1 - 18) + 'px) scale(1.04)', opacity:1, offset:.3},
			{transform:'translate(' + dx + 'px,' + dy + 'px) scale(1)', opacity:1, offset:.88},
			{transform:'translate(' + dx + 'px,' + dy + 'px) scale(.98)', opacity:0}
		], {duration:620, easing:'cubic-bezier(.3,.9,.3,1)', fill:'forwards'});
		var ended = false;
		function end(){ if(ended) return; ended = true; DC.remove(chip); done(); }
		anim.onfinish = end; setTimeout(end, 800);
	}

	DC.addFlow = {pasteBox:pasteBox, onInput:onInput, submit:submit, openPaste:openPaste, compose:compose, fromLink:fromLink, openTorrents:openTorrents, openAdd:openAdd, detect:detect,
		openMagnet:openMagnet, openTorrentData:openTorrentData};
})();
