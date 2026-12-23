// Package lt is the engine adapter for dc-bt, the libtorrent 2.0 sidecar:
// line-delimited JSON over a unix socket in data/run (see dcbt/PROTOCOL.md).
// dcd starts dc-bt, reuses a running one after its own restart, and starts it
// again when it dies (the manager calls Start when StatusAll fails).
package lt

import (
	"bufio"
	"crypto/sha1"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"downloadcenter/internal/engine"
	"downloadcenter/internal/logfiles"
	"downloadcenter/internal/torrent"
)

// Available reports whether the dc-bt binary exists and is executable.
func Available(bin string) bool {
	st, err := os.Stat(bin)
	return err == nil && st.Mode().IsRegular() && st.Mode()&0111 != 0
}

// New returns the adapter (nil when the binary is missing).
func New(bin, dataDir string) engine.Engine {
	if !Available(bin) {
		return nil
	}
	return newEngine(bin, dataDir)
}

// Engine talks to one dc-bt process.
type Engine struct {
	bin     string
	dataDir string

	smu     sync.Mutex // start/stop
	mu      sync.Mutex // connection state
	conn    net.Conn
	wmu     sync.Mutex
	nextID  int64
	pending map[int64]chan reply
	global  engine.Global
	haveG   bool
	version string       // libtorrent's (the client identity is built from it)
	dcbt    atomic.Value // dc-bt's own version (string)
	cmd     *exec.Cmd
	oldBT   atomic.Bool // dc-bt older than 1.1: cannot move data while seeding
	finder  atomic.Bool // dc-bt 1.4 or newer: refresh_peers, set_trackers
	safeDir atomic.Bool // dc-bt 1.5 or newer: untrusted_dir
	adoptOK atomic.Bool // dc-bt 1.7 or newer: adopt_from (1.6 took over files on weaker checks)
	// dc-bt 1.8 or newer: status_all answers only the torrents that changed
	changedOK atomic.Bool
	connGen   atomic.Uint64 // counts the connections to dc-bt

	// The last status of every torrent (without file lists), which the
	// changed answers of dc-bt 1.8 are merged into
	cmu      sync.Mutex
	cache    map[string]*engine.Status
	cacheGen uint64    // connGen of the answers in cache
	cacheAt  time.Time // when dc-bt last answered every torrent
	now      func() time.Time
	// Torrents dcd has just sent a command for (until when): asked for one
	// by one until then, as are those moving or being checked, whatever the
	// changed answers say
	watchMu sync.Mutex
	watch   map[string]time.Time

	// CAFile: certificate authorities trusted besides the system's (the
	// package's list); a missing file means the system's alone
	CAFile string
	lib    atomic.Value // libtorrent version (string), for the default identity
	// The client identity ([2]string: Global.PeerID, PeerAgent) the running
	// dc-bt started with. Torrents keep the peer id they were added with, so
	// it keeps that identity until it starts again: sending a new User-Agent
	// alone would announce a mix of both.
	runIdentity atomic.Value

	omu       sync.Mutex
	offsets   map[string]int64 // upload already counted before a resumed re-add
	needOff   map[string]bool
	resumeFor map[string]string // official .fastresume to use on the next add
	// untrusted_dir torrents whose data is in their destination folder, which
	// dc-bt does not use: dc-bt did not start them and reports nothing, they
	// count as having finished seeding (until Remove)
	seeded  map[string]*engine.Status
	adopted map[string]bool // the last add took the data in the destination over
}

type reply struct {
	OK     bool            `json:"ok"`
	Error  string          `json:"error"`
	Result json.RawMessage `json:"result"`
}

func newEngine(bin, dataDir string) *Engine {
	return &Engine{bin: bin, dataDir: dataDir, pending: map[int64]chan reply{},
		offsets: map[string]int64{}, needOff: map[string]bool{}, resumeFor: map[string]string{}, seeded: map[string]*engine.Status{},
		adopted: map[string]bool{}, CAFile: PackageCAFile(bin), now: time.Now}
}

// PackageCAFile is where the package keeps its list of certificate
// authorities: certs/cacert.pem beside the bin folder of the engine.
func PackageCAFile(bin string) string {
	return filepath.Join(filepath.Dir(filepath.Dir(bin)), "certs", "cacert.pem")
}

// caArgs is --ca-file for a sidecar when the list is there.
func caArgs(path, who string) []string {
	if path == "" {
		return nil
	}
	if f, err := os.Open(path); err == nil {
		f.Close()
		return []string{"--ca-file", path}
	}
	log.Printf("%s: no certificate list at %s: the system's certificate authorities only", who, path)
	return nil
}

func (e *Engine) Name() string    { return "libtorrent" }
func (e *Engine) Version() string { return e.version }

func (e *Engine) Caps() engine.Caps {
	return engine.Caps{
		Socks5Peers:          true,
		Socks5Trackers:       true,
		HTTPProxy:            true,
		UPnP:                 true,
		FilePriorityLevels:   true,
		GlobalConnLimit:      true,
		Sequential:           true,
		MoveWhileSeeding:     !e.oldBT.Load(),
		Webseeds:             true,
		ResumeImportOfficial: true,
		Torrents:             true,
		PeerRefresh:          e.finder.Load(),
		AdoptData:            e.adoptOK.Load(),
	}
}

