// dcd is the Download Center control daemon: HTTP server for the UI, the
// REST API and the event stream; queue, schedule and events; supervisor of
// the download engines.
package main

import (
	"context"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"downloadcenter/internal/api"
	"downloadcenter/internal/auth"
	"downloadcenter/internal/core"
	"downloadcenter/internal/engine/dl"
	"downloadcenter/internal/logfiles"
	"downloadcenter/internal/netutil"
	"downloadcenter/internal/phpbox"
	"downloadcenter/internal/qts"
	"downloadcenter/internal/store"
	"downloadcenter/internal/trackers"
)

// Version is set at build time (-ldflags "-X main.Version=...").
var Version = "dev"

// instanceLock holds data/run/dcd.lock for the life of the process (kept
// here so that the garbage collector never closes it).
var instanceLock *os.File

func main() {
	switch startMode(os.Args, os.Getenv) {
	case "cgi":
		// Run by a web server (a ds.cgi link left by versions up to 1.4.5):
		// nothing is served this way any more. Decided first: a web request
		// never reaches the commands or the sandbox helper
		refuseCGI(os.Stdout)
		os.Exit(0)
	case "helper":
		// The sandbox's first process for search plugins (see phpbox)
		os.Exit(phpbox.Helper())
	}
	log.SetFlags(log.LstdFlags)
	if len(os.Args) < 2 {
		usage()
	}
	switch os.Args[1] {
	case "serve":
		serve(os.Args[2:])
	case "check-sid":
		if len(os.Args) < 3 {
			usage()
		}
		a, err := qts.ValidateSID(os.Args[2], "", "")
		if err != nil {
			fmt.Println("error:", err)
			os.Exit(1)
		}
		for k := range a {
			fmt.Println(k)
		}
		fmt.Println("authPassed =", a["authPassed"], "user =", a.User(), "isAdmin =", a["isAdmin"])
	case "version":
		fmt.Println(Version)
	default:
		usage()
	}
}

// startMode tells how dcd was started: "cgi" (a name ending in .cgi, or
// anything with a CGI environment: always refused), "helper" (the search
// sandbox's first process, never with a CGI environment, whatever its
// arguments) or "" (the commands).
func startMode(args []string, getenv func(string) string) string {
	if strings.HasSuffix(args[0], ".cgi") || getenv("GATEWAY_INTERFACE") != "" {
		return "cgi"
	}
	if getenv("REQUEST_METHOD") == "" && len(args) == 2 && args[1] == phpbox.HelperArg {
		return "helper"
	}
	return ""
}

// refuseCGI answers a CGI request with 404 and nothing else.
func refuseCGI(w io.Writer) {
	io.WriteString(w, "Status: 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 0\r\n\r\n")
}

func usage() {
	fmt.Fprintln(os.Stderr, "usage: dcd serve -root <QPKG_ROOT> [-port N] | dcd check-sid <sid> | dcd version")
	os.Exit(2)
}

func readPort(path string, def int) int {
	b, err := os.ReadFile(path)
	if err == nil {
		if n, err := strconv.Atoi(strings.TrimSpace(string(b))); err == nil && n > 1024 && n < 65536 {
			return n
		}
	}
	os.WriteFile(path, []byte(strconv.Itoa(def)+"\n"), 0600)
	return def
}

// rotateLog keeps the previous run's log as dcd.log.1 (and as dcd.log.crash
// when that run did not stop cleanly: data/run/ready names a process that
// is gone) and points stdout and stderr at a new dcd.log. It only acts when
// they are that file (the service script's redirect), and runs after the
// lock, so a dcd that leaves because another one runs rotates nothing.
func rotateLog(data string) {
	logs := filepath.Join(data, "logs")
	cur := filepath.Join(logs, "dcd.log")
	if !logfiles.StdioIs(cur) {
		return
	}
	unclean := 0
	if b, err := os.ReadFile(filepath.Join(data, "run", "ready")); err == nil {
		if pid, _ := strconv.Atoi(strings.TrimSpace(string(b))); pid > 1 && pid != os.Getpid() {
			if _, err := os.Stat(fmt.Sprintf("/proc/%d", pid)); err != nil {
				unclean = pid
			}
		}
	}
	if unclean > 0 {
		crash := filepath.Join(logs, "dcd.log.crash")
		os.Remove(crash)
		os.Link(cur, crash)
	}
	if logfiles.RotateStdio(cur) != nil {
		return
	}
	if unclean > 0 {
		log.Printf("the previous dcd (pid %d) did not stop cleanly; its log is kept as dcd.log.crash", unclean)
	}
}

