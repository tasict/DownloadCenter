package main

import (
	"log"
	"os"
	"path/filepath"
)

// QdownloadLink is the firmware path its /downloadstation alias points at.
// Versions up to 1.4.5 could point it at <root>/v4web to serve the Download
// Station API (a variable so that tests never touch the real one).
var QdownloadLink = "/home/httpd/cgi-bin/Qdownload"

// dropV4Takeover gives /downloadstation back after an update from a version
// that had taken it over. The Qdownload link goes only when it points at
// this package's v4web folder: a link elsewhere (such as the official
// package's) or a real folder stays. The v4web folder, which only held
// links to dcd, goes in any case. Errors are logged and start-up goes on.
func dropV4Takeover(root string) {
	web := filepath.Join(root, "v4web")
	if fi, err := os.Lstat(QdownloadLink); err == nil && fi.Mode()&os.ModeSymlink != 0 {
		if t, err := os.Readlink(QdownloadLink); err == nil && filepath.Clean(t) == filepath.Clean(web) {
			if err := os.Remove(QdownloadLink); err != nil {
				log.Printf("could not remove %s: %v", QdownloadLink, err)
			} else {
				log.Printf("removed %s: the Download Station API is no longer served", QdownloadLink)
			}
		}
	}
	fi, err := os.Lstat(web)
	if err != nil {
		return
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
}
