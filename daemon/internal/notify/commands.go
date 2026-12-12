package notify

import (
	"errors"
	"fmt"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"time"

	"downloadcenter/internal/api"
	"downloadcenter/internal/auth"
	"downloadcenter/internal/core"
	"downloadcenter/internal/i18n"
)

// Reply is the answer of a chat command.
type Reply struct {
	OK      bool           `json:"ok"`
	Reply   string         `json:"reply"`
	Task    map[string]any `json:"task,omitempty"`
	Buttons []Button       `json:"buttons,omitempty"`
}

type listCtx struct {
	ids     []string
	expires time.Time
}

var stateNames = map[string]string{
	core.StQueued: "Waiting", core.StDownloading: "Downloading", core.StMetadata: "Fetching the file list", core.StChecking: "Checking",
	core.StPaused: "Paused", core.StSeeding: "Seeding", core.StMoving: "Moving", core.StDone: "Completed", core.StError: "Error",
}

// helpLines are the lines of /help, each a text of its own.
var helpLines = []string{
	"Commands you can use:",
	"/list [downloading|done|error] List tasks",
	"/add <URL or magnet link> Add downloads (several lines allowed)",
	"/pause <number|all>, /resume <number|all>, /retry <number> Pause, resume, retry",
	"/del <number> Remove from the list (the files are kept)",
	"/speed Current speed, /disk Free space",
	"/limit <2M|500K|off> Download speed limit, /sched on|off Schedule on or off",
	"/help This help",
}

func helpText(lang string) string {
	l := make([]string, len(helpLines))
	for i, k := range helpLines {
		l[i] = tr(lang, k)
	}
	return strings.Join(l, "\n")
}

var linkLineRe = regexp.MustCompile(`(?i)(?:https?|s?ftps?|scp|thunder|flashget|qqdl)://\S+|magnet:\?\S+`)

func deny(lang, scope string) Reply {
	return Reply{Reply: tr(lang, "You do not have permission for this command (it needs {0}).", scope)}
}

// Errors of the commands, written as their texts' keys
var (
	errNoNumber   = errors.New("Give a task number (list them with /list first)")
	errListGone   = errors.New("The numbers have expired; send /list again")
	errBadNumber  = errors.New("There is no such number")
	errTaskGone   = errors.New("This task is no longer on the list")
	errAmbiguous  = errors.New("More than one task matches; type a few more characters")
	errNoTask     = errors.New("Task not found")
	errBadRate    = errors.New("Invalid speed; for example 2M, 500K or off")
	errBadPairing = errors.New("The pairing code is wrong or has expired. Create a new one in Download Center.")
)

// errIn gives an error of the commands in lang: a key of their own, or a
// backend message.
func errIn(lang string, err error) string {
	for _, k := range []error{errNoNumber, errListGone, errBadNumber, errTaskGone, errAmbiguous, errNoTask, errBadRate, errBadPairing} {
		if err == k {
			return tr(lang, k.Error())
		}
	}
	return msgIn(lang, err.Error())
}

// commandKeys name the commands in the usage statistics (aliases together).
var commandKeys = map[string]string{
	"/help": "help", "/start": "help", "/list": "list", "/add": "add",
	"/pause": "pause", "/resume": "resume", "/retry": "retry",
	"/del": "del", "/delete": "del", "/rm": "del",
	"/speed": "speed", "/disk": "disk", "/limit": "limit", "/sched": "sched", "/link": "link",
}

// Run executes one chat command for principal p in the language of its
// account. caller identifies the
// conversation (list numbers are kept per caller for 10 minutes).
func (s *Service) Run(p *auth.Principal, caller, text string) Reply {
	return s.RunIn(s.userLang(p.User), p, caller, text)
}

