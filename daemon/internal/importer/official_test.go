package importer

import (
	"database/sql"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"downloadcenter/internal/auth"
	"downloadcenter/internal/core"
	"downloadcenter/internal/store"
	"downloadcenter/internal/torrent"
)

// fakeShare makes <dir>/<name>/.torrent/ds.db for every name and points the
// importer there; "volume" is the only volume.
func fakeShare(t *testing.T, names ...string) string {
	t.Helper()
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	glob, vol, uid, max := VolumeGlob, isVolume, ownerUID, maxDBFile
	t.Cleanup(func() { VolumeGlob, isVolume, ownerUID, maxDBFile = glob, vol, uid, max })
	VolumeGlob = filepath.Join(dir, "*", ".torrent", "ds.db")
	isVolume = func(p string) bool { return filepath.Base(p) == "volume" }
	ownerUID = uint32(os.Getuid())
	for _, n := range names {
		d := filepath.Join(dir, n, ".torrent")
		if err := os.MkdirAll(d, 0755); err != nil {
			t.Fatal(err)
		}
		os.Chmod(d, 0755)
		db, err := sql.Open("sqlite", filepath.Join(d, "ds.db"))
		if err != nil {
			t.Fatal(err)
		}
		for _, q := range []string{
			`CREATE TABLE Task (hash TEXT, type INT, source TEXT, size REAL, state INT, start_time INT, finish_time INT, total_files INT)`,
			`CREATE TABLE UserTask (task_hash TEXT, uid INT, create_time INT, temp TEXT, move TEXT, caller TEXT)`,
			`CREATE TABLE UserInfo (uid INT, username TEXT)`,
			`CREATE TABLE TaskFile (hash TEXT, no INT, priority INT)`,
			`CREATE TABLE UserAccount (uid INT, host TEXT, huser TEXT, hpass TEXT, enable INT)`,
			`INSERT INTO Task VALUES ('` + strings.Repeat("A", 40) + `', 0, 'a.torrent', 1, 2, 0, 0, 1)`,
			`INSERT INTO Task VALUES ('../../x', 0, 'b.torrent', 1, 2, 0, 0, 1)`,
			`INSERT INTO Task VALUES ('*', 2, 'http://example.com/f', 1, 2, 0, 0, 1)`,
		} {
			if _, err := db.Exec(q); err != nil {
				t.Fatal(err)
			}
		}
		db.Close()
		os.Chmod(filepath.Join(d, "ds.db"), 0644)
	}
	return dir
}

func testImporter(t *testing.T) *Importer {
	t.Helper()
	dir := t.TempDir()
	db, err := store.Open(filepath.Join(dir, "dc.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	return New(core.New(db, dir), auth.New(db), dir)
}

// Only the top of a volume holds the official data, never a shared folder,
// though both are found under /share.
func TestOnlyVolumesAreRead(t *testing.T) {
	dir := fakeShare(t, "volume", "Public")
	os.Symlink(filepath.Join(dir, "volume"), filepath.Join(dir, "again"))
	got := volumes()
	if len(got) != 1 || got[0] != filepath.Join(dir, "volume") {
		t.Fatalf("volumes %v", got)
	}
	vols, warns := testImporter(t).readAll()
	if len(vols) != 1 || len(warns) != 0 || vols[0].Tasks != 3 || vols[0].Path != filepath.Join(dir, "volume") {
		t.Fatalf("%+v %v", vols, warns)
	}
	// An id that is no hash is not used
	for _, tk := range vols[0].tasks {
		if want := map[string]string{"a.torrent": strings.Repeat("a", 40)}[tk.Source]; tk.Hash != want {
			t.Errorf("%s: id %q", tk.Source, tk.Hash)
		}
	}
	// A temporary folder of an unknown task is not guessed
	os.MkdirAll(filepath.Join(dir, "Public", core.OfficialTempName, "bob", "f.x"), 0755)
	if p := officialTempFolder(filepath.Join(dir, "Public"), ""); p != "" {
		t.Errorf("temporary folder %s", p)
	}
}

// Data that others can change is not the official package's.
func TestOfficialDataIsRoots(t *testing.T) {
	for name, change := range map[string]func(d string){
		"folder writable": func(d string) { os.Chmod(d, 0777) },
		"file writable":   func(d string) { os.Chmod(filepath.Join(d, "ds.db"), 0666) },
		"other owner":     func(d string) { ownerUID++ },
		"too large":       func(d string) { maxDBFile = 100 },
		"link": func(d string) {
			os.Rename(filepath.Join(d, "ds.db"), filepath.Join(d, "real"))
			os.Symlink("real", filepath.Join(d, "ds.db"))
		},
		"linked folder": func(d string) {
			os.Rename(d, d+"2")
			os.Symlink(".torrent2", d)
		},
	} {
		t.Run(name, func(t *testing.T) {
			dir := fakeShare(t, "volume")
			change(filepath.Join(dir, "volume", ".torrent"))
			vols, warns := testImporter(t).readAll()
			if len(vols) != 0 || len(warns) != 1 {
				t.Errorf("read: %v %v", vols, warns)
			}
		})
	}
}

// A saved .torrent counts only when it is the torrent the task names.
func TestOfficialTorrent(t *testing.T) {
	dir := fakeShare(t, "volume")
	vol := filepath.Join(dir, "volume")
	b := []byte("d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:" + strings.Repeat("x", 20) + "ee")
	meta, err := torrent.Parse(b)
	if err != nil {
		t.Fatal(err)
	}
	other := strings.Repeat("b", 40)
	for _, n := range []string{meta.InfoHash + ".torrent", meta.InfoHash + ".fastresume", other + ".torrent"} {
		if err := os.WriteFile(filepath.Join(vol, ".torrent", n), b, 0644); err != nil {
			t.Fatal(err)
		}
	}
	if got, resume := officialTorrent(vol, meta.InfoHash); string(got) != string(b) || !strings.HasSuffix(resume, meta.InfoHash+".fastresume") {
		t.Errorf("%q %q", got, resume)
	}
	if got, resume := officialTorrent(vol, other); got != nil || resume != "" {
		t.Error("another torrent's file was taken")
	}
	if got, _ := officialTorrent(vol, strings.Repeat("c", 40)); got != nil {
		t.Error("a file that is not there")
	}
}
