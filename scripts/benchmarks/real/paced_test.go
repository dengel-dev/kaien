package main

import (
	"bufio"
	"bytes"
	"crypto/tls"
	"encoding/pem"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestBudget(t *testing.T) {
	now := time.Now()
	span := time.Second * workers / 48000
	jobs := make(chan time.Time, workers)
	var c counts
	for i := 0; i < workers; i++ {
		c.offer(jobs, now, 0, span)
	}
	c.offer(jobs, now, 0, span)
	c.offer(jobs, now, span, span)
	if len(jobs) != workers || c.queueMisses != 1 || c.lateMisses != 1 || c.maxWake != span {
		t.Fatal(c)
	}
	if c.dispatch(now.Add(span), <-jobs, span) || !c.dispatch(now.Add(span-1), <-jobs, span) ||
		c.lateMisses != 2 || c.attempted != 1 || c.late1ms != 1 || c.maxDispatch != span-1 {
		t.Fatal(c)
	}
}

func TestMissStages(t *testing.T) {
	now := time.Now()
	span := time.Second * workers / 48000
	jobs := make(chan time.Time, 1)
	var lane, worker counts
	lane.offer(jobs, now, span, span)
	lane.offer(jobs, now, 0, span)
	lane.offer(jobs, now, 0, span)
	worker.dispatch(now.Add(span), <-jobs, span)
	worker.dispatch(now.Add(time.Millisecond), now, span)
	worker.finish(3*time.Millisecond, span)
	worker.invalid++
	p := probe{}
	d := p.report([]counts{worker, lane}, 48000, 4, 1, 1)["paced"].(map[string]any)
	for key, want := range map[string]int{
		"enqueue_expired": 1, "dispatch_expired": 1, "queue_misses": 1,
		"late_misses": 2, "attempted": 1, "exchange_over_span": 1,
	} {
		if d[key] != want {
			t.Fatal(key, d)
		}
	}
	if d["exchange_ns"] != int64(3000000) || d["dispatch_wait_ns"] != int64(1000000) {
		t.Fatal(d)
	}
}

func TestLanes(t *testing.T) {
	start := time.Now().Add(-1 * time.Second)
	jobs := make(chan time.Time, workers)
	const rate = 48000
	for lane := 0; lane < lanes; lane++ {
		var c counts
		c.pace(jobs, start, lane, rate, 127, time.Hour)
		for slot := lane; slot < 127; slot += lanes {
			select {
			case due := <-jobs:
				if due.Sub(start) != time.Duration(slot)*time.Second/rate {
					t.Fatalf("slot %d shifted", slot)
				}
			default:
				t.Fatal("missing slot")
			}
		}
		if len(jobs) != 0 {
			t.Fatal("extra slots")
		}
	}
}

func TestReport(t *testing.T) {
	p := probe{}
	parts := []counts{
		{latency: map[int64]int{2: 50, 5: 45, 8: 4, 9: 1}, attempted: 100},
		{attempted: 2, transport: 1, invalid: 1},
		{queueMisses: 2, lateMisses: 1},
	}
	r := p.report(parts, 105, 105, 1, 1)
	if r["p50_us"] != int64(2) || r["p95_us"] != int64(5) || r["p99_us"] != int64(8) ||
		r["valid"] != 100 || r["errors"] != 5 || r["missed"] != 3 {
		t.Fatal(r)
	}
	r = p.report(parts[1:], 5, 5, 1, 1)
	if r["p95_us"] != nil || r["errors"] != 5 {
		t.Fatal(r)
	}
	defer func() {
		if recover() == nil {
			t.Fatal("unaccounted slot accepted")
		}
	}()
	p.report(parts, 105, 106, 1, 1)
}

func TestFraming(t *testing.T) {
	body := strings.Repeat("x", 1024)
	p := probe{body: []byte(body)}
	for _, tc := range []struct {
		label, proto, status, header, data string
		valid                              bool
	}{
		{"ok", "1.1", "200 OK", "Content-Length: 1024", body, true},
		{"chunked", "1.1", "200 OK", "Transfer-Encoding: chunked", "400\r\n" + body + "\r\n0\r\n\r\n", true},
		{"chunk truncated", "1.1", "200 OK", "Transfer-Encoding: chunked", "400\r\n" + body + "\r\n", false},
		{"truncated", "1.1", "200 OK", "Content-Length: 1025", body, false},
		{"oversize", "1.1", "200 OK", "Content-Length: 1025", body + "x", false},
		{"wrong body", "1.1", "200 OK", "Content-Length: 1024", body[:1023] + "y", false},
		{"wrong status", "1.1", "302 Found", "Content-Length: 1024", body, false},
		{"wrong protocol", "1.0", "200 OK", "Content-Length: 1024", body, false},
	} {
		t.Run(tc.label, func(t *testing.T) {
			a, b := net.Pipe()
			s := session{conn: a, reader: bufio.NewReader(a)}
			defer s.close()
			go func() {
				defer b.Close()
				buf := make([]byte, len(request))
				if _, err := io.ReadFull(b, buf); err != nil || !bytes.Equal(buf, request) {
					return
				}
				fmt.Fprintf(b, "HTTP/%s %s\r\n%s\r\n\r\n%s", tc.proto, tc.status, tc.header, tc.data)
			}()
			ok, err := s.exchange(&p, time.Now().Add(2*time.Second))
			if ok != tc.valid || err != nil {
				t.Fatalf("valid=%v, err=%v", ok, err)
			}
		})
	}
}

func fixture(t *testing.T) (*probe, *atomic.Int64) {
	t.Helper()
	body := bytes.Repeat([]byte{'x'}, 1024)
	count := new(atomic.Int64)
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Proto != "HTTP/1.1" || r.Host != "app.test" || r.URL.Path != "/" || r.Method != "GET" || r.TLS.Version != tls.VersionTLS13 {
			t.Error("unexpected request")
			w.WriteHeader(400)
			return
		}
		count.Add(1)
		w.Write(body)
	}))
	t.Cleanup(server.Close)
	ca := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: server.Certificate().Raw})
	for _, addr := range [][2]string{{"127.0.0.1", "443"}, {"::1", "18443"}, {"192.0.2.1", "443"}, {"10.0.0.1", "8020"}} {
		if _, err := newProbe(addr[0], addr[1], ca, body); err == nil {
			t.Fatal(addr)
		}
	}
	p, err := newProbe("127.0.0.1", "18443", ca, body)
	if err != nil {
		t.Fatal(err)
	}
	if p.config.ServerName != "app.test" || p.config.MinVersion != tls.VersionTLS13 || p.config.InsecureSkipVerify {
		t.Fatal("bad TLS configuration")
	}
	p.addr = server.Listener.Addr().String()
	t.Cleanup(p.close)
	return p, count
}