// RunIn executes one chat command, replying in lang.
func (s *Service) RunIn(lang string, p *auth.Principal, caller, text string) Reply {
	text = strings.TrimSpace(text)
	if text == "" {
		return Reply{Reply: helpText(lang)}
	}
	cmd, rest, _ := strings.Cut(text, " ")
	if i := strings.IndexByte(cmd, '\n'); i >= 0 {
		rest = cmd[i+1:] + " " + rest
		cmd = cmd[:i]
	}
	cmd = strings.ToLower(cmd)
	if at := strings.IndexByte(cmd, '@'); at > 0 { // Telegram "/list@MyBot"
		cmd = cmd[:at]
	}
	rest = strings.TrimSpace(rest)
	// A bare link is an /add
	if !strings.HasPrefix(cmd, "/") && linkLineRe.MatchString(text) {
		cmd, rest = "/add", text
	}
	if k, ok := commandKeys[cmd]; ok {
		api.Count("chat_" + k)
	} else {
		api.Count("chat_unknown")
	}
	switch cmd {
	case "/help", "/start":
		return Reply{OK: true, Reply: helpText(lang)}
	case "/list":
		if !p.Can("tasks:read") {
			return deny(lang, "tasks:read")
		}
		return s.cmdList(lang, p, caller, rest)
	case "/add":
		if !p.Can("tasks:add") {
			return deny(lang, "tasks:add")
		}
		return s.cmdAdd(lang, p, rest)
	case "/pause", "/resume", "/retry":
		if !p.Can("tasks:control") {
			return deny(lang, "tasks:control")
		}
		return s.cmdControl(lang, p, caller, cmd, rest)
	case "/del", "/delete", "/rm":
		if !p.Can("tasks:remove") {
			return deny(lang, "tasks:remove")
		}
		return s.cmdDel(lang, p, caller, rest)
	case "/speed":
		if !p.Can("stats:read") {
			return deny(lang, "stats:read")
		}
		return s.cmdSpeed(lang, p)
	case "/disk":
		if !p.Can("stats:read") {
			return deny(lang, "stats:read")
		}
		return s.cmdDisk(lang, p)
	case "/limit":
		if !p.Can("settings:write") {
			return deny(lang, "settings:write")
		}
		return s.cmdLimit(lang, rest)
	case "/sched":
		if !p.Can("settings:write") {
			return deny(lang, "settings:write")
		}
		return s.cmdSched(lang, rest)
	case "/link":
		return Reply{Reply: tr(lang, "This account is already linked.")}
	}
	return Reply{Reply: tr(lang, "Unknown command. Send /help to see the commands.")}
}

func (s *Service) visible(p *auth.Principal) []*core.Task {
	var out []*core.Task
	for _, t := range s.m.List() {
		if p.SeesOwner(t.Owner) {
			out = append(out, t)
		}
	}
	return out
}

func progressLine(lang string, t *core.Task) string {
	st := stateNames[t.State]
	if t.UserPaused && t.State != core.StError && t.State != core.StDone {
		st = "Paused"
	}
	if st != "" {
		st = tr(lang, st)
	}
	switch t.State {
	case core.StDownloading:
		line := fmt.Sprintf("%.0f%% %s", t.Progress(), SpeedH(t.DownRate))
		if eta := t.ETA(); eta >= 0 {
			line = tr(lang, "{0}, {1} left", line, DurationH(lang, eta))
		}
		return line
	case core.StSeeding:
		return tr(lang, "Seeding ↑{0}, ratio {1}", SpeedH(t.UpRate), fmt.Sprintf("%.2f", t.Ratio()))
	case core.StError:
		return tr(lang, "Error: {0}", msgIn(lang, t.ErrorMsg))
	}
	if t.State != core.StDone && t.Size > 0 {
		return fmt.Sprintf("%s %.0f%%", st, t.Progress())
	}
	return st
}