// sockPath is data/run/dc-bt.sock, or a private directory under /tmp when
// that path is too long for a unix socket address (108 bytes).
func (e *Engine) sockPath() string {
	p := filepath.Join(e.dataDir, "run", "dc-bt.sock")
	if len(p) < 100 {
		return p
	}
	h := sha1.Sum([]byte(e.dataDir))
	dir := filepath.Join(os.TempDir(), "dc-bt-"+hex.EncodeToString(h[:6]))
	os.Mkdir(dir, 0700)
	// Only a folder of our own that nobody else can enter: another account
	// could have made it first. Otherwise the long path, which cannot be
	// listened on, so dc-bt does not start
	var st syscall.Stat_t
	if err := syscall.Lstat(dir, &st); err != nil || st.Mode&syscall.S_IFMT != syscall.S_IFDIR ||
		int(st.Uid) != os.Getuid() || st.Mode&0077 != 0 {
		return p
	}
	return filepath.Join(dir, "sock")
}
func (e *Engine) pidPath() string      { return filepath.Join(e.dataDir, "run", "dc-bt.pid") }
func (e *Engine) settingsPath() string { return filepath.Join(e.dataDir, "dc-bt.json") }

var errRestart = errors.New("dc-bt: restart required for the new client identity")

// TrackerCertificate is what a tracker's message says when its certificate
// cannot be verified (OpenSSL's "certificate verify failed" and the like):
// on old firmware the system's list of certificate authorities is the
// usual cause.
const TrackerCertificate = "its certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date"

// ownIdentity is libtorrent's own peer id prefix and User-Agent for its
// version, written the way libtorrent's generate_fingerprint does it:
// "2.0.15.0" gives "-LT20F0-" and "libtorrent/2.0.15.0". Empty when the
// version is unknown.
func ownIdentity(version string) (string, string) {
	if version == "" {
		return "", ""
	}
	b := []byte("-LT0000-")
	for i, p := range strings.SplitN(version, ".", 4) {
		n, err := strconv.Atoi(p)
		if err != nil || n < 0 || n > 35 {
			return "", ""
		}
		if n < 10 {
			b[3+i] = byte('0' + n)
		} else {
			b[3+i] = byte('A' + n - 10)
		}
	}
	return string(b), "libtorrent/" + version
}

func (e *Engine) libVersion() string {
	v, _ := e.lib.Load().(string)
	return v
}

// OwnIdentity reports the identity the default client identity setting uses.
func (e *Engine) OwnIdentity() (string, string) { return ownIdentity(e.libVersion()) }

// binVersion asks the dc-bt binary for its libtorrent version, before the
// first start (its settings are read when it starts).
func (e *Engine) binVersion() {
	out, err := exec.Command(e.bin, "--version").Output()
	if err != nil {
		return
	}
	// "dc-bt 1.3 libtorrent 2.0.15.0"
	if f := strings.Fields(string(out)); len(f) == 4 && f[2] == "libtorrent" {
		e.lib.Store(f[3])
	}
}

// settingsJSON maps the global options to the dc-bt settings object; lib is
// the libtorrent version, whose own identity is the default one.
func settingsJSON(g engine.Global, lib string) map[string]any {
	from, to := g.PortFrom, g.PortTo
	if from <= 0 {
		from, to = 16891, 16899
	}
	if to < from {
		to = from
	}
	px := map[string]any{"type": "none"}
	// "Proxy only" without a usable proxy is sent as such: dc-bt then makes
	// no connection at all rather than direct ones
	if g.Proxy.Type != "" && g.Proxy.Type != "none" && (g.Proxy.Host != "" || g.Proxy.Force) {
		px = map[string]any{
			"type": g.Proxy.Type, "host": g.Proxy.Host, "port": g.Proxy.Port,
			"user": g.Proxy.User, "pass": g.Proxy.Pass,
			"hostnames": g.Proxy.RemoteDNS, "peers": g.Proxy.ApplyPeers,
			"trackers": g.Proxy.ApplyTrackers, "force": g.Proxy.Force,
		}
		if g.Proxy.Type == "http" {
			// An HTTP proxy is only offered for trackers
			px["peers"] = false
		}
	}
	prefix, agent := g.PeerID, g.PeerAgent
	if prefix == "" {
		prefix, agent = ownIdentity(lib)
	}
	return map[string]any{
		"listen_from": from, "listen_to": to,
		"dht": g.DHT, "lsd": g.LSD, "pex": g.PEX, "upnp": g.UPnP, "encrypt": g.Encrypt,
		"connections_limit": g.MaxConn, "max_down": g.MaxDown, "max_up": g.MaxUp,
		"peer_id_prefix": prefix, "user_agent": agent,
		"proxy": px,
		// dc-bt 1.8: lighter session settings on NAS models with little memory
		"memory_profile": g.MemoryProfile,
	}
}

func (e *Engine) writeSettings() error {
	b, _ := json.Marshal(settingsJSON(e.global, e.libVersion()))
	os.MkdirAll(e.dataDir, 0700)
	tmp := e.settingsPath() + ".tmp"
	if err := os.WriteFile(tmp, b, 0600); err != nil {
		return err
	}
	return os.Rename(tmp, e.settingsPath())
}

