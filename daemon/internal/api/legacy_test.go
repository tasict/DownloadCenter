package api

import (
	"bytes"
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"downloadcenter/internal/auth"
	"downloadcenter/internal/core"
	"downloadcenter/internal/store"
)

// The Download Station API is gone: its paths answer 404 for GET and POST
// and never fall through to the app shell, which other unknown paths get.
func TestDownloadStationPathsGone(t *testing.T) {
	s := fixServer(t)
	const shell = "<!-- app shell -->"
	if err := os.WriteFile(filepath.Join(s.WebDir, "index.html"), []byte(shell), 0644); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct{ method, path string }{
		{"GET", "/DownloadCenter/downloadstation/V4/Task/Query"},
		{"POST", "/DownloadCenter/downloadstation/V4/Misc/Login"},
		{"GET", "/DownloadCenter/downloadstation/"},
		{"GET", "/DownloadCenter/downloadstation"},
		{"POST", "/DownloadCenter/downloadstation/V4/Task/AddUrl"},
	} {
		rec := httptest.NewRecorder()
		s.ServeHTTP(rec, httptest.NewRequest(c.method, c.path, strings.NewReader("user=admin&pass=x")))
		if rec.Code != 404 || strings.Contains(rec.Body.String(), shell) {
			t.Errorf("%s %s: %d %q", c.method, c.path, rec.Code, rec.Body.String())
		}
	}
	rec := httptest.NewRecorder()
	s.ServeHTTP(rec, httptest.NewRequest("GET", "/DownloadCenter/", nil))
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), shell) {
		t.Errorf("app shell: %d %q", rec.Code, rec.Body.String())
	}
}

// settings.v4_takeover stays in the API, always false: a value stored by
// 1.4.5 is not reported, and one sent back with PUT is neither an error nor
// stored.
func TestSettingsV4TakeoverGone(t *testing.T) {
	dir := t.TempDir()
	db, err := store.Open(filepath.Join(dir, "dc.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	db.PutJSON("config", map[string]any{"v4_takeover": true, "disk_low_mb": 3})
	s := New(core.New(db, dir), auth.New(db), dir, "test")
	admin := &auth.Principal{User: "admin", Admin: true, Via: "session", AllTasks: true}
	get := func() map[string]any {
		rec := httptest.NewRecorder()
		s.getSettings(rec, httptest.NewRequest("GET", "/x", nil), admin)
		var out struct {
			Settings map[string]any `json:"settings"`
		}
		json.Unmarshal(rec.Body.Bytes(), &out)
		return out.Settings
	}
	view := get()
	if v, ok := view["v4_takeover"]; !ok || v != false {
		t.Fatalf("v4_takeover %v (present %v)", v, ok)
	}
	// PUT needs a temporary location that is a real, writable shared folder
	tmp, _ := view["temp_dir"].(string)
	if real, err := s.M.ResolvePath(admin.User, tmp); err != nil || !core.Choosable(real) {
		t.Skipf("no usable shared folder here (%q): PUT not tested", tmp)
	}
	view["v4_takeover"] = true
	view["disk_low_mb"] = 7
	body, _ := json.Marshal(view)
	rec := httptest.NewRecorder()
	s.putSettings(rec, httptest.NewRequest("PUT", "/x", bytes.NewReader(body)), admin)
	if rec.Code != 200 {
		t.Fatalf("PUT: %d %s", rec.Code, rec.Body.String())
	}
	after := get()
	if after["v4_takeover"] != false || after["disk_low_mb"] != float64(7) {
		t.Errorf("after PUT: v4_takeover %v, disk_low_mb %v", after["v4_takeover"], after["disk_low_mb"])
	}
	var raw map[string]any
	db.GetJSON("config", &raw)
	if _, ok := raw["v4_takeover"]; ok {
		t.Errorf("v4_takeover stored: %v", raw)
	}
}