// removeAria2 cleans up after versions that ran aria2 (up to 0.9.0): those
// kept aria2c running across dcd restarts, and a package update leaves
// files the new package no longer has.
func removeAria2(root, data string) {
	pidFile := filepath.Join(data, "run", "aria2.pid")
	if b, err := os.ReadFile(pidFile); err == nil {
		if pid, _ := strconv.Atoi(strings.TrimSpace(string(b))); pid > 1 {
			if cmdline, _ := os.ReadFile(fmt.Sprintf("/proc/%d/cmdline", pid)); strings.Contains(string(cmdline), "aria2c") {
				log.Printf("stopping aria2c (pid %d) left by an earlier version", pid)
				syscall.Kill(pid, syscall.SIGTERM)
				for i := 0; i < 50; i++ {
					if _, err := os.Stat(fmt.Sprintf("/proc/%d", pid)); err != nil {
						break
					}
					time.Sleep(100 * time.Millisecond)
				}
				syscall.Kill(pid, syscall.SIGKILL)
			}
		}
	}
	for _, p := range []string{pidFile, filepath.Join(root, "bin", "aria2c"),
		filepath.Join(data, "aria2.conf"), filepath.Join(data, "aria2.secret"), filepath.Join(data, "aria2_port"),
		filepath.Join(data, "aria2.dht"), filepath.Join(data, "logs", "aria2.log"), filepath.Join(data, "logs", "aria2.out")} {
		os.Remove(p)
	}
}

