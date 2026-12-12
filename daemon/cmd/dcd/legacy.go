package main

import (
	"log"
	"os"
	"path/filepath"
	"strconv"
	"time"

	"downloadcenter/internal/store"
)

// QdownloadLink is the firmware path its /downloadstation alias points at.
// Versions up to 1.4.5 could point it at <root>/v4web to serve the Download
// Station API (a variable so that tests never touch the real one).
var QdownloadLink = "/home/httpd/cgi-bin/Qdownload"

// dropV4Takeover gives /downloadstation back after an update from a version
// that had taken it over, and reports whether it removed the link. The
// Qdownload link goes only when it points at this package's v4web folder:
// a link elsewhere (such as the official package's) or a real folder stays.
// The v4web folder, which only held links to dcd, goes in any case. Errors
// are logged and start-up goes on.
func dropV4Takeover(root string) (removed bool) {
	web := filepath.Join(root, "v4web")
	if fi, err := os.Lstat(QdownloadLink); err == nil && fi.Mode()&os.ModeSymlink != 0 {
		if t, err := os.Readlink(QdownloadLink); err == nil && filepath.Clean(t) == filepath.Clean(web) {
			if err := os.Remove(QdownloadLink); err != nil {
				log.Printf("could not remove %s: %v", QdownloadLink, err)
			} else {
				log.Printf("removed %s: the Download Station API is no longer served", QdownloadLink)
				removed = true
			}
		}
	}
	fi, err := os.Lstat(web)
	if err != nil {
		return removed
	}
	if fi.IsDir() {
		err = os.RemoveAll(web)
	} else {
		// A link: only the link itself
		err = os.Remove(web)
	}
	if err != nil {
		log.Printf("could not remove %s: %v", web, err)
	}
	return removed
}

// v4RemovedMeta records when Download Station's apps lost their connection
// on this NAS (an update from a version that served them); administrators
// are told once in the UI.
const v4RemovedMeta = "v4_removed"

// v4TakeoverWasOn reports settings saved by 1.4.5 or earlier with the
// takeover on. The field is no longer part of the settings and the next
// save drops it, so it is read at start, before the settings load.
func v4TakeoverWasOn(db *store.DB) bool {
	var raw struct {
		V4Takeover bool `json:"v4_takeover"`
	}
	db.GetJSON("config", &raw)
	return raw.V4Takeover
}

// noteV4Removal records once that Download Station's apps were cut off
// (used: the takeover was on, or its link was just removed) and reports
// whether that ever happened here.
func noteV4Removal(db *store.DB, used bool) bool {
	if used && db.Meta(v4RemovedMeta) == "" {
		db.SetMeta(v4RemovedMeta, strconv.FormatInt(time.Now().Unix(), 10))
	}
	return db.Meta(v4RemovedMeta) != ""
}