func (s *Service) cmdList(lang string, p *auth.Principal, caller, filter string) Reply {
	var list []*core.Task
	for _, t := range s.visible(p) {
		switch filter {
		case "下載中", "下载中", "downloading":
			if t.State == core.StDone || t.State == core.StError || t.State == core.StSeeding {
				continue
			}
		case "已完成", "完成", "done", "completed":
			if t.State != core.StDone && t.State != core.StSeeding {
				continue
			}
		case "錯誤", "错误", "error", "failed":
			if t.State != core.StError {
				continue
			}
		}
		list = append(list, t)
	}
	if len(list) == 0 {
		return Reply{OK: true, Reply: tr(lang, "No matching tasks.")}
	}
	var b strings.Builder
	ids := make([]string, 0, len(list))
	for i, t := range list {
		if i >= 30 {
			b.WriteString(tr(lang, "…and {0} more tasks", strconv.Itoa(len(list)-30)) + "\n")
			break
		}
		ids = append(ids, t.Hash)
		fmt.Fprintf(&b, "%d. %s — %s\n", i+1, t.Name, progressLine(lang, t))
	}
	s.mu.Lock()
	s.lists[caller] = listCtx{ids: ids, expires: s.now().Add(10 * time.Minute)}
	s.mu.Unlock()
	return Reply{OK: true, Reply: strings.TrimSpace(b.String())}
}

// resolve finds a task by list number or id prefix.
func (s *Service) resolve(p *auth.Principal, caller, arg string) (*core.Task, error) {
	arg = strings.TrimSpace(arg)
	if arg == "" {
		return nil, errNoNumber
	}
	if n, err := strconv.Atoi(arg); err == nil && len(arg) < 4 {
		s.mu.Lock()
		ctx, ok := s.lists[caller]
		s.mu.Unlock()
		if !ok || s.now().After(ctx.expires) {
			return nil, errListGone
		}
		if n < 1 || n > len(ctx.ids) {
			return nil, errBadNumber
		}
		t := s.m.Live(ctx.ids[n-1])
		if t == nil || !p.SeesOwner(t.Owner) {
			return nil, errTaskGone
		}
		return t, nil
	}
	arg = strings.ToLower(arg)
	if len(arg) >= 4 {
		var found *core.Task
		for _, t := range s.visible(p) {
			if strings.HasPrefix(t.Hash, arg) {
				if found != nil {
					return nil, errAmbiguous
				}
				found = t
			}
		}
		if found != nil {
			return found, nil
		}
	}
	return nil, errNoTask
}

func taskRef(t *core.Task) map[string]any {
	return map[string]any{"id": t.Hash, "name": t.Name, "state": t.State}
}

func short(id string) string {
	if len(id) > 8 {
		return id[:8]
	}
	return id
}

func (s *Service) cmdAdd(lang string, p *auth.Principal, text string) Reply {
	links := linkLineRe.FindAllString(text, 50)
	if len(links) == 0 {
		return Reply{Reply: tr(lang, "No URL or magnet link found. Usage: /add <URL>")}
	}
	o := core.AddOptions{Owner: p.User, Admin: p.Admin, AllTasks: p.SeesAll(), Guard: !p.Interactive(), AutoRemove: "default", Caller: "Chat"}
	if p.Via == "token" && p.Token != nil {
		o.Caller = "API: " + p.Token.Name
	}
	if len(p.Folders) > 0 {
		o.TempDir = p.Folders[0]
		// The default destination must be on the list too
		if s.folders == nil || !s.folders(p, &o) {
			return Reply{Reply: tr(lang, "This token may not download to the default folder")}
		}
	}
	var lines []string
	var last *core.AddResult
	for _, l := range links {
		var res *core.AddResult
		var err error
		// thunder://, flashget:// and qqdl:// carry the real link, maybe a magnet
		l = core.UnwrapLink(l)
		if strings.HasPrefix(strings.ToLower(l), "magnet:") {
			if !p.SourceAllowed("magnet") {
				lines = append(lines, tr(lang, "Magnet links are not allowed"))
				continue
			}
			res, err = s.m.AddMagnet(l, o)
		} else {
			if !p.SourceAllowed("url") {
				lines = append(lines, tr(lang, "URLs are not allowed"))
				continue
			}
			if b := s.m.FetchTorrentLink(l, o.Proxy, p.Admin && !o.Guard); b != nil {
				if !p.SourceAllowed("torrent") {
					lines = append(lines, tr(lang, ".torrent files are not allowed"))
					continue
				}
				res, err = s.m.AddTorrent(b, o)
			} else {
				res, err = s.m.AddURL(l, o)
			}
		}
		switch {
		case err != nil && errors.Is(err, core.ErrDuplicate):
			name := l
			if res != nil && res.Name != "" {
				name = res.Name
			}
			lines = append(lines, tr(lang, "Already on the list: {0}", name))
		case err != nil:
			lines = append(lines, tr(lang, "Could not add: {0}", addError(lang, err)))
		case res.Merged:
			lines = append(lines, tr(lang, "Merged into an existing task: {0}", res.Name))
			last = res
		default:
			lines = append(lines, tr(lang, "Added: {0} ({1})", firstNonEmpty(res.Name, l), s.queuePos(lang, res.ID)))
			last = res
		}
	}
	r := Reply{OK: last != nil, Reply: strings.Join(lines, "\n")}
	if last != nil {
		if t := s.m.Live(last.ID); t != nil {
			r.Task = taskRef(t)
			r.Buttons = []Button{{tr(lang, "Pause"), "/pause " + short(t.Hash)}}
		} else {
			r.Task = map[string]any{"id": last.ID, "name": last.Name}
		}
	}
	return r
}

