// Fixed-rate TLS probe for the separate private load generator.
// Retain the scheduling, eligibility and percentile rules from dedicated/probe.sh.
package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptrace"
	"os"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
)

const workers = 128
const traceEvery = 251

// Override only at build time to keep the restricted SSH command unchanged.
var mode = "single"
var pacer = "sleep"

func cpu() float64 {
	var r syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &r); err != nil {
		panic(err)
	}
	return float64(r.Utime.Nano()+r.Stime.Nano()) / 1e9
}

func read(path string) []byte {
	b, err := os.ReadFile(path)
	if err != nil {
		panic(err)
	}
	return b
}

// Exact microsecond ranks. Store common latencies in an array and preserve
// every longer latency without rounding or clipping the overflow bucket.
type histogram struct {
	short [4096]uint32
	long  map[int]uint32
	count int
}

func (h *histogram) add(v int) {
	h.count++
	if v < len(h.short) {
		h.short[v]++
		return
	}
	if h.long == nil {
		h.long = make(map[int]uint32)
	}
	h.long[v]++
}
func (h *histogram) merge(src *histogram) {
	h.count += src.count
	for i, v := range src.short {
		h.short[i] += v
	}
	if len(src.long) > 0 && h.long == nil {
		h.long = make(map[int]uint32)
	}
	for k, v := range src.long {
		h.long[k] += v
	}
}
func (h *histogram) summary() map[string]int {
	out := map[string]int{"n": h.count}
	if h.count == 0 {
		return out
	}
	rank := 0
	visit := func(v int, n uint32) {
		if n == 0 {
			return
		}
		for _, p := range []int{50, 95, 99} {
			goal := (h.count*p + 99) / 100
			if rank < goal && rank+int(n) >= goal {
				out[fmt.Sprintf("p%d", p)] = v
			}
		}
		rank += int(n)
		out["max"] = v
	}
	for v, n := range h.short {
		visit(v, n)
	}
	keys := make([]int, 0, len(h.long))
	for v := range h.long {
		keys = append(keys, v)
	}
	sort.Ints(keys)
	for _, v := range keys {
		visit(v, h.long[v])
	}
	return out
}

type counters map[string]map[string]uint64

func interfaces(raw string) counters {
	out := counters{}
	for _, line := range strings.Split(raw, "\n") {
		name, data, ok := strings.Cut(line, ":")
		name = strings.TrimSpace(name)
		if !ok || name == "lo" {
			continue
		}
		f := strings.Fields(data)
		if name == "" || len(f) != 16 || out[name] != nil {
			return nil
		}
		c := map[string]uint64{}
		for key, column := range map[string]int{"rx_bytes": 0, "rx_packets": 1, "rx_drops": 3, "tx_bytes": 8, "tx_packets": 9, "tx_drops": 11} {
			value, err := strconv.ParseUint(f[column], 10, 64)
			if err != nil {
				return nil
			}
			c[key] = value
		}
		out[name] = c
	}
	return out
}
func network() counters {
	b, err := os.ReadFile("/proc/net/dev")
	if err != nil {
		return nil
	}
	return interfaces(string(b))
}
func networkDelta(a, b counters) map[string]uint64 {
	if len(a) == 0 || len(a) != len(b) {
		return nil
	}
	out := map[string]uint64{}
	for name, c := range a {
		if b[name] == nil {
			return nil
		}
		for key, v := range c {
			if b[name][key] < v {
				return nil
			}
			out[key] += b[name][key] - v
		}
	}
	return out
}

type slot struct {
	due   time.Time
	wake  time.Duration
	trace bool
}
type scheduler struct {
	wake, sleepWake, missWake, missBusy histogram
	missed, late, span, full            int
}

func (s *scheduler) miss(lag time.Duration, rate, active int) {
	s.missed++
	s.missWake.add(int(lag.Microseconds()))
	s.missBusy.add(active)
	if lag >= time.Millisecond {
		s.late++
	}
	if lag*time.Duration(rate) >= workers*time.Second {
		s.span++
	}
	if active == workers {
		s.full++
	}
}

