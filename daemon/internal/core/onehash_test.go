package core

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"downloadcenter/internal/qts"
)

// A torrent that is one task's never becomes another task's source: the
// engine has it once.
func TestSourceOfAnotherTask(t *testing.T) {
	m := btManager(t)
	bob := AddOptions{Owner: "bob", Admin: true, AutoRemove: "default"}
	eve := AddOptions{Owner: "eve", Admin: true, AutoRemove: "default"}
	victim := testTorrent("https://a.example.com/announce", false, "")
	if _, err := m.AddTorrent(victim, bob); err != nil {
		t.Fatal(err)
	}
	id := infoHash(t, victim)
	mine := testTorrent("https://a.example.com/announce", false, "mine")
	if _, err := m.AddTorrent(mine, eve); err != nil {
		t.Fatal(err)
	}
	eve.ContentOf = infoHash(t, mine)
	// The same info dictionary with another tracker
	changed := testTorrent("https://evil.example.com/announce", false, "")
	if _, err := m.AddTorrent(changed, eve); !errors.Is(err, ErrOtherOwner) {
		t.Errorf("someone else's torrent as a source: %v", err)
	}
	if b, _ := os.ReadFile(m.torrentPath(id)); !bytes.Equal(b, victim) {
		t.Error("someone else's .torrent was replaced")
	}
	if len(m.Sources(infoHash(t, mine))) != 0 {
		t.Error("source recorded")
	}
	// One's own is a duplicate
	eve.Owner = "bob"
	eve.AllTasks = true
	var dup *DupError
	if _, err := m.AddTorrent(changed, eve); !errors.As(err, &dup) || dup.ID != id {
		t.Errorf("one's own torrent as a source: %v", err)
	}
}

// A task that switched to another source holds that torrent in the engine:
// it cannot be added, probed or switched to a second time.
func TestActiveSourceIsTaken(t *testing.T) {
	m := btManager(t)
	o := AddOptions{Owner: "bob", Admin: true, AutoRemove: "default"}
	first := testTorrent("https://a.example.com/announce", false, "")
	second := testTorrent("https://a.example.com/announce", false, "second")
	m.AddTorrent(first, o)
	a, b := infoHash(t, first), infoHash(t, second)
	o.ContentOf = a
	if _, err := m.AddTorrent(second, o); err != nil {
		t.Fatal(err)
	}
	o.ContentOf = ""
	// Standing by, the second is free: eve adds it, and the switch stays out
	eve := AddOptions{Owner: "eve", Admin: true, AutoRemove: "default"}
	if _, err := m.AddTorrent(second, eve); err != nil {
		t.Fatalf("a source standing by: %v", err)
	}
	m.switchSource(a, a, b)
	if m.activeSource(m.Live(a)) == b {
		t.Error("switched to a torrent that is another task")
	}
	m.mu.Lock()
	delete(m.live, b)
	m.live[a].EngineRef = b
	m.mu.Unlock()
	if _, err := m.AddTorrent(second, eve); !errors.Is(err, ErrOtherOwner) {
		t.Errorf("the active source of another task: %v", err)
	}
	if _, err := m.AddMagnet("magnet:?xt=urn:btih:"+b, eve); !errors.Is(err, ErrOtherOwner) {
		t.Errorf("its magnet: %v", err)
	}
	if _, _, err := m.ProbeMagnet("magnet:?xt=urn:btih:"+b, "eve", false, true); !errors.Is(err, ErrOtherOwner) {
		t.Errorf("its file list: %v", err)
	}
	var dup *DupError
	if _, err := m.AddMagnet("magnet:?xt=urn:btih:"+b, o); !errors.As(err, &dup) || dup.ID != a {
		t.Errorf("one's own: %v", err)
	}
}

// Asking for the file list of a task that still fetches it leaves the
// engine alone: ending such a probe would remove the task's torrent.
func TestProbeOfWaitingTask(t *testing.T) {
	m := testManager(t)
	e := &probeEngine{held: map[string]bool{}}
	m.Engines["libtorrent"] = e
	magnetTask(m, hashA, 1, StMetadata)
	m.mu.Lock()
	owner := m.live[hashA].Owner
	m.mu.Unlock()
	meta, id, err := m.ProbeMagnet("magnet:?xt=urn:btih:"+hashA, owner, false, true)
	if meta != nil || id != hashA || err != nil {
		t.Errorf("%v %q %v", meta, id, err)
	}
	if len(e.held) != 0 {
		t.Error("the engine was asked")
	}
}

// Ids that are no plain names never lead out of the package's folders.
func TestTaskPathsStayInside(t *testing.T) {
	m := testManager(t)
	for _, id := range []string{"", ".", "..", "../x", "a/b", "/x", strings.Repeat("../", 13) + "x"} {
		for _, p := range []string{m.torrentPath(id), m.probeDir(id)} {
			if !strings.HasPrefix(p, m.DataDir+"/") || !strings.Contains(p, "/.no-such-task/") {
				t.Errorf("%q: %s", id, p)
			}
		}
		if p := m.workDirFor(false, "/share/Public", "", id); p != "" {
			t.Errorf("%q: works in %s", id, p)
		}
		if m.ImportTask(ImportSpec{Hash: id, Owner: "bob", Kind: "http", Source: "http://a/b"}) == nil {
			t.Errorf("%q imported", id)
		}
	}
}

// A volume is the top of a file system outside every shared folder.
func TestIsVolume(t *testing.T) {
	root, err := mountRoot(t.TempDir())
	if err != nil {
		t.Skip("no file system of its own to test with")
	}
	old := shareList
	defer func() { shareList = old }()
	shareList = func() []qts.Share { return []qts.Share{{Name: "a", Path: filepath.Join(root, "a")}} }
	if !IsVolume(root) || IsVolume(filepath.Join(root, "a")) || IsVolume(t.TempDir()) || IsVolume("/") {
		t.Error("IsVolume")
	}
	shareList = func() []qts.Share { return []qts.Share{{Name: "usb", Path: root}} }
	if IsVolume(root) {
		t.Error("a shared folder taken for a volume")
	}
}