func addError(lang string, err error) string {
	switch {
	case errors.Is(err, core.ErrBadURL):
		return tr(lang, "This kind of URL is not supported")
	case errors.Is(err, core.ErrBadMagnet):
		return tr(lang, "The magnet link is not valid")
	case errors.Is(err, core.ErrFolder):
		return tr(lang, "This folder cannot be used")
	case errors.Is(err, core.ErrBadTorrent):
		return tr(lang, "The torrent file is not valid")
	case errors.Is(err, core.ErrNoURL):
		return tr(lang, "This NAS cannot download this kind of URL (the download component dc-dl is not available)")
	case errors.Is(err, core.ErrNoBT):
		return tr(lang, "This NAS cannot download torrents (it has no torrent engine)")
	}
	return msgIn(lang, err.Error())
}

// queuePos describes where a new task waits ("Waiting, #2").
func (s *Service) queuePos(lang, id string) string {
	t := s.m.Live(id)
	if t == nil {
		return tr(lang, "Waiting")
	}
	n := 0
	for _, o := range s.m.List() {
		if o.Kind == t.Kind && (o.State == core.StQueued || o.State == core.StDownloading || o.State == core.StMetadata) && !o.UserPaused {
			n++
			if o.Hash == id {
				break
			}
		}
	}
	if t.UserPaused {
		return tr(lang, "Paused")
	}
	return tr(lang, "Waiting, #{0}", strconv.Itoa(n))
}

func (s *Service) cmdControl(lang string, p *auth.Principal, caller, cmd, arg string) Reply {
	done := map[string]string{"/pause": "Paused: {0}", "/resume": "Resumed: {0}", "/retry": "Retried: {0}"}[cmd]
	count := map[string]string{"/pause": "Paused {0} tasks", "/resume": "Resumed {0} tasks"}[cmd]
	do := func(t *core.Task) error {
		switch cmd {
		case "/pause":
			return s.m.Pause(t.Hash, 0, "chat")
		case "/resume":
			return s.m.Resume(t.Hash, "chat")
		}
		return s.m.Retry(t.Hash)
	}
	if strings.EqualFold(strings.TrimSpace(arg), "all") {
		if cmd == "/retry" {
			return Reply{Reply: tr(lang, "/retry needs one task number.")}
		}
		n := 0
		for _, t := range s.visible(p) {
			if t.State == core.StDone || t.State == core.StMoving {
				continue
			}
			if cmd == "/pause" && t.UserPaused || cmd == "/resume" && !t.UserPaused && t.State != core.StError {
				continue
			}
			if do(t) == nil {
				n++
			}
		}
		return Reply{OK: true, Reply: tr(lang, count, strconv.Itoa(n))}
	}
	t, err := s.resolve(p, caller, arg)
	if err != nil {
		return Reply{Reply: errIn(lang, err)}
	}
	if err := do(t); err != nil {
		return Reply{Reply: tr(lang, "Failed: {0}", msgIn(lang, api.ErrorText(err)))}
	}
	r := Reply{OK: true, Reply: tr(lang, done, t.Name), Task: taskRef(t)}
	if cmd == "/pause" {
		r.Buttons = []Button{{tr(lang, "Resume"), "/resume " + short(t.Hash)}}
	} else {
		r.Buttons = []Button{{tr(lang, "Pause"), "/pause " + short(t.Hash)}}
	}
	return r
}