type samples struct {
	queue, request, total, ttfb, wire histogram
	invalid, transport, peak          int
}

func (s *samples) merge(src *samples) {
	s.queue.merge(&src.queue)
	s.request.merge(&src.request)
	s.total.merge(&src.total)
	s.ttfb.merge(&src.ttfb)
	s.wire.merge(&src.wire)
	s.invalid += src.invalid
	s.transport += src.transport
	if src.peak > s.peak {
		s.peak = src.peak
	}
}

func valid(resp *http.Response, bodies [][]byte) bool {
	body, err := io.ReadAll(io.LimitReader(resp.Body, int64(len(bodies[0])+1)))
	resp.Body.Close()
	if err != nil || resp.StatusCode != 200 || resp.Proto != "HTTP/1.1" {
		return false
	}
	for _, expected := range bodies {
		if bytes.Equal(body, expected) {
			return true
		}
	}
	return false
}

type timing struct {
	written, first atomic.Int64
}

func (t *timing) get(client *http.Client, url string, start time.Time) (*http.Response, error) {
	// Hooks may run concurrently or after a request has completed.
	trace := httptrace.ClientTrace{
		WroteRequest: func(e httptrace.WroteRequestInfo) {
			if e.Err == nil {
				t.written.CompareAndSwap(0, time.Since(start).Nanoseconds())
			}
		},
		GotFirstResponseByte: func() { t.first.CompareAndSwap(0, time.Since(start).Nanoseconds()) },
	}
	req, err := http.NewRequestWithContext(httptrace.WithClientTrace(context.Background(), &trace), http.MethodGet, url, nil)
	if err != nil {
		return nil, err
	}
	return client.Do(req)
}

func (s *samples) consume(client *http.Client, url string, bodies [][]byte, slots <-chan slot, busy *atomic.Int32) {
	for job := range slots {
		start := time.Now()
		active := int(busy.Add(1))
		if active > s.peak {
			s.peak = active
		}
		s.queue.add(int((start.Sub(job.due) - job.wake).Microseconds()))
		var resp *http.Response
		var err error
		var trace *timing
		if job.trace {
			trace = &timing{}
			resp, err = trace.get(client, url, start)
		} else {
			resp, err = client.Get(url)
		}
		ok := err == nil && valid(resp, bodies)
		elapsed := time.Since(start)
		busy.Add(-1)
		if err != nil {
			s.transport++
			continue
		}
		if !ok {
			s.invalid++
			continue
		}
		s.request.add(int(elapsed.Microseconds()))
		s.total.add(int((start.Sub(job.due) + elapsed).Microseconds()))
		if trace != nil {
			first, written := trace.first.Load(), trace.written.Load()
			if first > 0 {
				s.ttfb.add(int(first / 1000))
				if written > 0 && written <= first {
					s.wire.add(int((first - written) / 1000))
				}
			}
		}
	}
}

