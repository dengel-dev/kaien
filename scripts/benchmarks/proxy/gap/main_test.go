package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"net"
	"net/http"
	"net/http/httptest"
	"net/http/httptrace"
	"sync/atomic"
	"testing"
	"time"
)

func TestControllerProbe(t *testing.T) {
	payload := fixtures().paths["/learn/static/asset-768.bin"].body
	if fmt.Sprintf("%x", sha256.Sum256(payload)) != "f16465d5b5b6abf6ba2d79a93e3f2e46b44921c02a5649c7a59edd7140f7d382" {
		t.Fatal("controller probe mismatch")
	}
}

func TestFixtures(t *testing.T) {
	cat := fixtures()
	if !bytes.Equal(cat.paths["/"].body, make([]byte, 1024)) {
		t.Fatal("fixed payload changed")
	}
	for _, group := range []string{"train", "mix"} {
		counts := make(map[string]int)
		sizes := make(map[int]int)
		for _, s := range cat.workloads[group] {
			counts[s.kind]++
			if s.kind == "static" {
				sizes[len(s.body)]++
			}
			if cat.paths[s.path] != s || len(s.body) > maxBody || s.train != (group == "train") {
				t.Fatal(s.path)
			}
			if s.kind != "static" && !json.Valid(s.body) {
				t.Fatal("bad JSON")
			}
		}
		delta := 0
		if group == "train" {
			delta = 10
		}
		if counts["json"] != 70-2*delta || counts["short"] != 10+delta || counts["static"] != 20+delta || len(sizes) != 5 {
			t.Fatal(counts, sizes)
		}
	}
	for _, a := range cat.workloads["train"] {
		for _, b := range cat.paths {
			if !b.train && (a.path == b.path || bytes.Equal(a.body, b.body)) {
				t.Fatal("training leakage", a.path, b.path)
			}
		}
	}
}

func TestArguments(t *testing.T) {
	c := fixtures()
	for _, s := range []string{"spin fixed 5000 10", "sleep mix 5000 10", "closed short 0 15", "spin train 3000 2", "sleep static 100 1", "spin mix 5000 900"} {
		if _, err := parse(s, c); err != nil {
			t.Fatal(s, err)
		}
	}
	for _, s := range []string{"closed fixed 5000 2", "spin fixed 0 2", "closed bad 0 2", "spin train 1 1 extra", "sleep train 500000 20", "spin json 2 0", "junk mix 5 1", "spin mix 5000 901", "spin fixed 5000 61", "closed mix 0 300"} {
		if _, err := parse(s, c); err == nil {
			t.Fatal(s)
		}
	}
	for _, ip := range []string{"127.0.0.1", "1.1.1.1", "localhost", "fc00::1", "10.0.0.999"} {
		if _, err := private(ip); err == nil {
			t.Fatal(ip)
		}
	}
	if _, err := private("10.20.30.40"); err != nil {
		t.Fatal(err)
	}
}

func testClients(t *testing.T, handler http.Handler) *clients {
	t.Helper()
	srv := httptest.NewTLSServer(handler)
	t.Cleanup(srv.Close)
	pool := x509.NewCertPool()
	pool.AddCert(srv.Certificate())
	c := newClients("10.20.30.40", pool)
	for _, client := range []*http.Client{c.normal, c.fresh, c.bounded} {
		tr := client.Transport.(*http.Transport)
		tr.TLSClientConfig.ServerName = "example.com"
		tr.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
			conn, err := (&net.Dialer{}).DialContext(ctx, "tcp", srv.Listener.Addr().String())
			if err == nil {
				c.tcp.Add(1)
			}
			return conn, err
		}
		t.Cleanup(client.CloseIdleConnections)
	}
	return c
}