func TestTLS(t *testing.T) {
	p, count := fixture(t)
	s := &p.pool[0]
	if ok, err := s.exchange(p, time.Now().Add(2*time.Second)); ok || err == nil || count.Load() != 0 {
		t.Fatal("accepted wrong certificate")
	}
	p.config.ServerName = "127.0.0.1"
	if ok, err := s.exchange(p, time.Now().Add(2*time.Second)); !ok || err != nil {
		t.Fatal(ok, err)
	}
	first := s.conn
	if ok, err := s.exchange(p, time.Now().Add(2*time.Second)); !ok || err != nil || s.conn != first || count.Load() != 2 {
		t.Fatal("expected second request on same connection", ok, err)
	}
}

func TestWindow(t *testing.T) {
	p, count := fixture(t)
	p.config.ServerName = "127.0.0.1"
	r := p.run(256, 1)
	d := r["paced"].(map[string]any)
	if r["valid"] != 256 || r["errors"] != 0 || count.Load() != 256 || r["seconds"].(float64) < 1 || d["attempted"] != 256 || d["dials"].(int) > 128 {
		t.Fatal(r, count.Load())
	}
}

// Optional engineering smoke only. The client and server share a machine.
func TestLocalPacing(t *testing.T) {
	if os.Getenv("KAIEN_LOCAL_PACER_SMOKE") != "1" {
		t.Skip("opt in to loopback load")
	}
	defer runtime.GOMAXPROCS(runtime.GOMAXPROCS(12))
	p, count := fixture(t)
	p.config.ServerName = "127.0.0.1"
	for _, rate := range []int{4000, 48000, 48000} {
		r := p.run(rate, 6)
		t.Log(r)
		if int64(r["valid"].(int)) != count.Swap(0) {
			t.Fatal("mismatched server count")
		}
	}
}

func TestScheduledLatencyAndLateSlots(t *testing.T) {
	p, count := fixture(t)
	p.config.ServerName = "127.0.0.1"
	jobs := make(chan time.Time, 2)
	now := time.Now()
	jobs <- now.Add(-time.Second)
	jobs <- now.Add(-25 * time.Millisecond)
	close(jobs)
	c := counts{latency: make(map[int64]int)}
	p.pool[0].bins = make([]uint32, 20001)
	p.pool[0].serve(p, jobs, 500*time.Millisecond, &c)
	row := p.report([]counts{c}, 2, 2, 1, 1)
	if c.lateMisses != 1 || c.attempted != 1 || count.Load() != 1 || row["p95_us"].(int64) < 25000 {
		t.Fatal(row)
	}
}