// Start connects to a running dc-bt or starts one.
func (e *Engine) Start() error {
	e.smu.Lock()
	defer e.smu.Unlock()
	if e.connected() {
		if _, err := e.getVersion(); err == nil {
			return nil
		}
		e.disconnect()
	}
	if err := e.connect(); err == nil {
		if v, err := e.getVersion(); err == nil {
			e.version = v
			e.runIdentity.Store([2]string{e.global.PeerID, e.global.PeerAgent})
			if e.haveG {
				e.call("apply_settings", map[string]any{"settings": settingsJSON(e.global, e.libVersion())}, nil)
			}
			log.Printf("libtorrent: reusing running dc-bt %s (libtorrent %s)", e.dcbtVersion(), v)
			return nil
		}
		e.disconnect()
	}
	return e.spawn()
}

func (e *Engine) spawn() error {
	os.MkdirAll(filepath.Join(e.dataDir, "run"), 0700)
	os.MkdirAll(filepath.Join(e.dataDir, "logs"), 0700)
	os.MkdirAll(filepath.Join(e.dataDir, "bt"), 0700)
	os.MkdirAll(filepath.Join(e.dataDir, "torrents"), 0700)
	if e.libVersion() == "" {
		e.binVersion()
	}
	e.runIdentity.Store([2]string{e.global.PeerID, e.global.PeerAgent})
	if err := e.writeSettings(); err != nil {
		return err
	}
	e.killStale()
	args := []string{"--socket", e.sockPath(), "--state", filepath.Join(e.dataDir, "bt"),
		"--torrents", filepath.Join(e.dataDir, "torrents"), "--settings", e.settingsPath()}
	cmd := exec.Command(e.bin, append(args, caArgs(e.CAFile, "libtorrent")...)...)
	cmd.Dir = e.dataDir
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	// Bounded like every log in data/logs (dcd cuts it while dc-bt runs)
	logPath := filepath.Join(e.dataDir, "logs", "dc-bt.log")
	logfiles.Rotate(logPath, logfiles.Max)
	lf, _ := os.OpenFile(logPath, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0600)
	cmd.Stdout, cmd.Stderr = lf, lf
	if err := cmd.Start(); err != nil {
		if lf != nil {
			lf.Close()
		}
		return fmt.Errorf("dc-bt: start: %w", err)
	}
	e.cmd = cmd
	os.WriteFile(e.pidPath(), []byte(strconv.Itoa(cmd.Process.Pid)), 0600)
	go func() {
		cmd.Wait()
		if lf != nil {
			lf.Close()
		}
	}()
	for i := 0; i < 75; i++ {
		time.Sleep(200 * time.Millisecond)
		if e.connect() == nil {
			if v, err := e.getVersion(); err == nil {
				e.version = v
				log.Printf("libtorrent: started dc-bt %s (libtorrent %s, pid %d)", e.dcbtVersion(), v, cmd.Process.Pid)
				return nil
			}
			e.disconnect()
		}
	}
	return errors.New("dc-bt did not come up")
}

// killStale stops a dc-bt from an earlier dcd that no longer answers.
func (e *Engine) killStale() {
	b, err := os.ReadFile(e.pidPath())
	if err != nil {
		return
	}
	pid, _ := strconv.Atoi(strings.TrimSpace(string(b)))
	if pid <= 1 {
		return
	}
	cmdline, _ := os.ReadFile(fmt.Sprintf("/proc/%d/cmdline", pid))
	if !strings.Contains(string(cmdline), "dc-bt") {
		return
	}
	syscall.Kill(pid, syscall.SIGTERM)
	for i := 0; i < 50; i++ {
		if _, err := os.Stat(fmt.Sprintf("/proc/%d", pid)); err != nil {
			return
		}
		time.Sleep(200 * time.Millisecond)
	}
	syscall.Kill(pid, syscall.SIGKILL)
}

func (e *Engine) connected() bool {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.conn != nil
}

func (e *Engine) connect() error {
	c, err := net.DialTimeout("unix", e.sockPath(), 2*time.Second)
	if err != nil {
		return err
	}
	e.mu.Lock()
	if e.conn != nil {
		e.conn.Close()
	}
	e.conn = c
	e.connGen.Add(1)
	e.mu.Unlock()
	go e.readLoop(c)
	return nil
}

func (e *Engine) disconnect() {
	e.mu.Lock()
	if e.conn != nil {
		e.conn.Close()
		e.conn = nil
	}
	for id, ch := range e.pending {
		ch <- reply{Error: "dc-bt: connection closed"}
		delete(e.pending, id)
	}
	e.mu.Unlock()
}

func (e *Engine) readLoop(c net.Conn) {
	sc := bufio.NewScanner(c)
	sc.Buffer(make([]byte, 64*1024), 256<<20)
	for sc.Scan() {
		var msg struct {
			ID    *int64 `json:"id"`
			Event string `json:"event"`
			reply
		}
		if err := json.Unmarshal(sc.Bytes(), &msg); err != nil {
			continue
		}
		if msg.ID == nil {
			if msg.Event == "listen_failed" || msg.Event == "torrent_error" {
				log.Printf("libtorrent: %s", sc.Text())
			}
			continue
		}
		e.mu.Lock()
		ch := e.pending[*msg.ID]
		delete(e.pending, *msg.ID)
		e.mu.Unlock()
		if ch != nil {
			ch <- msg.reply
		}
	}
	e.mu.Lock()
	if e.conn == c {
		e.conn = nil
		for id, ch := range e.pending {
			ch <- reply{Error: "dc-bt: connection closed"}
			delete(e.pending, id)
		}
	}
	e.mu.Unlock()
	c.Close()
}