func TestLoadModes(t *testing.T) {
	c := fixtures()
	o := &origin{c: c}
	clients := testClients(t, o)
	for _, line := range []string{"spin mix 100 1", "sleep fixed 200 1", "sleep short 30 1", "closed fixed 0 1", "spin fixed 200 1"} {
		p, _ := parse(line, c)
		if line == "spin fixed 200 1" {
			clients.policy = "load-legacy"
		}
		before := o.requests.Load()
		out := run(clients, c, p)
		if out["errors"] != 0 || out["missed"] != 0 || out["tls_resumed"] != uint64(0) ||
			out["valid"].(int) != int(o.requests.Load()-before) || out["valid"].(int) == 0 {
			t.Fatal(out)
		}
		limit := acquisitionLimit
		if p.mode == "closed" || clients.policy == "load-legacy" || p.workload == "short" {
			limit = 0
		}
		if out["open_conn_cap"] != 0 || out["acquisition_limit"] != limit || out["first_missed_seq"] != -1 || out["last_missed_seq"] != -1 {
			t.Fatal("wrong acquisition or drop policy", out)
		}
		if p.mode != "closed" && (out["slots"] != 32 || out["scheduled"] != p.rate*p.seconds || out["started"] != out["valid"]) {
			t.Fatal("arrival schedule changed", out)
		}
		if out["acquire_wait_max_us"].(int64) > out["request_max_us"].(int64) ||
			out["request_max_us"].(int64) > out["max_us"].(int64) ||
			out["acquire_wait_mean_us"].(float64) > out["request_mean_us"].(float64) {
			t.Fatal("connection wait outside request timeline", out)
		}
		if p.workload == "fixed" && p.mode != "closed" && out["reused"].(uint64) == 0 {
			t.Fatal("keepalive disabled", out)
		}
		mean := func(k string) float64 { return out[k].(float64) }
		if math.Abs(mean("mean_us")-mean("request_mean_us")-mean("backlog_mean_us")) > 1e-6 ||
			math.Abs(mean("backlog_mean_us")-mean("queue_mean_us")-mean("dispatch_mean_us")) > 1e-6 {
			t.Fatal("timer attribution", out)
		}
		if p.workload == "mix" && (len(out["static_sizes"].(map[int]int)) != 5 || out["counts"].(map[string]int)["json"] != 70) {
			t.Fatal(out)
		}
		if p.workload == "short" && (out["new_tcp"] != uint64(30) || out["reused"] != uint64(0)) {
			t.Fatal("short workload used keepalive", out)
		}
		if p.mode == "closed" && (out["slots"] != 64 || mean("backlog_mean_us") != 0 || out["reused"] == uint64(0)) {
			t.Fatal(out)
		}
	}
}

func TestInvalidResponses(t *testing.T) {
	fixed := fixtures().paths["/"]
	for _, fault := range []string{"truncated", "wrong", "extra", "status"} {
		c := testClients(t, http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			switch fault {
			case "truncated":
				w.Header().Set("Content-Length", "1025")
				w.Write(fixed.body)
			case "wrong":
				w.Write(bytes.Repeat([]byte{1}, 1024))
			case "extra":
				w.Write(make([]byte, 1025))
			case "status":
				w.WriteHeader(404)
			}
		}))
		if c.fetch(context.Background(), fixed, make([]byte, maxBody+1)) == "" {
			t.Fatal(fault)
		}
	}
}

func TestMissesAndTimerTails(t *testing.T) {
	jobs := make(chan arrival, openSlots)
	var overflow atomic.Int64
	missed, late, first, last := pace(profile{mode: "spin", rate: 100, seconds: 1}, time.Now().Add(-2*time.Second), jobs, &overflow)
	if overflow.Load() < int64(2*time.Second) || len(jobs) != openSlots || missed != 100-openSlots || late != 100 || first != openSlots || last != 99 {
		t.Fatal(len(jobs), missed, late)
	}
	var fast, slow timings
	fast.add(750 * time.Nanosecond)
	slow.add(time.Second)
	data := make(map[string]any)
	distribution(data, "", []*timings{&fast, &slow}, 2)
	if data["p50_us"] != int64(0) || data["max_us"] != int64(1000000) || data["p99_us"] != int64(1000000) || data["mean_us"] != 500000.375 {
		t.Fatal(data)
	}
}

type testTransport func(*http.Request) (*http.Response, error)

func (f testTransport) RoundTrip(req *http.Request) (*http.Response, error) { return f(req) }

