package main

import (
	"log"
	"path/filepath"
	"strings"

	"downloadcenter/internal/analytics"
	"downloadcenter/internal/api"
	"downloadcenter/internal/auth"
	"downloadcenter/internal/core"
	"downloadcenter/internal/diag"
	"downloadcenter/internal/engine/lt"
	"downloadcenter/internal/hosters"
	"downloadcenter/internal/importer"
	"downloadcenter/internal/notify"
	"downloadcenter/internal/search"
	"downloadcenter/internal/update"
)

var stoppers []func()

// startOptional starts engines that are present in this build: the
// libtorrent sidecar when bin/dc-bt exists.
func startOptional(m *core.Manager, root, data string) {
	bin := filepath.Join(root, "bin", "dc-bt")
	if !lt.Available(bin) {
		return
	}
	e := lt.New(bin, data)
	if e == nil {
		return
	}
	if err := e.ApplyGlobal(m.GlobalFor("libtorrent")); err != nil && !strings.Contains(err.Error(), "restart required") {
		log.Printf("libtorrent: %v", err)
	}
	if err := e.Start(); err != nil {
		log.Printf("libtorrent: %v (will retry)", err)
	}
	m.Engines["libtorrent"] = e
}

// registerExtensions wires the optional packages into the server.
func registerExtensions(srv *api.Server, m *core.Manager, au *auth.Service, root, data string) {
	hs := hosters.New(m)
	m.Hosters = hs
	api.Verifier = hs
	importer.Register(srv, m, au)
	stoppers = append(stoppers, notify.Register(srv, m, au, data))
	stoppers = append(stoppers, update.Register(srv, m, root, data))
	diag.Register(srv, m, root, data)
	stoppers = append(stoppers, search.Register(srv, m, root, data))
	analytics.SearchCounts = search.Counts
	stoppers = append(stoppers, analytics.Register(srv, m, root, data))
}

func stopExtensions() {
	for i := len(stoppers) - 1; i >= 0; i-- {
		stoppers[i]()
	}
}