// call sends one command and waits for its answer.
func (e *Engine) call(cmd string, args map[string]any, out any) error {
	if ref, _ := args["infohash"].(string); ref != "" && !readOnly[cmd] {
		e.touch(ref)
	}
	return e.callTimeout(cmd, args, out, 30*time.Second)
}

// readOnly are the commands that change nothing of a torrent.
var readOnly = map[string]bool{"status": true, "peers": true, "trackers": true, "sources": true}

// watchFor is how long after a command its torrent is asked for one by one.
const watchFor = 5 * time.Second

// touch: dcd sent a command for ref; its status is asked for by itself until
// watchFor has passed (the effect may not show in libtorrent's updates yet).
func (e *Engine) touch(ref string) {
	e.watchMu.Lock()
	if e.watch == nil {
		e.watch = map[string]time.Time{}
	}
	e.watch[ref] = e.now().Add(watchFor)
	e.watchMu.Unlock()
}

func (e *Engine) callTimeout(cmd string, args map[string]any, out any, timeout time.Duration) error {
	e.mu.Lock()
	c := e.conn
	if c == nil {
		e.mu.Unlock()
		return errors.New("dc-bt: not connected")
	}
	e.nextID++
	id := e.nextID
	ch := make(chan reply, 1)
	e.pending[id] = ch
	e.mu.Unlock()
	msg := map[string]any{}
	for k, v := range args {
		msg[k] = v
	}
	msg["id"] = id
	msg["cmd"] = cmd
	b, _ := json.Marshal(msg)
	b = append(b, '\n')
	e.wmu.Lock()
	c.SetWriteDeadline(time.Now().Add(10 * time.Second))
	_, err := c.Write(b)
	e.wmu.Unlock()
	if err != nil {
		e.mu.Lock()
		delete(e.pending, id)
		e.mu.Unlock()
		e.disconnect()
		return fmt.Errorf("dc-bt: %w", err)
	}
	select {
	case r := <-ch:
		if !r.OK {
			if r.Error == "" {
				r.Error = "failed"
			}
			if r.Error == "torrent not found" {
				return engine.ErrNotFound
			}
			return errors.New("dc-bt: " + r.Error)
		}
		if out != nil && len(r.Result) > 0 {
			return json.Unmarshal(r.Result, out)
		}
		return nil
	case <-time.After(timeout):
		e.mu.Lock()
		delete(e.pending, id)
		e.mu.Unlock()
		return errors.New("dc-bt: timeout")
	}
}

func (e *Engine) getVersion() (string, error) {
	var v struct {
		Dcbt       string `json:"dcbt"`
		Libtorrent string `json:"libtorrent"`
	}
	if err := e.callTimeout("version", nil, &v, 5*time.Second); err != nil {
		return "", err
	}
	e.oldBT.Store(!versionAtLeast(v.Dcbt, 1, 1))
	e.finder.Store(versionAtLeast(v.Dcbt, 1, 4))
	e.safeDir.Store(versionAtLeast(v.Dcbt, 1, 5))
	e.adoptOK.Store(versionAtLeast(v.Dcbt, 1, 7))
	e.changedOK.Store(versionAtLeast(v.Dcbt, 1, 8))
	e.lib.Store(v.Libtorrent)
	e.dcbt.Store(v.Dcbt)
	return v.Libtorrent, nil
}

// dcbtVersion is the version dc-bt reported ("" before it answered).
func (e *Engine) dcbtVersion() string {
	v, _ := e.dcbt.Load().(string)
	return v
}

// versionAtLeast compares a "major.minor" version.
func versionAtLeast(v string, major, minor int) bool {
	a, b, _ := strings.Cut(v, ".")
	b, _, _ = strings.Cut(b, ".") // "1.7.1": a patch level does not count
	ma, err := strconv.Atoi(a)
	if err != nil {
		return false
	}
	mi, _ := strconv.Atoi(b)
	return ma > major || ma == major && mi >= minor
}

func (e *Engine) Health() error {
	_, err := e.getVersion()
	return err
}

// Stop saves the state and ends dc-bt.
func (e *Engine) Stop() error {
	e.smu.Lock()
	defer e.smu.Unlock()
	e.shutdown()
	return nil
}

func (e *Engine) shutdown() {
	pid := 0
	if e.cmd != nil && e.cmd.Process != nil {
		pid = e.cmd.Process.Pid
	} else if b, err := os.ReadFile(e.pidPath()); err == nil {
		pid, _ = strconv.Atoi(strings.TrimSpace(string(b)))
	}
	e.callTimeout("shutdown", nil, nil, 5*time.Second)
	e.disconnect()
	if pid > 1 {
		for i := 0; i < 150; i++ {
			if _, err := os.Stat(fmt.Sprintf("/proc/%d", pid)); err != nil {
				break
			}
			if i == 100 {
				syscall.Kill(pid, syscall.SIGTERM)
			}
			time.Sleep(200 * time.Millisecond)
		}
		if _, err := os.Stat(fmt.Sprintf("/proc/%d", pid)); err == nil {
			syscall.Kill(pid, syscall.SIGKILL)
		}
	}
	e.cmd = nil
	os.Remove(e.pidPath())
}