func TestAcquireOnlyUntilGotConn(t *testing.T) {
	// At most four requests may wait for a connection together. Let all
	// 32 requests reach the wire before the first response is returned.
	gate := make(chan struct{}, acquisitionLimit)
	dialing := make(chan *httptrace.ClientTrace, openSlots)
	finish := make(chan struct{})
	done := make(chan string, openSlots)
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	c := &clients{normal: &http.Client{Timeout: 2 * time.Second, Transport: testTransport(func(r *http.Request) (*http.Response, error) {
		dialing <- httptrace.ContextClientTrace(r.Context())
		select {
		case <-finish:
		case <-r.Context().Done():
		}
		return nil, io.EOF
	})}}
	s := fixtures().paths["/"]
	for i := 0; i < openSlots; i++ {
		go func() { w := slot{acquisitions: gate}; done <- w.fetch(c, ctx, s) }()
	}
	for i := 0; i < openSlots; i += acquisitionLimit {
		var traces []*httptrace.ClientTrace
		for j := 0; j < acquisitionLimit; j++ {
			select {
			case tr := <-dialing:
				traces = append(traces, tr)
			case <-ctx.Done():
				t.Fatal("acquisition permits blocked active requests")
			}
		}
		if len(gate) != acquisitionLimit {
			t.Fatal("expected a full acquisition gate")
		}
		for _, tr := range traces {
			tr.GotConn(httptrace.GotConnInfo{})
			tr.GotConn(httptrace.GotConnInfo{Reused: true})
		}
	}
	close(finish)
	for i := 0; i < openSlots; i++ {
		select {
		case result := <-done:
			if result != "transport" {
				t.Fatal(result)
			}
		case <-ctx.Done():
			t.Fatal("double release on retry or error")
		}
	}
	if len(gate) != 0 {
		t.Fatal("permit leak")
	}
}

func TestAcquireTimeoutAndDialError(t *testing.T) {
	w := slot{acquisitions: make(chan struct{}, 1)}
	c := &clients{normal: &http.Client{Timeout: 20 * time.Millisecond, Transport: testTransport(func(*http.Request) (*http.Response, error) {
		return nil, io.EOF
	})}}
	s := fixtures().paths["/"]
	w.acquisitions <- struct{}{}
	if result := w.fetch(c, context.Background(), s); result != "acquire_timeout" || w.waited != 1 || w.waitMax == 0 {
		t.Fatal("wait omitted from timeout", result)
	}
	<-w.acquisitions
	if result := w.fetch(c, context.Background(), s); result != "transport" || len(w.acquisitions) != 0 {
		t.Fatal("connection error leaked a permit", result)
	}
}

func TestBoundedTransport(t *testing.T) {
	// All workers start together. Keep the first requests occupied to force
	// concurrent TCP dials. The pool must finish every request on eight sockets.
	cat := fixtures()
	o := &origin{c: cat}
	arrived := make(chan struct{}, openSlots)
	responses := make(chan struct{})
	c := testClients(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		arrived <- struct{}{}
		select {
		case <-responses:
			o.ServeHTTP(w, r)
		case <-r.Context().Done():
		}
	}))
	c.policy = "load-bounded"
	if c.bounded.Transport.(*http.Transport).MaxConnsPerHost != 8 || c.normal.Transport.(*http.Transport).MaxConnsPerHost != 64 || !c.fresh.Transport.(*http.Transport).DisableKeepAlives {
		t.Fatal("wrong client pools")
	}
	start := make(chan struct{})
	done := make(chan string, openSlots)
	for i := 0; i < openSlots; i++ {
		go func() {
			w := slot{bounded: true, buf: make([]byte, maxBody+1)}
			<-start
			done <- w.fetch(c, context.Background(), cat.paths["/"])
		}()
	}
	close(start)
	timer := time.NewTimer(2 * time.Second)
	defer timer.Stop()
	for i := 0; i < 8; i++ {
		select {
		case <-arrived:
		case <-timer.C:
			close(responses)
			t.Fatal("expected 8 active sockets")
		}
	}
	close(responses)
	for i := 0; i < openSlots; i++ {
		if result := <-done; result != "" {
			t.Fatal(result)
		}
	}
	if c.tcp.Load() != 8 || o.requests.Load() != 32 {
		t.Fatal("socket or request count changed", c.tcp.Load(), o.requests.Load())
	}
}

