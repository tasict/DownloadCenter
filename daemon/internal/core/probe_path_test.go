package core

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// A magnet's info hash names files and folders: nothing but 40 hex digits
// may come out of a link, whatever its parameter names look like.
func TestProbeStaysInItsFolder(t *testing.T) {
	m := testManager(t)
	m.Engines["libtorrent"] = &probeEngine{held: map[string]bool{}}
	probeMu.Lock()
	probes = map[string]*probe{}
	probeMu.Unlock()
	// Inside this test's own data folder
	victim := filepath.Join(m.DataDir, "victim")
	if err := os.MkdirAll(victim, 0700); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(victim, "keep.txt")
	if err := os.WriteFile(file, []byte("x"), 0600); err != nil {
		t.Fatal(err)
	}
	bad := "../victim" + strings.Repeat("/", 40-len("../victim")) + strings.Repeat("0", 24)
	link := "magnet:?x%74=urn:btmh:1220" + bad + "&xt.1=urn:btih:" + strings.Repeat("a", 40)
	_, hash, err := m.ProbeMagnet(link, "bob", false, true)
	t.Logf("probe: hash %q, err %v, folder %s", hash, err, m.probeDir(hash))
	if err == nil {
		m.CancelProbeOf(hash, "bob", false)
	}
	if _, serr := os.Stat(file); serr != nil {
		t.Fatalf("a cancelled probe deleted a folder outside its own: %v", serr)
	}
	if err != ErrBadMagnet {
		t.Errorf("link accepted: %v", err)
	}
}