// ApplyGlobal applies settings live (dc-bt needs no restart).
func (e *Engine) ApplyGlobal(g engine.Global) error {
	e.global, e.haveG = g, true
	e.writeSettings()
	if !e.connected() {
		return nil
	}
	live := g
	if run, ok := e.runIdentity.Load().([2]string); ok {
		live.PeerID, live.PeerAgent = run[0], run[1]
	}
	if err := e.call("apply_settings", map[string]any{"settings": settingsJSON(live, e.libVersion())}, nil); err != nil {
		return err
	}
	if live.PeerID != g.PeerID || live.PeerAgent != g.PeerAgent {
		return errRestart
	}
	return nil
}

// Restart applies new settings; dc-bt applies them live, or starts again
// when they need it (peer exchange, the client identity).
func (e *Engine) Restart(g engine.Global) error {
	if err := e.ApplyGlobal(g); err != nil {
		e.smu.Lock()
		e.shutdown()
		err = e.spawn()
		e.smu.Unlock()
		return err
	}
	return nil
}

// SetFastResume registers an official libtorrent 1.2 .fastresume file to try
// on the next Add of that info hash (used by the importer).
func (e *Engine) SetFastResume(infohash, path string) {
	e.omu.Lock()
	e.resumeFor[strings.ToLower(infohash)] = path
	e.omu.Unlock()
}

// Add adds a torrent; the reference is its info hash.
func (e *Engine) Add(hash string, r engine.AddRequest) (string, error) {
	if r.UntrustedDir && !e.safeDir.Load() {
		// An older dc-bt would follow links the user puts in the folder
		return "", engine.ErrEngineTooOld
	}
	args := map[string]any{
		"save_path":  r.Dir,
		"paused":     r.Paused,
		"seed_ratio": r.SeedRatio,
		"seed_time":  r.SeedTime,
		"sequential": r.Sequential,
		"check":      r.Check,
		"max_down":   r.MaxDown,
		"max_up":     r.MaxUp,
		"max_peers":  r.MaxPeers,
	}
	// The torrent dcd means: dc-bt gets a magnet written anew from what was
	// read out of it, so that both read the same info hash
	want := ""
	switch {
	case len(r.Torrent) > 0:
		if meta, err := torrent.Parse(r.Torrent); err == nil {
			want = meta.InfoHash
		}
		args["torrent_b64"] = base64.StdEncoding.EncodeToString(r.Torrent)
	case r.Magnet != "":
		mg, err := torrent.ParseMagnet(r.Magnet)
		if err != nil {
			return "", err
		}
		want = mg.InfoHash
		args["magnet"] = mg.Link()
	default:
		return "", errors.New("dc-bt: only torrents and magnet links")
	}
	if r.Select != nil {
		args["select"] = r.Select
	}
	if pm := levels(r.Priorities); pm != nil {
		args["priorities"] = pm
	}
	if r.Root != "" {
		args["root"] = r.Root
	}
	if len(r.Trackers) > 0 {
		args["trackers"] = r.Trackers
	}
	if r.MetadataOnly {
		args["metadata_only"] = true
	}
	if r.Guard {
		args["guard"] = true
	}
	if r.UntrustedDir {
		args["untrusted_dir"] = true
		if r.OwnerUID > 0 {
			args["owner_uid"], args["owner_gid"] = r.OwnerUID, r.OwnerGID
		}
		if r.AdoptFrom != "" && e.adoptOK.Load() {
			args["adopt_from"], args["adopt_root"] = r.AdoptFrom, r.AdoptRoot
			if r.AdoptRequired {
				args["adopt_required"] = true
			}
		}
	}
	if hash != "" {
		e.omu.Lock()
		if p := e.resumeFor[strings.ToLower(hash)]; p != "" {
			args["fastresume"] = p
			delete(e.resumeFor, strings.ToLower(hash))
		}
		e.omu.Unlock()
	}
	var res struct {
		Infohash string `json:"infohash"`
		Existed  bool   `json:"existed"`
		Resumed  bool   `json:"resumed"`
		SeedDone bool   `json:"seed_done"`
		Wanted   int64  `json:"total_wanted"`
		Adopted  int    `json:"adopted"`
		Adopting bool   `json:"adopting"`
	}
	if err := e.call("add", args, &res); err != nil {
		if r.UntrustedDir && (strings.Contains(err.Error(), "not a private folder") || strings.Contains(err.Error(), "cannot take over the data")) {
			return "", engine.ErrFolderNotPrivate
		}
		return "", err
	}
	if res.Adopting {
		return "", engine.ErrPending
	}
	if want != "" && res.Infohash != want {
		// Another torrent than the one asked for. It may be another task's,
		// so it is left alone
		return "", errors.New("dc-bt: the engine read another info hash")
	}
	e.touch(res.Infohash)
	e.omu.Lock()
	delete(e.seeded, res.Infohash)
	e.adopted[res.Infohash] = res.Adopted > 0
	if res.SeedDone {
		e.seeded[res.Infohash] = &engine.Status{Ref: res.Infohash, InfoHash: res.Infohash, State: engine.Complete,
			Seeding: true, Dir: r.Dir, Total: res.Wanted, Completed: res.Wanted, Availability: -1}
	}
	e.omu.Unlock()
	if res.SeedDone {
		return res.Infohash, nil
	}
	if res.Resumed && !r.MetadataOnly {
		// The resume data carries the all-time upload the manager already
		// counted before this re-add: report only what comes on top of it
		e.omu.Lock()
		e.needOff[res.Infohash] = true
		e.omu.Unlock()
	}
	return res.Infohash, nil
}