func (s *Service) cmdDel(lang string, p *auth.Principal, caller, arg string) Reply {
	fields := strings.Fields(arg)
	if len(fields) == 0 {
		return Reply{Reply: tr(lang, "Usage: /del <number>")}
	}
	confirm := len(fields) > 1 && strings.EqualFold(fields[1], "confirm")
	t, err := s.resolve(p, caller, fields[0])
	if err != nil {
		return Reply{Reply: errIn(lang, err)}
	}
	key := caller + ":" + t.Hash
	if !confirm {
		s.mu.Lock()
		s.confirm[key] = t.Hash
		s.mu.Unlock()
		cmd := "/del " + fields[0] + " confirm"
		return Reply{OK: true, Reply: tr(lang, "Remove “{0}” from the list? The files are kept. To confirm, send {1}", t.Name, cmd), Task: taskRef(t),
			Buttons: []Button{{tr(lang, "Confirm removal"), "/del " + short(t.Hash) + " confirm"}}}
	}
	if err := s.m.Remove(t.Hash, false, false); err != nil {
		return Reply{Reply: tr(lang, "Failed: {0}", msgIn(lang, api.ErrorText(err)))}
	}
	s.mu.Lock()
	delete(s.confirm, key)
	s.mu.Unlock()
	return Reply{OK: true, Reply: tr(lang, "Removed from the list: {0} (the files are kept)", t.Name)}
}

func (s *Service) cmdSpeed(lang string, p *auth.Principal) Reply {
	var down, up int64
	active := 0
	for _, t := range s.visible(p) {
		down += t.DownRate
		up += t.UpRate
		if t.State == core.StDownloading {
			active++
		}
	}
	mode, next, nextMode := s.m.ScheduleState()
	sched := tr(lang, "Schedule: {0}", modeName(lang, mode))
	if !next.IsZero() {
		sched = tr(lang, "Schedule: {0}, {1} from {2}", modeName(lang, mode), modeName(lang, nextMode), next.Format("01/02 15:04"))
	}
	line := tr(lang, "↓ {0}  ↑ {1}, {2} downloading", SpeedH(down), SpeedH(up), strconv.Itoa(active)) + "\n" + sched
	return Reply{OK: true, Reply: line}
}

func (s *Service) cmdDisk(lang string, p *auth.Principal) Reply {
	st := s.m.Settings()
	var dirs []string
	if p.Admin {
		dirs = []string{st.TempDir}
		if st.MoveDir != "" && st.MoveDir != st.TempDir {
			dirs = append(dirs, st.MoveDir)
		}
	} else {
		dirs = []string{s.m.UserDownloadDir(p.User)}
	}
	var lines []string
	for _, d := range dirs {
		free := core.FreeSpace(d)
		if free < 0 {
			continue
		}
		lines = append(lines, tr(lang, "{0}: {1} free", s.m.DisplayPath(p.User, d), SizeH(free)))
	}
	if len(lines) == 0 {
		return Reply{Reply: tr(lang, "Could not get the free space.")}
	}
	return Reply{OK: true, Reply: strings.Join(lines, "\n")}
}

