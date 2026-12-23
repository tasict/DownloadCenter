package torrent

import (
	"strings"
	"testing"
)

func TestParseMultiFile(t *testing.T) {
	info := "d5:filesld6:lengthi10e4:pathl1:a5:x.binee" +
		"d4:attr1:p6:lengthi6e4:pathl4:.pad1:0eed6:lengthi20e4:pathl5:y.txteee" +
		"4:name4:demo12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae"
	b := []byte("d8:announce14:udp://t.org:1213:announce-listll14:udp://t.org:12el11:http://t2/aee7:comment2:hi4:info" + info + "e")
	m, err := Parse(b)
	if err != nil {
		t.Fatal(err)
	}
	if m.Name != "demo" || !m.IsFolder || len(m.Files) != 3 || m.Size != 30 {
		t.Fatalf("got %+v", m)
	}
	if !m.Files[1].Pad || m.Files[2].Index != 2 || m.Files[0].Path != "demo/a/x.bin" {
		t.Errorf("files %+v", m.Files)
	}
	if len(m.Trackers) != 2 || m.Comment != "hi" || len(m.InfoHash) != 40 {
		t.Errorf("meta %+v", m)
	}
	if _, err := Parse([]byte("d4:infoi1ee")); err == nil {
		t.Error("invalid torrent accepted")
	}
}

func TestParseMagnet(t *testing.T) {
	m, err := ParseMagnet("magnet:?xt=urn:btih:08ADA5A7A6183AAE1E09D831DF6748D566095A10&dn=Sintel&tr=udp%3A%2F%2Fa%3A1")
	if err != nil || m.InfoHash != "08ada5a7a6183aae1e09d831df6748d566095a10" || m.Name != "Sintel" || len(m.Trackers) != 1 {
		t.Fatalf("got %+v %v", m, err)
	}
	b32, err := ParseMagnet("magnet:?xt=urn:btih:BCW2LJ5GDA5K4HQJ3AY56Z2I2VTAJVAQ")
	if err != nil || len(b32.InfoHash) != 40 {
		t.Fatalf("base32: %+v %v", b32, err)
	}
	if _, err := ParseMagnet("magnet:?dn=x"); err == nil {
		t.Error("magnet without hash accepted")
	}
	if !strings.HasPrefix(MagnetURI("ab", "n", []string{"t"}), "magnet:?xt=urn:btih:ab&") {
		t.Error("MagnetURI")
	}
}

// Whatever a link says, its info hash is 40 hex digits: it names files,
// folders and tasks.
func TestMagnetHashIsHex(t *testing.T) {
	a, zero := strings.Repeat("a", 40), strings.Repeat("0", 24)
	up := "../../elsewhere"
	for _, link := range []string{
		"magnet:?xt=urn:btmh:1220" + up + strings.Repeat("/", 40-len(up)) + zero,
		"magnet:?x%74=urn:btmh:1220" + up + strings.Repeat("/", 40-len(up)) + zero + "&xt.1=urn:btih:" + a,
		"magnet:?xt=urn:btmh:1220" + strings.Repeat("g", 64),
		"magnet:?xt=urn:btmh:1220" + strings.Repeat("a", 63) + "%00",
		"magnet:?xt=urn:btih:" + strings.Repeat("g", 40),
		"magnet:?xt=urn:btih:" + strings.Repeat(".", 40),
		"magnet:?xt=urn:btih:" + strings.Repeat("%2F", 40),
	} {
		if m, err := ParseMagnet(link); err == nil {
			t.Errorf("%s: accepted as %q", link, m.InfoHash)
		}
	}
}

// The link an engine gets says what was read, all of it, and nothing else.
func TestMagnetLink(t *testing.T) {
	v1, v2 := strings.Repeat("ab", 20), strings.Repeat("cd", 32)
	m, err := ParseMagnet("magnet:?x%74=urn:btih:" + strings.ToUpper(v1) + "&xt=urn:btmh:1220" + v2 +
		"&xt.1=urn:btih:" + strings.Repeat("e", 40) + "&XT=urn:btih:" + strings.Repeat("f", 40) +
		"&dn=A%20%26%20B&tr=udp%3A%2F%2Fa%3A1&tr.10=udp%3A%2F%2Fc%3A1&tr.2=udp%3A%2F%2Fb%3A1&ws=http%3A%2F%2Fw%2Ff&x.pe=192.0.2.1%3A6000&so=0,2-4")
	if err != nil || m.InfoHash != v1 {
		t.Fatalf("got %+v %v", m, err)
	}
	link := m.Link()
	if strings.Contains(link, "eeee") || strings.Contains(link, "ffff") || strings.Count(link, "xt=") != 2 {
		t.Errorf("link %s", link)
	}
	n, err := ParseMagnet(link)
	if err != nil {
		t.Fatal(err)
	}
	if n.V1 != v1 || n.V2 != v2 || n.Name != "A & B" || strings.Join(n.Trackers, " ") != "udp://a:1 udp://b:1 udp://c:1" ||
		strings.Join(n.WebSeeds, " ") != "http://w/f" || strings.Join(n.Peers, " ") != "192.0.2.1:6000" || n.Only != "0,2-4" {
		t.Errorf("lost on the way: %s\n%+v", link, n)
	}
	// Only a v2 hash: whole in the link, cut in the id
	if m, err = ParseMagnet("magnet:?xt=urn:btmh:1220" + v2); err != nil || m.InfoHash != v2[:40] || m.Link() != "magnet:?xt=urn:btmh:1220"+v2 {
		t.Errorf("v2: %+v %v", m, err)
	}
}

func TestParseStrict(t *testing.T) {
	info := "d6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:" + strings.Repeat("x", 20) + "e"
	if _, err := Parse([]byte("d4:info" + info + "e")); err != nil {
		t.Fatal(err)
	}
	if _, err := Parse([]byte("d4:info" + info + "4:info" + strings.Replace(info, "1:a", "1:b", 1) + "e")); err == nil {
		t.Error("two info dictionaries accepted")
	}
	// A length whose sum with the position overflows
	for _, n := range []string{"9223372036854775807", "2147483647", "9223372036854775790"} {
		if _, err := Parse([]byte("d4:info" + n + ":x")); err == nil {
			t.Errorf("length %s accepted", n)
		}
	}
}