func serve(args []string) {
	fs := flag.NewFlagSet("serve", flag.ExitOnError)
	root := fs.String("root", "", "QPKG install path")
	port := fs.Int("port", 0, "HTTP port on 127.0.0.1")
	devUser := fs.String("dev-user", "", "development only: direct loopback requests act as this user")
	fs.Parse(args)
	if *root == "" {
		usage()
	}
	// Downloads are group-writable like in shared folders (also inherited
	// by dc-bt); data/ itself stays private through explicit modes
	syscall.Umask(0002)
	data := filepath.Join(*root, "data")
	os.MkdirAll(filepath.Join(data, "run"), 0700)
	os.MkdirAll(filepath.Join(data, "logs"), 0700)
	os.Chmod(data, 0700)
	// One dcd per installation: a second one (two starts at once, or a
	// service script that lost track of the running one) leaves before it
	// touches anything. The lock is close-on-exec, so the engines never
	// hold it after dcd is gone
	lock, err := os.OpenFile(filepath.Join(data, "run", "dcd.lock"), os.O_RDWR|os.O_CREATE, 0600)
	if err != nil {
		log.Fatalf("lock: %v", err)
	}
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		b, _ := os.ReadFile(filepath.Join(data, "run", "dcd.pid"))
		log.Printf("another dcd is running (pid %s); exiting", strings.TrimSpace(string(b)))
		os.Exit(3)
	}
	instanceLock = lock
	// Written by dcd itself: the shell's $! is not always this process
	os.WriteFile(filepath.Join(data, "run", "dcd.pid"), []byte(strconv.Itoa(os.Getpid())+"\n"), 0600)
	rotateLog(data)
	// The same message again within a minute is counted, not repeated; the
	// files in data/logs stay within their limits (checked every minute)
	dedup := logfiles.NewDedup(os.Stderr)
	log.SetOutput(dedup)
	go func() {
		for range time.Tick(time.Minute) {
			dedup.Flush()
			logfiles.Maintain(filepath.Join(data, "logs"))
		}
	}()
	// Temporary files (such as large uploads) stay in the package's private
	// folder, not in the NAS's small shared /tmp
	tmp := filepath.Join(data, "tmp")
	os.RemoveAll(tmp)
	os.MkdirAll(tmp, 0700)
	os.Setenv("TMPDIR", tmp)
	// The value Apache proves itself with (data/proxy_auth)
	if err := api.LoadProxyAuth(data); err != nil {
		log.Printf("proxy key: %v (client addresses from the proxy are not believed)", err)
	}
	if *port == 0 {
		*port = readPort(filepath.Join(data, "http_port"), 18780)
	}
	log.Printf("dcd %s starting (root %s, port %d)", Version, *root, *port)
	// The port first: when it is taken, fail before the engines and the
	// tasks are touched (requests wait in the backlog until Serve)
	ln, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", *port))
	if err != nil {
		log.Fatalf("listen: %v", err)
	}
	// The package's CA list, trusted besides the system's
	netutil.SetExtraRoots(filepath.Join(*root, "certs", "cacert.pem"))

	// NAS models with little memory: lighter engine settings and defaults
	// (decided before the settings are loaded, which depend on it)
	profile, totalMiB, forced := core.DetectMemoryProfile("/proc/meminfo", data)
	core.SetMemoryProfile(profile)
	how := "memory " + strconv.FormatInt(totalMiB, 10) + " MiB"
	if forced {
		how = "set in data/memory_profile"
	}
	log.Printf("memory profile: %s (%s)", profile, how)
	if limit := core.ApplyMemoryLimit(profile, os.Getenv); limit > 0 {
		log.Printf("memory profile: soft memory limit %d MiB", limit>>20)
	}

	db, err := store.Open(filepath.Join(data, "dc.db"))
	if err != nil {
		log.Fatalf("database: %v", err)
	}
	// Before the settings load (a save drops the field): did the version
	// this one replaces serve Download Station's apps?
	tookOver := v4TakeoverWasOn(db)
	m := core.New(db, data)
	// A development instance shares the NAS with the installed package: it
	// never sweeps the NAS's shared folders
	m.Dev = *devUser != ""
	// The public tracker list, read through the notifications proxy
	public := trackers.New(db, data, Version)
	public.Proxy = func() string { return m.ProxyURL(m.Settings().Proxy.NotifyProfile) }
	m.Public = public

	// Engines: libcurl (dc-dl) for URLs, libtorrent (dc-bt) for torrents
	removeAria2(*root, data)
	// /downloadstation goes back to the firmware (never from a development
	// instance: the link belongs to the installed package)
	removedLink := false
	if *devUser == "" {
		removedLink = dropV4Takeover(*root)
	}
	ue := dl.New(filepath.Join(*root, "bin", "dc-dl"), data)
	ue.Logf = m.Log
	// A missing intermediate certificate is fetched with the proxy a regular
	// user's request to its address would use, not the task's choice
	ue.AIAProxy = m.RegularProxyURL
	if err := ue.Start(); err != nil {
		log.Printf("url engine: %v (URLs cannot be downloaded until dc-dl runs)", err)
	}
	m.URL = ue
	startOptional(m, *root, data)

	if err := m.Start(); err != nil {
		log.Fatalf("manager: %v", err)
	}
	au := auth.New(db)
	// Development instances share the NAS's QTS: leave its registration alone
	if *devUser == "" {
		au.KeepAppPrivilege()
	}
	srv := api.New(m, au, filepath.Join(*root, "web"), Version)
	api.SetOfficialCheck(func() (bool, bool) { return qts.QPKGInstalled("DownloadStation") })
	srv.DevUser = *devUser
	srv.Public = public
	// Administrators are told once that Download Station's apps no longer
	// connect, when this NAS served them before
	if noteV4Removal(db, tookOver || removedLink) {
		srv.Extra["v4_removed"] = true
	}
	if *devUser != "" {
		log.Printf("WARNING: development mode, loopback requests act as %s", *devUser)
	}
	registerExtensions(srv, m, au, *root, data)

	hs := &http.Server{Handler: srv, ReadHeaderTimeout: 30 * time.Second, IdleTimeout: 120 * time.Second}
	go func() {
		if err := hs.Serve(ln); err != nil && err != http.ErrServerClosed {
			log.Fatalf("http: %v", err)
		}
	}()
	os.WriteFile(filepath.Join(data, "run", "ready"), []byte(strconv.Itoa(os.Getpid())), 0600)
	log.Printf("dcd ready")

	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGTERM, syscall.SIGINT)
	<-sig
	log.Printf("dcd stopping")
	os.Remove(filepath.Join(data, "run", "ready"))
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	hs.Shutdown(ctx)
	cancel()
	stopExtensions()
	m.Stop()
	ue.Stop()
	for _, e := range m.Engines {
		e.Stop()
	}
	db.Close()
	log.Printf("dcd stopped")
}