func (e *Engine) simple(cmd, ref string, extra map[string]any) error {
	args := map[string]any{"infohash": ref}
	for k, v := range extra {
		args[k] = v
	}
	return e.call(cmd, args, nil)
}

func (e *Engine) Pause(ref string) error {
	err := e.simple("pause", ref, nil)
	if err == engine.ErrNotFound {
		return nil
	}
	return err
}

func (e *Engine) Resume(ref string) error { return e.simple("resume", ref, nil) }

func (e *Engine) Remove(ref string) error {
	e.omu.Lock()
	delete(e.offsets, ref)
	delete(e.needOff, ref)
	delete(e.seeded, ref)
	e.omu.Unlock()
	return e.simple("remove", ref, nil)
}

// Adopted reports whether the last Add of ref took the data already in its
// destination over (AddRequest.AdoptFrom).
func (e *Engine) Adopted(ref string) bool {
	e.omu.Lock()
	defer e.omu.Unlock()
	return e.adopted[ref]
}

// Forget drops a finished torrent from the session, keeping its data.
func (e *Engine) Forget(ref string) { e.Remove(ref) }

// MoveStorage moves a torrent's data to dir; it keeps seeding from there.
func (e *Engine) MoveStorage(ref, dir, root string) error {
	return e.simple("move", ref, map[string]any{"save_path": dir, "root": root})
}

func (e *Engine) SetFiles(ref string, sel []int, prio map[int]int) error {
	if len(sel) == 0 {
		return errors.New("at least one file must be selected")
	}
	// Always sent: dc-bt keeps the levels it was given last until it gets
	// another set, so going back to a plain download sends an empty one
	pm := levels(prio)
	if pm == nil {
		pm = map[string]int{}
	}
	return e.simple("set_file_priorities", ref, map[string]any{"select": sel, "priorities": pm})
}

// levels turns file priorities into dc-bt's form, only when the caller used
// levels (high/normal/low = 7/4/1): plain "download" (1 everywhere) keeps
// libtorrent's default priority and gives nil.
func levels(prio map[int]int) map[string]int {
	used := false
	for _, p := range prio {
		if p > 1 {
			used = true
		}
	}
	if !used {
		return nil
	}
	pm := map[string]int{}
	for i, p := range prio {
		if p > 7 {
			p = 7
		}
		if p > 0 {
			pm[strconv.Itoa(i)] = p
		}
	}
	return pm
}

func (e *Engine) SetLimits(ref string, down, up int64) error {
	err := e.simple("set_limits", ref, map[string]any{"down": down, "up": up})
	if err == engine.ErrNotFound {
		return nil
	}
	return err
}

func (e *Engine) SetSequential(ref string, on bool) error {
	return e.simple("set_sequential", ref, map[string]any{"on": on})
}

func (e *Engine) SetSeeding(ref string, ratio float64, minutes int) error {
	return e.simple("set_seeding", ref, map[string]any{"seed_ratio": ratio, "seed_time": minutes})
}

func (e *Engine) AddTrackers(ref string, trackers []string) error {
	return e.simple("add_trackers", ref, map[string]any{"trackers": trackers})
}

// RefreshPeers makes a torrent with no connection forget its peers and look
// for peers again (dc-bt 1.4).
func (e *Engine) RefreshPeers(ref string) (bool, error) {
	if !e.finder.Load() {
		return false, engine.ErrUnsupported
	}
	var res struct {
		Refreshed bool `json:"refreshed"`
	}
	if err := e.call("refresh_peers", map[string]any{"infohash": ref}, &res); err != nil {
		return false, err
	}
	return res.Refreshed, nil
}

// SetGuard turns a torrent's address guard on or off (dc-bt 1.4).
func (e *Engine) SetGuard(ref string, on bool) error {
	if !e.finder.Load() {
		return engine.ErrUnsupported
	}
	return e.simple("set_guard", ref, map[string]any{"on": on})
}

// SetTrackers replaces the trackers of a torrent (dc-bt 1.4).
func (e *Engine) SetTrackers(ref string, trackers []string) error {
	if !e.finder.Load() {
		return engine.ErrUnsupported
	}
	if trackers == nil {
		trackers = []string{}
	}
	return e.simple("set_trackers", ref, map[string]any{"trackers": trackers})
}

// Sources reports each tracker of a torrent as its announces left it
// (dc-bt 1.4).
func (e *Engine) Sources(ref string) ([]engine.TrackerState, error) {
	if !e.finder.Load() {
		return nil, engine.ErrUnsupported
	}
	var res struct {
		Trackers []engine.TrackerState `json:"trackers"`
	}
	if err := e.call("sources", map[string]any{"infohash": ref}, &res); err != nil {
		return nil, err
	}
	for i := range res.Trackers {
		if strings.Contains(strings.ToLower(res.Trackers[i].Message), "certificate") {
			res.Trackers[i].Message = TrackerCertificate
		}
	}
	return res.Trackers, nil
}

func (e *Engine) ReplaceURIs(ref string, uris []string) error { return engine.ErrUnsupported }

