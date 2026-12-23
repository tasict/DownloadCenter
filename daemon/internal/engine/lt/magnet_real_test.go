package lt

import (
	"bytes"
	"crypto/sha1"
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"downloadcenter/internal/engine"
	"downloadcenter/internal/torrent"
)

// What dcd and dc-bt read out of one link must be the same torrent.
func TestRealMagnetIdentity(t *testing.T) {
	bin := dcbtBin(t)
	dir, err := os.MkdirTemp("", "bt")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	e := newEngine(bin, dir)
	e.ApplyGlobal(engine.Global{PortFrom: 26891, PortTo: 26899})
	if err := e.Start(); err != nil {
		t.Fatal(err)
	}
	defer e.Stop()
	a, b := strings.Repeat("a", 40), strings.Repeat("b", 40)
	path := "../victim" + strings.Repeat("/", 31) + strings.Repeat("0", 24)
	for name, link := range map[string]string{
		"path":  "magnet:?x%74=urn:btmh:1220" + path + "&xt.1=urn:btih:" + a,
		"other": "magnet:?x%74=urn:btih:" + b + "&xt.1=urn:btih:" + a,
	} {
		ours := "(refused)"
		if mg, err := torrent.ParseMagnet(link); err == nil {
			ours = mg.InfoHash
		}
		ref, err := e.Add("", engine.AddRequest{Magnet: link, Dir: filepath.Join(dir, "probe"), MetadataOnly: true, SeedTime: -1})
		t.Logf("%s: dcd reads %q, dc-bt %q, err %v", name, ours, ref, err)
		if err == nil && ours != ref {
			t.Errorf("%s: dcd and dc-bt disagree", name)
		}
		if err == nil {
			e.Remove(ref)
		}
	}
	// Ordinary links still work, whichever hashes they name
	v2 := strings.Repeat("cd", 32)
	for link, want := range map[string]string{
		"magnet:?xt=urn:btih:" + strings.ToUpper(a) + "&dn=A%20B&ws=http%3A%2F%2F192.0.2.1%2Ff": a,
		"magnet:?xt=urn:btih:" + b + "&xt=urn:btmh:1220" + v2:                                   b,
		"magnet:?xt=urn:btmh:1220" + v2:                                                         v2[:40],
	} {
		ref, err := e.Add("", engine.AddRequest{Magnet: link, Dir: filepath.Join(dir, "probe"), MetadataOnly: true, SeedTime: -1})
		if err != nil || ref != want {
			t.Errorf("%s: %q %v", link, ref, err)
		}
		e.Remove(ref)
	}
}

// The same for .torrent files of every kind: v1, v2 and both in one.
func TestRealTorrentIdentity(t *testing.T) {
	bin := dcbtBin(t)
	dir, err := os.MkdirTemp("", "bt")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	e := newEngine(bin, dir)
	e.ApplyGlobal(engine.Global{PortFrom: 26891, PortTo: 26899})
	if err := e.Start(); err != nil {
		t.Fatal(err)
	}
	defer e.Stop()
	data := bytes.Repeat([]byte("d"), 16384)
	h1, h2 := sha1.Sum(data), sha256.Sum256(data)
	v1 := func(name string) string {
		return fmt.Sprintf("6:lengthi16384e4:name%d:%s12:piece lengthi16384e6:pieces20:%s", len(name), name, h1[:])
	}
	tree := func(name string) string {
		return fmt.Sprintf("9:file treed%d:%sd0:d6:lengthi16384e11:pieces root32:%seee", len(name), name, h2[:])
	}
	for kind, info := range map[string]string{
		"v1": v1("one"),
		"v2": tree("two") + "12:meta versioni2e4:name3:two12:piece lengthi16384e",
		"hybrid": tree("both") + "6:lengthi16384e12:meta versioni2e4:name4:both12:piece lengthi16384e" +
			fmt.Sprintf("6:pieces20:%s", h1[:]),
	} {
		b := []byte("d4:infod" + info + "e12:piece layersdee")
		meta, err := torrent.Parse(b)
		if err != nil {
			t.Fatalf("%s: %v", kind, err)
		}
		ref, err := e.Add("", engine.AddRequest{Torrent: b, Dir: filepath.Join(dir, kind), Paused: true, SeedTime: -1})
		if err != nil || ref != meta.InfoHash {
			t.Errorf("%s: dcd reads %s, dc-bt %q, err %v", kind, meta.InfoHash, ref, err)
		}
		if (kind == "v2") != (meta.InfoHashV2 != "" && meta.InfoHash == meta.InfoHashV2[:40]) {
			t.Errorf("%s: id %s, v2 %s", kind, meta.InfoHash, meta.InfoHashV2)
		}
		e.Remove(ref)
	}
}
