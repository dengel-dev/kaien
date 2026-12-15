package main

import (
	"crypto/tls"
	"crypto/x509"
	"encoding/pem"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func TestRanksAndLongTails(t *testing.T) {
	var a, b histogram
	if got := a.summary(); len(got) != 1 || got["n"] != 0 {
		t.Fatal(got)
	}
	for i := 0; i < 99; i++ {
		a.add(i)
	}
	b.add(2500001)
	a.merge(&b)
	got := a.summary()
	if got["n"] != 100 || got["p50"] != 49 || got["p95"] != 94 || got["p99"] != 98 || got["max"] != 2500001 {
		t.Fatal(got)
	}
}

func TestCounterDelta(t *testing.T) {
	row := func(name string, v int) string {
		return fmt.Sprintf("%s: %d 2 0 1 0 0 0 0 %d 3 0 0 0 0 0 0\n", name, v, v*2)
	}
	a := interfaces(row("lo", 998) + row("vlan0", 1) + row("eth0", 4))
	b := interfaces(row("lo", 1) + row("vlan0", 2) + row("eth0", 6))
	d := networkDelta(a, b)
	if d["rx_bytes"] != 3 || d["tx_bytes"] != 6 {
		t.Fatal(d)
	}
	if networkDelta(b, a) != nil || networkDelta(a, interfaces(row("eth0", 3))) != nil || networkDelta(nil, nil) != nil {
		t.Fatal("counter reset or missing interface treated as zero traffic")
	}
}

func TestSlotMissAccounting(t *testing.T) {
	var s scheduler
	s.miss(3*time.Millisecond, 48000, workers)
	s.miss(10*time.Microsecond, 48000, 1)
	if s.missed != 2 || s.late != 1 || s.span != 1 || s.full != 1 || s.missWake.summary()["max"] != 3000 || s.missBusy.summary()["n"] != 2 {
		t.Fatal("bad miss diagnostics")
	}
}

func TestExactChecks(t *testing.T) {
	bodies := [][]byte{[]byte("abc"), []byte("abd"), []byte("abe")}
	for _, tc := range []struct {
		code        int
		proto, body string
		ok          bool
	}{
		{200, "HTTP/1.1", "abc", true}, {200, "HTTP/1.1", "abd", true}, {200, "HTTP/1.1", "abe", true},
		{200, "HTTP/1.1", "ab", false}, {200, "HTTP/1.1", "abce", false}, {200, "HTTP/1.1", "abg", false},
		{200, "HTTP/2.0", "abc", false}, {301, "HTTP/1.1", "abc", false},
	} {
		resp := &http.Response{StatusCode: tc.code, Proto: tc.proto, Body: io.NopCloser(strings.NewReader(tc.body))}
		if valid(resp, bodies) != tc.ok {
			t.Fatal(tc)
		}
	}
}

func TestTLSWindow(t *testing.T) {
	// Use a generated loopback certificate with the same verification as the fixture.
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.TLS == nil || r.TLS.Version != tls.VersionTLS13 || r.Proto != "HTTP/1.1" {
			t.Error("wrong protocol")
		}
		time.Sleep(time.Millisecond)
		fmt.Fprint(w, "expected")
	}))
	defer server.Close()
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: server.Certificate().Raw})) {
		t.Fatal("bad test certificate")
	}
	host, port, err := net.SplitHostPort(server.Listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	client := makeClient(net.ParseIP(host), port, roots)
	defer client.CloseIdleConnections()
	client.Transport.(*http.Transport).TLSClientConfig.ServerName = host
	o := run(client, "https://app.test/", [][]byte{[]byte("expected")}, 50, 1)
	if o["valid"] != 50 || o["missed"] != 0 || o["errors"] != 0 || o["p95_us"].(int) < 1000 {
		t.Fatal(o)
	}
	d := o["diagnostics"].(map[string]any)
	for k, n := range map[string]int{"request_us": 50, "ttfb_us": 1, "wire_us": 1, "queue_us": 50, "wake_us": 50} {
		if d[k].(map[string]int)["n"] != n {
			t.Errorf("%s unexpected count %v", k, d[k])
		}
	}
}

func TestSlowInvalidServer(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(80 * time.Millisecond)
		fmt.Fprint(w, "wrong")
	}))
	defer server.Close()
	client := server.Client()
	defer client.CloseIdleConnections()
	o := run(client, server.URL, [][]byte{[]byte("right")}, 6000, 1)
	d := o["diagnostics"].(map[string]any)
	if o["missed"].(int) == 0 || o["valid"] != 0 || o["errors"] != 6000 || o["p95_us"] != nil ||
		d["attempted"].(int)+o["missed"].(int) != 6000 || d["invalid_responses"] != d["attempted"] {
		t.Fatal(o)
	}
}

func TestTransportFailureSeparatedFromUnsentSlots(t *testing.T) {
	// A non-HTTP scheme fails before dialing a socket.
	out := run(&http.Client{}, "invalid://fixture/", [][]byte{[]byte("body")}, 10, 1)
	d := out["diagnostics"].(map[string]any)
	if d["transport_errors"] != 10 || d["invalid_responses"] != 0 || out["errors"] != 10 || out["missed"] != 0 {
		t.Fatal(out)
	}
}

func TestWindowLimits(t *testing.T) {
	for _, tc := range [][2]int{{0, 1}, {1, 0}, {160001, 1}, {1, 301}} {
		func() {
			defer func() {
				if recover() != "invalid window" {
					t.Fatal(tc)
				}
			}()
			run(nil, "", nil, tc[0], tc[1])
		}()
	}
}