func run(client *http.Client, url string, bodies [][]byte, rate, secs int) map[string]any {
	if rate < 1 || rate > 160000 || secs < 1 || secs > 300 {
		panic("invalid window")
	}
	slots := make(chan slot, workers)
	parts := make([]samples, workers)
	var busy atomic.Int32
	var wg sync.WaitGroup
	for i := range parts {
		wg.Add(1)
		go func(n int) {
			defer wg.Done()
			parts[n].consume(client, url, bodies, slots, &busy)
		}(i)
	}
	var s scheduler
	before := network()
	c := cpu()
	start := time.Now()
	for i := 0; i < rate*secs; i++ {
		due := start.Add(time.Duration(i) * time.Second / time.Duration(rate))
		wait := time.Until(due)
		if wait > 0 {
			if pacer == "sleep" {
				time.Sleep(wait)
			} else {
				for time.Until(due) > 0 {
				}
			}
		}
		lag := time.Since(due)
		select {
		case slots <- slot{due, lag, (i-s.missed)%traceEvery == 0}:
		default:
			s.miss(lag, rate, int(busy.Load()))
		}
		s.wake.add(int(lag.Microseconds()))
		if wait > 0 && pacer == "sleep" {
			s.sleepWake.add(int(lag.Microseconds()))
		}
	}
	close(slots)
	time.Sleep(time.Until(start.Add(time.Duration(secs) * time.Second)))
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	consumed := cpu() - c
	netCounters := networkDelta(before, network())
	var all samples
	for i := range parts {
		all.merge(&parts[i])
	}
	attempted := rate*secs - s.missed
	if all.queue.count != attempted || all.total.count+all.invalid+all.transport != attempted {
		panic("slot accounting failed")
	}
	d := map[string]any{
		"pacer": pacer, "mode": mode, "trace_every": traceEvery, "attempted": attempted,
		"wake_us": s.wake.summary(), "sleep_wake_us": s.sleepWake.summary(),
		"miss_wake_us": s.missWake.summary(), "miss_inflight": s.missBusy.summary(),
		"misses_late_1ms": s.late, "misses_queue_span": s.span, "misses_all_busy": s.full,
		"peak_inflight": all.peak, "queue_us": all.queue.summary(), "request_us": all.request.summary(),
		"ttfb_us": all.ttfb.summary(), "wire_us": all.wire.summary(),
		"transport_errors": all.transport, "invalid_responses": all.invalid, "network": netCounters,
	}
	out := map[string]any{"rate": rate, "scheduled": rate * secs, "valid": all.total.count, "missed": s.missed, "errors": rate*secs - all.total.count, "seconds": elapsed, "client_cores": consumed / elapsed, "diagnostics": d}
	if all.total.count > 0 {
		for k, v := range all.total.summary() {
			if k == "p50" || k == "p95" || k == "p99" {
				out[k+"_us"] = v
			}
		}
	}
	return out
}

func makeClient(ip net.IP, port string, roots *x509.CertPool) *http.Client {
	dial := net.Dialer{Timeout: time.Second}
	return &http.Client{Timeout: 2 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }, Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return dial.DialContext(ctx, "tcp", net.JoinHostPort(ip.String(), port))
		},
		TLSClientConfig: &tls.Config{RootCAs: roots, ServerName: "app.test", MinVersion: tls.VersionTLS13}, DisableCompression: true, MaxIdleConnsPerHost: workers, MaxConnsPerHost: workers,
	}}
}

func main() {
	runtime.GOMAXPROCS(12)
	if (mode != "single" && mode != "burst") || (pacer != "sleep" && pacer != "spin") {
		panic("invalid generator mode")
	}
	image := len(os.Args) == 4 && os.Args[3] == "image"
	if len(os.Args) < 2 || (len(os.Args) > 3 && !image) || (image && mode == "burst") {
		panic("expected private IP [18443 [image]]")
	}
	port := "443"
	if len(os.Args) >= 3 {
		if os.Args[2] != "18443" {
			panic("unexpected port")
		}
		port = os.Args[2]
	}
	ip := net.ParseIP(os.Args[1])
	if !(ip.IsPrivate() || (port == "18443" && ip.IsLoopback())) || ip.To4() == nil {
		panic("private IPv4 fixture only")
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(read("default.crt")) {
		panic("invalid CA")
	}
	client := makeClient(ip, port, roots)
	defer client.CloseIdleConnections()
	url := "https://app.test/"
	bodies := [][]byte{read("body")}
	if mode == "burst" {
		bodies = append(bodies, read("body-2"), read("body-3"))
	}
	for _, expected := range bodies {
		if len(expected) != 1024 {
			panic("bad reference")
		}
	}
	if image {
		url += "logo.png"
		bodies = [][]byte{read("logo.png")}
		if len(bodies[0]) != 63716 {
			panic("bad PNG fixture")
		}
	}
	fmt.Println("ready")
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		var rate, secs int
		if _, err := fmt.Sscan(in.Text(), &rate, &secs); err != nil {
			panic(err)
		}
		if err := json.NewEncoder(os.Stdout).Encode(run(client, url, bodies, rate, secs)); err != nil {
			panic(err)
		}
	}
	if err := in.Err(); err != nil {
		panic(err)
	}
}
