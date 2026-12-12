package main

import (
	"os"
	"path/filepath"
	"testing"

	"downloadcenter/internal/store"
)

// legacySetup makes a package root with the v4web folder versions up to
// 1.4.5 created, and points QdownloadLink into a temporary cgi-bin.
func legacySetup(t *testing.T) (root, link string) {
	t.Helper()
	dir := t.TempDir()
	root = filepath.Join(dir, "DownloadCenter")
	web := filepath.Join(root, "v4web")
	if err := os.MkdirAll(web, 0755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"ds.cgi", "dsReq.cgi", "qdownloadindex.cgi"} {
		if err := os.Symlink("../bin/dcd", filepath.Join(web, name)); err != nil {
			t.Fatal(err)
		}
	}
	cgi := filepath.Join(dir, "cgi-bin")
	if err := os.MkdirAll(cgi, 0755); err != nil {
		t.Fatal(err)
	}
	old := QdownloadLink
	QdownloadLink = filepath.Join(cgi, "Qdownload")
	t.Cleanup(func() { QdownloadLink = old })
	return root, QdownloadLink
}

func gone(t *testing.T, p string) {
	t.Helper()
	if _, err := os.Lstat(p); !os.IsNotExist(err) {
		t.Errorf("%s still exists (%v)", p, err)
	}
}

func TestDropV4TakeoverOurs(t *testing.T) {
	root, link := legacySetup(t)
	if err := os.Symlink(filepath.Join(root, "v4web"), link); err != nil {
		t.Fatal(err)
	}
	if !dropV4Takeover(root) {
		t.Error("removing our link was not reported")
	}
	gone(t, link)
	gone(t, filepath.Join(root, "v4web"))
	// The package itself stays
	if _, err := os.Stat(root); err != nil {
		t.Fatal(err)
	}
	// Running again is harmless and removes nothing
	if dropV4Takeover(root) {
		t.Error("a second run reported a removal")
	}
}

func TestDropV4TakeoverOtherLink(t *testing.T) {
	root, link := legacySetup(t)
	official := filepath.Join(filepath.Dir(link), "official")
	os.MkdirAll(official, 0755)
	if err := os.Symlink(official, link); err != nil {
		t.Fatal(err)
	}
	if dropV4Takeover(root) {
		t.Error("the official link was reported as removed")
	}
	if got, err := os.Readlink(link); err != nil || got != official {
		t.Fatalf("link changed: %q %v", got, err)
	}
	gone(t, filepath.Join(root, "v4web"))
}

func TestDropV4TakeoverRealFolder(t *testing.T) {
	root, link := legacySetup(t)
	if err := os.MkdirAll(link, 0755); err != nil {
		t.Fatal(err)
	}
	keep := filepath.Join(link, "ds.cgi")
	os.WriteFile(keep, []byte("x"), 0644)
	dropV4Takeover(root)
	if _, err := os.Stat(keep); err != nil {
		t.Fatalf("real folder touched: %v", err)
	}
	gone(t, filepath.Join(root, "v4web"))
}

func TestDropV4TakeoverNothing(t *testing.T) {
	root, link := legacySetup(t)
	os.RemoveAll(filepath.Join(root, "v4web"))
	dropV4Takeover(root)
	gone(t, link)
	gone(t, filepath.Join(root, "v4web"))
}

// A v4web that is a link: only the link goes, never what it points at.
func TestDropV4TakeoverWebLink(t *testing.T) {
	root, _ := legacySetup(t)
	web := filepath.Join(root, "v4web")
	os.RemoveAll(web)
	elsewhere := filepath.Join(filepath.Dir(root), "elsewhere")
	os.MkdirAll(elsewhere, 0755)
	keep := filepath.Join(elsewhere, "file")
	os.WriteFile(keep, []byte("x"), 0644)
	if err := os.Symlink(elsewhere, web); err != nil {
		t.Fatal(err)
	}
	dropV4Takeover(root)
	gone(t, web)
	if _, err := os.Stat(keep); err != nil {
		t.Fatalf("target of the link touched: %v", err)
	}
}

// Settings saved by 1.4.5 with the takeover on, or the link just removed,
// are recorded once; a NAS that never served the apps records nothing.
func TestNoteV4Removal(t *testing.T) {
	db, err := store.Open(filepath.Join(t.TempDir(), "dc.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if v4TakeoverWasOn(db) || noteV4Removal(db, false) {
		t.Fatal("an empty database reported the takeover")
	}
	db.PutJSON("config", map[string]any{"v4_takeover": false, "temp_dir": "/share/Download"})
	if v4TakeoverWasOn(db) || noteV4Removal(db, v4TakeoverWasOn(db)) {
		t.Fatal("takeover off was reported")
	}
	db.PutJSON("config", map[string]any{"v4_takeover": true})
	if !v4TakeoverWasOn(db) || !noteV4Removal(db, true) {
		t.Fatal("takeover on was not recorded")
	}
	first := db.Meta(v4RemovedMeta)
	// Later starts keep the first time, and the flag stays once the
	// settings are saved without the field
	db.PutJSON("config", map[string]any{})
	if !noteV4Removal(db, v4TakeoverWasOn(db)) || db.Meta(v4RemovedMeta) != first {
		t.Fatal("the record changed or went")
	}
}
