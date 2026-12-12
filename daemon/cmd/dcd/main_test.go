package main

import (
	"bytes"
	"strings"
	"testing"

	"downloadcenter/internal/phpbox"
)

// A web request (ds.cgi, or a CGI environment) is always handled as one,
// even when the query string turns into the sandbox helper's argument.
func TestStartMode(t *testing.T) {
	env := func(kv map[string]string) func(string) string {
		return func(k string) string { return kv[k] }
	}
	cgi := map[string]string{"GATEWAY_INTERFACE": "CGI/1.1", "REQUEST_METHOD": "GET"}
	for _, c := range []struct {
		args []string
		env  map[string]string
		want string
	}{
		{[]string{"/x/v4web/ds.cgi", phpbox.HelperArg}, cgi, "cgi"},
		{[]string{"/x/bin/dcd", phpbox.HelperArg}, cgi, "cgi"},
		{[]string{"/x/bin/dcd", phpbox.HelperArg}, map[string]string{"REQUEST_METHOD": "GET"}, ""},
		{[]string{"/x/bin/dcd", phpbox.HelperArg}, nil, "helper"},
		{[]string{"/x/bin/dcd", "serve"}, nil, ""},
		{[]string{"/x/v4web/ds.cgi"}, nil, "cgi"},
		// ds.cgi?serve: Apache passes a query without "=" as arguments
		{[]string{"/x/v4web/ds.cgi", "serve"}, cgi, "cgi"},
	} {
		if got := startMode(c.args, env(c.env)); got != c.want {
			t.Errorf("%v %v: %q, want %q", c.args, c.env, got, c.want)
		}
	}
}

// A CGI request gets a bare 404 and nothing else: no V4 answer, no page.
func TestRefuseCGI(t *testing.T) {
	var b bytes.Buffer
	refuseCGI(&b)
	out := b.String()
	if !strings.HasPrefix(out, "Status: 404 ") || !strings.HasSuffix(out, "\r\n\r\n") {
		t.Fatalf("answer %q", out)
	}
	if strings.Contains(out, "{") {
		t.Fatalf("answer has a body: %q", out)
	}
}