// ParseRate parses "2M", "500K", "1.5MB/s", "off" into KB/s (0 = off).
func ParseRate(s string) (int, error) {
	s = strings.ToUpper(strings.TrimSpace(s))
	if s == "OFF" || s == "0" || s == "NONE" || s == "關" {
		return 0, nil
	}
	s = strings.TrimSuffix(strings.TrimSuffix(s, "/S"), "B")
	mult := 1.0
	switch {
	case strings.HasSuffix(s, "G"):
		mult, s = 1024*1024, strings.TrimSuffix(s, "G")
	case strings.HasSuffix(s, "M"):
		mult, s = 1024, strings.TrimSuffix(s, "M")
	case strings.HasSuffix(s, "K"):
		s = strings.TrimSuffix(s, "K")
	}
	f, err := strconv.ParseFloat(strings.TrimSpace(s), 64)
	if err != nil || f <= 0 {
		return 0, errBadRate
	}
	return int(f*mult + 0.5), nil
}

func (s *Service) cmdLimit(lang, arg string) Reply {
	kb, err := ParseRate(arg)
	if err != nil {
		return Reply{Reply: errIn(lang, err)}
	}
	st := s.m.Settings()
	st.HTTP.MaxDown, st.FTP.MaxDown, st.BT.MaxDown = kb, kb, kb
	if err := s.m.SaveSettings(st); err != nil {
		return Reply{Reply: tr(lang, "Failed: {0}", msgIn(lang, api.ErrorText(err)))}
	}
	if kb == 0 {
		return Reply{OK: true, Reply: tr(lang, "Download speed limit removed")}
	}
	return Reply{OK: true, Reply: tr(lang, "Download speed limit (for URLs, FTP and torrents each): {0}", SpeedH(int64(kb)*1024))}
}

func (s *Service) cmdSched(lang, arg string) Reply {
	st := s.m.Settings()
	switch strings.ToLower(strings.TrimSpace(arg)) {
	case "on", "開":
		st.Schedule.Enabled = true
	case "off", "關":
		st.Schedule.Enabled = false
	default:
		if st.Schedule.Enabled {
			return Reply{OK: true, Reply: tr(lang, "The schedule is on. Usage: /sched on|off")}
		}
		return Reply{OK: true, Reply: tr(lang, "The schedule is off. Usage: /sched on|off")}
	}
	if err := s.m.SaveSettings(st); err != nil {
		return Reply{Reply: tr(lang, "Failed: {0}", msgIn(lang, api.ErrorText(err)))}
	}
	if st.Schedule.Enabled {
		return Reply{OK: true, Reply: tr(lang, "Schedule turned on")}
	}
	return Reply{OK: true, Reply: tr(lang, "Schedule turned off; always full speed")}
}

// commandLang is the language of a reply to POST /commands: the locale
// the request names, else its X-DC-Lang, else the account's.
func (s *Service) commandLang(locale, header, user string) string {
	if l := i18n.Code(locale); l != "" {
		return l
	}
	if strings.TrimSpace(header) != "" {
		return i18n.Norm(header)
	}
	return s.userLang(user)
}

func callerKey(p *auth.Principal) string {
	if p.Via == "token" && p.Token != nil {
		return "tok:" + p.Token.ID
	}
	return "user:" + p.User
}

func (s *Service) commandRoutes(srv *api.Server) {
	srv.Route("POST /commands", "", 0, func(w http.ResponseWriter, r *http.Request, p *auth.Principal) {
		var b struct {
			Text   string `json:"text"`
			Locale string `json:"locale"`
		}
		if err := api.Decode(r, &b); err != nil {
			api.Error(w, 400, "bad_request", err.Error())
			return
		}
		if strings.TrimSpace(b.Text) == "" {
			api.Error(w, 400, "bad_request", "text is required")
			return
		}
		api.OK(w, s.RunIn(s.commandLang(b.Locale, r.Header.Get("X-DC-Lang"), p.User), p, callerKey(p), b.Text))
	})
}

// routes registers every route of the package.
func (s *Service) routes(srv *api.Server) {
	s.channelRoutes(srv)
	s.adapterRoutes(srv)
	s.commandRoutes(srv)
	s.lineRoutes(srv)
}