// rawStatus is one torrent of status_all.
type rawStatus struct {
	Infohash        string   `json:"infohash"`
	Name            string   `json:"name"`
	SavePath        string   `json:"save_path"`
	State           string   `json:"state"`
	Paused          bool     `json:"paused"`
	Complete        bool     `json:"complete"`
	Moving          bool     `json:"moving"`
	MoveError       string   `json:"move_error"`
	HasMetadata     bool     `json:"has_metadata"`
	Error           string   `json:"error"`
	TotalWanted     int64    `json:"total_wanted"`
	TotalWantedDone int64    `json:"total_wanted_done"`
	AllTimeUpload   int64    `json:"all_time_upload"`
	AllTimeDownload int64    `json:"all_time_download"`
	DownRate        int64    `json:"down_rate"`
	UpRate          int64    `json:"up_rate"`
	Peers           int      `json:"peers"`
	Seeds           int      `json:"seeds"`
	KnownPeers      int      `json:"known_peers"`
	FoundPeers      *int     `json:"found_peers"`
	Private         bool     `json:"private"`
	Availability    *float64 `json:"availability"`
	LastSeen        int64    `json:"last_seen_complete"`
	DHTUp           bool     `json:"dht_up"`
	DHTPeers        int      `json:"dht_peers"`
	DHTReplyAt      int64    `json:"dht_reply_at"`
	Pieces          string   `json:"pieces"`
	NumPieces       int      `json:"num_pieces"`
	PieceLength     int64    `json:"piece_length"`
	Comment         string   `json:"comment"`
	Files           []struct {
		Index    int    `json:"index"`
		Path     string `json:"path"`
		Size     int64  `json:"size"`
		Done     int64  `json:"done"`
		Priority int    `json:"priority"`
		Pad      bool   `json:"pad"`
	} `json:"files"`
}

func (e *Engine) convert(r *rawStatus) *engine.Status {
	st := &engine.Status{
		Ref: r.Infohash, Name: r.Name, Dir: r.SavePath, InfoHash: r.Infohash,
		Total: r.TotalWanted, Completed: r.TotalWantedDone,
		DownRate: r.DownRate, UpRate: r.UpRate, Connections: r.Peers, Seeders: r.Seeds, KnownPeers: r.KnownPeers,
		Private:   r.HasMetadata && r.Private,
		NumPieces: r.NumPieces, PieceLength: r.PieceLength, Bitfield: r.Pieces, Comment: r.Comment,
		IsMetadata: r.State == "downloading_metadata" || !r.HasMetadata,
		Verifying:  r.State == "checking_files" || r.State == "checking_resume_data",
		Moving:     r.Moving, MoveError: r.MoveError,
		Availability: -1, LastSeenComplete: r.LastSeen,
		DHTUp: r.DHTUp, DHTPeers: r.DHTPeers, DHTReplyAt: r.DHTReplyAt,
	}
	if r.Availability != nil {
		st.Availability = *r.Availability
	}
	// Peers found without the NAS itself, which DHT and trackers hand back too
	if r.FoundPeers != nil {
		st.KnownPeers = *r.FoundPeers
	}
	e.omu.Lock()
	if e.needOff[r.Infohash] {
		e.offsets[r.Infohash] = r.AllTimeUpload
		delete(e.needOff, r.Infohash)
	}
	st.Uploaded = r.AllTimeUpload - e.offsets[r.Infohash]
	e.omu.Unlock()
	if st.Uploaded < 0 {
		st.Uploaded = 0
	}
	switch {
	case r.Complete:
		st.State = engine.Complete
		st.Seeding = true
	case r.Error != "":
		st.State = engine.Error
		st.ErrorCode = "libtorrent"
		st.ErrorMsg = r.Error
	case r.Paused:
		st.State = engine.Paused
	default:
		st.State = engine.Active
		st.Seeding = r.HasMetadata && (r.State == "finished" || r.State == "seeding")
	}
	for _, f := range r.Files {
		st.Files = append(st.Files, engine.File{
			Index: f.Index, Path: f.Path, Size: f.Size, Completed: f.Done,
			Selected: f.Priority > 0, Priority: f.Priority, Pad: f.Pad,
		})
	}
	return st
}

func (e *Engine) StatusAll() (map[string]*engine.Status, error) {
	return e.statusAll(true, true)
}

// fullEvery is how often the poll asks dc-bt 1.8 for every torrent rather
// than for those that changed (also after every new connection).
const fullEvery = 60 * time.Second