func TestDeploymentCommand(t *testing.T) {
	p := probe{body: fixtureBody(1)}
	for _, line := range []string{"", "a 1", "1 1x", "0 1", "4000 2 1", "4000 2 2 1 3", "4000 3 2 1", "48000 2 1 2", "4000 2 1 0", "4000 2 0 1", "4000 2 1 4", "4000 2 2 2x", "4000 2 -1 2", "4000 2 01 2"} {
		if _, _, err := p.command(line); err == nil || p.allowed != nil {
			t.Errorf("accepted %q", line)
		}
	}
	for prev := 1; prev <= 3; prev++ {
		for next := 1; next <= 3; next++ {
			rate, secs, err := p.command(fmt.Sprintf("4000 2 %d %d", prev, next))
			if err != nil || rate != 4000 || secs != 2 || (prev == next && len(p.allowed) != 1) || (prev != next && len(p.allowed) != 2) {
				t.Fatal(prev, next, err, p.allowed)
			}
		}
	}
	if rate, secs, err := p.command("48000 300"); err != nil || rate != 48000 || secs != 300 || p.allowed != nil {
		t.Fatal("ordinary mode did not reset the allowlist")
	}
	p.body[500] = '1'
	if _, _, err := p.command("4000 2 1 2"); err == nil {
		t.Fatal("accepted incorrect fixture reference")
	}
}

func TestDeploymentWindows(t *testing.T) {
	// Loopback TLS server alternates revisions, a third revision, and a
	// correct marker with a corrupted payload. Test at low local rates.
	r1, r2, r3, corrupt := fixtureBody(1), fixtureBody(2), fixtureBody(3), fixtureBody(2)
	corrupt[999] = 'x'
	data := [][]byte{r1, r2, r3, corrupt}
	var requests atomic.Int64
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		i := requests.Add(1) - 1
		w.Write(data[i%4])
	}))
	defer server.Close()
	ca := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: server.Certificate().Raw})
	p, err := newProbe("127.0.0.1", "18443", ca, r1)
	if err != nil {
		t.Fatal(err)
	}
	defer p.close()
	p.config.ServerName = "127.0.0.1"
	p.addr = server.Listener.Addr().String()
	const h1 = "cc5915c05c13faa41db712a9750e7e7620672bfdb08c8ce03454a0dfd91de199"
	const h2 = "faae6cac7182ca4cbbc8a69383d8baff1f35afe8a0d9d6348eeafb36ef04c1bd"
	const h3 = "f0948d1a7faeec1959e6aea91dd357179a0f6c57a6a4333e2a8704d2f3615665"
	for _, tc := range []struct {
		line  string
		valid int
		refs  map[string]string
	}{
		{"4000 2 1 2", 4, map[string]string{"1": h1, "2": h2}},
		{"4000 2 3 3", 2, map[string]string{"3": h3}},
		{"4000 2 3 1", 4, map[string]string{"3": h3, "1": h1}},
		{"8 1", 2, nil},
	} {
		if _, _, err := p.command(tc.line); err != nil {
			t.Fatal(err)
		}
		row := p.run(8, 1)
		d := row["paced"].(map[string]any)
		if requests.Swap(0) != 8 || row["valid"] != tc.valid || d["body_sha256"] != h1 || d["invalid_responses"] != 8-tc.valid {
			t.Fatal(tc.line, row)
		}
		if tc.refs == nil {
			if d["revisions"] != nil || d["revision_sha256"] != nil {
				t.Fatal("deployment fields persisted into ordinary mode")
			}
			continue
		}
		revisions := d["revisions"].(map[string]int)
		hashes := d["revision_sha256"].(map[string]string)
		if len(revisions) != len(tc.refs) || len(hashes) != len(tc.refs) {
			t.Fatal(row)
		}
		for rev, hash := range tc.refs {
			if revisions[rev] != 2 || hashes[rev] != hash {
				t.Fatal(tc.line, row)
			}
		}
	}
}

func TestDeploymentNoReplies(t *testing.T) {
	p := probe{body: fixtureBody(1)}
	if _, _, err := p.command("4000 2 1 3"); err != nil {
		t.Fatal(err)
	}
	zero := p.report([]counts{{queueMisses: 8000}}, 4000, 8000, 2, 1)["paced"].(map[string]any)["revisions"].(map[string]int)
	if len(zero) != 2 || zero["1"] != 0 || zero["3"] != 0 {
		t.Fatal(zero)
	}
}