func TestBoundedWindows(t *testing.T) {
	cat := fixtures()
	o := &origin{c: cat}
	c := testClients(t, o)
	c.policy = "load-bounded"
	var dials uint64
	for _, line := range []string{"spin fixed 300 1", "sleep fixed 300 1", "spin mix 100 1", "sleep short 30 1", "closed fixed 0 1"} {
		p, err := parse(line, cat)
		if err != nil {
			t.Fatal(err)
		}
		before := o.requests.Load()
		out := run(c, cat, p)
		if out["errors"] != 0 || out["missed"] != 0 || out["tls_resumed"] != uint64(0) ||
			out["valid"].(int) != int(o.requests.Load()-before) || out["valid"].(int) == 0 || out["acquisition_limit"] != 0 {
			t.Fatal(out)
		}
		if p.mode == "closed" {
			if out["slots"] != 64 || out["open_conn_cap"] != 0 || out["new_tcp"].(uint64) <= 8 {
				t.Fatal("bounded peak", out)
			}
			continue
		}
		if out["slots"] != 32 || out["scheduled"] != p.rate*p.seconds || out["started"] != out["valid"] {
			t.Fatal("open workload changed", out)
		}
		if p.workload == "short" {
			if out["open_conn_cap"] != 0 || out["new_tcp"] != uint64(30) || out["reused"] != uint64(0) {
				t.Fatal("short load reused", out)
			}
			continue
		}
		fresh := uint64(out["counts"].(map[string]int)["short"])
		if out["open_conn_cap"] != 8 || out["new_tcp"].(uint64) < fresh || out["reused"] == uint64(0) {
			t.Fatal("bounded open configuration", out)
		}
		dials += out["new_tcp"].(uint64) - fresh
		if dials > 8 {
			t.Fatal("did not share pool between windows", dials)
		}
	}
}

func TestTraceStagesAndOverflow(t *testing.T) {
	var overflow atomic.Int64
	overflow.Store(200000)
	tr := &stageTrace{overflow: &overflow}
	var m marks
	m.conn.Store(100000)
	m.first.Store(300000)
	tr.record(arrival{0, 10000, 0}, "json", 50000, 500000, &m)
	// Reject a missing first byte and disordered callbacks.
	m.first.Store(0)
	tr.record(arrival{}, "short", 10000, 500000, &m)
	m.first.Store(20000)
	tr.record(arrival{}, "short", 10000, 500000, &m)
	m.conn.Store(900000)
	m.first.Store(950000)
	tr.record(arrival{600000, 620000, 3}, "static", 700000, 1000000, &m)
	out := stageReport([]slot{{trace: tr}})
	longest := out["longest"].(map[string]span)
	flight := out["in_flight"].([]span)
	if out["complete"] != 2 || len(flight) != 1 || flight[0].Seq != 0 ||
		out["first_overflow_us"] != int64(200) || longest["request"].Seq != 0 || longest["assign"].Seq != 3 ||
		out["assign_mean_us"] != 125.0 || out["first_byte_mean_us"] != 125.0 || out["body_mean_us"] != 125.0 {
		t.Fatal(out)
	}
}

func TestTraceRealTLS(t *testing.T) {
	cat := fixtures()
	o := &origin{c: cat}
	c := testClients(t, o)
	c.policy = "load-trace"
	p, err := parse("spin mix 100 1", cat)
	if err != nil {
		t.Fatal(err)
	}
	out := run(c, cat, p)
	trace := out["trace"].(map[string]any)
	if out["open_conn_cap"] != 0 || out["acquisition_limit"] != 0 || trace["complete"] != 100 ||
		out["valid"] != 100 || out["errors"] != 0 || trace["first_overflow_us"] != int64(0) ||
		len(trace["in_flight"].([]span)) != 0 || len(trace["longest"].(map[string]span)) != 6 {
		t.Fatal(out)
	}
	sum := 0.0
	for _, name := range []string{"assign", "first_byte", "body"} {
		sum += trace[name+"_mean_us"].(float64)
	}
	if math.Abs(sum-out["request_mean_us"].(float64)) > 1e-6 {
		t.Fatal("trace does not partition request time", trace)
	}
}