// statusChanged asks dc-bt 1.8 for the torrents that changed since its last
// answer and merges them into the statuses it keeps of the others: a torrent
// that did not change has the status it last had, without a file list (dcd
// takes a file list only when one comes); one whose pieces did not change
// keeps its last bitfield. Every fullEvery, and on a new connection, it asks
// for all of them, file lists included.
func (e *Engine) statusChanged(files, force bool) (map[string]*engine.Status, error) {
	e.cmu.Lock()
	defer e.cmu.Unlock()
	for attempt := 0; ; attempt++ {
		gen := e.connGen.Load()
		full := force || e.cache == nil || gen != e.cacheGen || e.now().Sub(e.cacheAt) >= fullEvery || attempt > 0
		var res struct {
			Torrents []rawStatus `json:"torrents"`
			Present  []string    `json:"present"`
			Full     bool        `json:"full"`
		}
		if err := e.call("status_all", map[string]any{"files": files || full, "changed": true, "full": full}, &res); err != nil {
			return nil, err
		}
		if full || res.Full {
			e.cache = map[string]*engine.Status{}
			e.cacheAt = e.now()
		}
		e.cacheGen = gen
		out := make(map[string]*engine.Status, len(res.Present))
		for i := range res.Torrents {
			r := &res.Torrents[i]
			st := e.convert(r)
			if old := e.cache[st.Ref]; old != nil && r.Pieces == "" && r.NumPieces > 0 {
				st.Bitfield = old.Bitfield
			}
			c := *st
			c.Files = nil
			e.cache[st.Ref] = &c
			out[st.Ref] = st
		}
		present := make(map[string]bool, len(res.Present))
		missing := false
		for _, ref := range res.Present {
			present[ref] = true
			if out[ref] != nil {
				continue
			}
			if c := e.cache[ref]; c != nil {
				cp := *c
				out[ref] = &cp
			} else {
				missing = true
			}
		}
		for ref := range e.cache {
			if !present[ref] {
				delete(e.cache, ref)
			}
		}
		// A torrent dc-bt has but never answered: never report it missing
		// (dcd would add it again), ask for everything once more
		if missing && attempt == 0 {
			continue
		}
		e.askWatched(out, res.Torrents)
		return out, nil
	}
}

// askWatched asks dc-bt for the status of the torrents a changed answer
// left out while dcd sent a command for them a moment ago, they move or they
// are being checked: what dcd decides from them (a move that seems lost, the
// progress of a check) must not come from an older answer. Caller holds cmu.
func (e *Engine) askWatched(out map[string]*engine.Status, answered []rawStatus) {
	now := e.now()
	got := make(map[string]bool, len(answered))
	for i := range answered {
		got[answered[i].Infohash] = true
	}
	watched := map[string]bool{}
	e.watchMu.Lock()
	for ref, until := range e.watch {
		if now.After(until) {
			delete(e.watch, ref)
		} else {
			watched[ref] = true
		}
	}
	e.watchMu.Unlock()
	for ref, c := range e.cache {
		if got[ref] || !(c.Moving || c.Verifying || watched[ref]) {
			continue
		}
		var r rawStatus
		if err := e.call("status", map[string]any{"infohash": ref}, &r); err != nil {
			continue
		}
		st := e.convert(&r)
		cp := *st
		cp.Files = nil
		e.cache[ref] = &cp
		out[ref] = st
	}
}

// StatusAllFiles is StatusAll, with the file lists only when files is set
// (they are the larger part of the answer for torrents of many files).
func (e *Engine) StatusAllFiles(files bool) (map[string]*engine.Status, error) {
	return e.statusAll(files, false)
}

// statusAll: every torrent with all its fields when all is set (StatusAll),
// else what changed merged into the last answers (dc-bt 1.8).
func (e *Engine) statusAll(files, all bool) (map[string]*engine.Status, error) {
	var out map[string]*engine.Status
	if e.changedOK.Load() {
		var err error
		if out, err = e.statusChanged(files, all); err != nil {
			return nil, err
		}
	} else {
		var res struct {
			Torrents []rawStatus `json:"torrents"`
		}
		if err := e.call("status_all", map[string]any{"files": files}, &res); err != nil {
			return nil, err
		}
		out = make(map[string]*engine.Status, len(res.Torrents))
		for i := range res.Torrents {
			s := e.convert(&res.Torrents[i])
			out[s.Ref] = s
		}
	}
	e.omu.Lock()
	for ref, st := range e.seeded {
		if out[ref] == nil {
			c := *st
			out[ref] = &c
		}
	}
	e.omu.Unlock()
	return out, nil
}

func (e *Engine) Status(ref string) (*engine.Status, error) {
	var r rawStatus
	if err := e.call("status", map[string]any{"infohash": ref}, &r); err != nil {
		e.omu.Lock()
		st := e.seeded[ref]
		e.omu.Unlock()
		if err == engine.ErrNotFound && st != nil {
			c := *st
			return &c, nil
		}
		return nil, err
	}
	return e.convert(&r), nil
}

func (e *Engine) Peers(ref string) ([]engine.Peer, error) {
	var res struct {
		Peers []struct {
			IP       string  `json:"ip"`
			Port     int     `json:"port"`
			Client   string  `json:"client"`
			DownRate int64   `json:"down_rate"`
			UpRate   int64   `json:"up_rate"`
			Seed     bool    `json:"seed"`
			Progress float64 `json:"progress"`
		} `json:"peers"`
	}
	if err := e.call("peers", map[string]any{"infohash": ref}, &res); err != nil {
		if err == engine.ErrNotFound {
			return nil, nil
		}
		return nil, err
	}
	out := make([]engine.Peer, 0, len(res.Peers))
	for _, p := range res.Peers {
		out = append(out, engine.Peer{IP: p.IP, Port: p.Port, Client: p.Client, DownRate: p.DownRate, UpRate: p.UpRate, Seeder: p.Seed, Progress: p.Progress})
	}
	return out, nil
}

func (e *Engine) Trackers(ref string) ([]string, error) {
	var res struct {
		Trackers []string `json:"trackers"`
	}
	if err := e.call("trackers", map[string]any{"infohash": ref}, &res); err != nil {
		return nil, err
	}
	return res.Trackers, nil
}

// SaveState writes resume data for every torrent.
func (e *Engine) SaveState() error {
	return e.callTimeout("save_state", nil, nil, 30*time.Second)
}
