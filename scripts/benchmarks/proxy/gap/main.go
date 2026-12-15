// Standalone synthetic benchmark fixture. Build with CGO_ENABLED=0.
// load-bounded caps reusable open-loop TCP connections. load and load-legacy
// replay the four-permit and original probes with the same arrivals and queue.
// load-trace instruments uncapped mixed soaks separately from scored trials.
// Server stdin: stats. Client stdin: MODE WORKLOAD RATE SECONDS.
package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptrace"
	"os"
	"runtime"
	"sort"
	"strconv"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
)

const (
	maxBody           = 128 << 10
	openSlots         = 32
	closedSlots       = 64
	acquisitionLimit  = 4
	openConnectionCap = 8
)

type specimen struct {
	kind, path string
	id         int
	train      bool
	body       []byte
}

// Marshal synthetic API results on each request. The client precomputes the
// expected representation once, before the measurement window.
func (s specimen) render() []byte {
	if s.kind == "static" || s.kind == "fixed" {
		return s.body
	}
	type item struct {
		Worker     string `json:"worker"`
		Completed  int    `json:"completed"`
		Queued     int    `json:"queued"`
		DurationMS int    `json:"duration_ms"`
	}
	type result struct {
		Project  string `json:"project"`
		Revision int    `json:"revision"`
		Region   string `json:"region"`
		Active   bool   `json:"active"`
		Items    []item `json:"items"`
	}
	project := "harbour"
	if s.train {
		project = "station"
	}
	n := 6 + s.id%12
	if s.kind == "short" {
		n = 1
	}
	data := result{project, s.id, "de", true, make([]item, n)}
	for i := range data.Items {
		data.Items[i] = item{fmt.Sprintf("%s-%02d", project, i), (s.id + 1) * (i + 13), i % 3, 10 + (i*29+s.id)%200}
	}
	b, err := json.Marshal(data)
	if err != nil {
		panic(err)
	}
	return b
}

type catalog struct {
	paths     map[string]*specimen
	workloads map[string][]*specimen
}

func fixtures() catalog {
	c := catalog{make(map[string]*specimen), make(map[string][]*specimen)}
	add := func(s specimen) *specimen {
		s.body = s.render()
		c.paths[s.path] = &s
		return &s
	}
	c.workloads["fixed"] = []*specimen{add(specimen{kind: "fixed", path: "/", body: make([]byte, 1024)})}
	for _, train := range []bool{false, true} {
		root, group := "/v2", "mix"
		sizes := []int{512, 4096, 16384, 63716, 131072}
		if train {
			root, group = "/learn", "train"
			sizes = []int{768, 2048, 8192, 32768, 98304}
		}
		var assets []*specimen
		for i, size := range sizes {
			raw := make([]byte, size)
			for j := range raw {
				raw[j] = byte((size + i*43 + j*31 + j/127) % 251)
			}
			a := add(specimen{kind: "static", path: fmt.Sprintf("%s/static/asset-%d.bin", root, size), train: train, body: raw})
			assets = append(assets, a)
		}
		if !train {
			c.workloads["static"] = assets
		}
		for i := 0; i < 100; i++ {
			var s *specimen
			switch {
			case i%10 == 2 || i%10 == 7 || (train && i%10 == 4):
				s = assets[(i/5)%len(assets)]
			case i%10 == 9 || (train && i%10 == 8):
				s = add(specimen{kind: "short", path: fmt.Sprintf("%s/ping/%d", root, i), id: i, train: train})
			default:
				s = add(specimen{kind: "json", path: fmt.Sprintf("%s/projects/%d/jobs", root, i), id: i, train: train})
			}
			if !train && s.kind != "static" {
				c.workloads[s.kind] = append(c.workloads[s.kind], s)
			}
			c.workloads[group] = append(c.workloads[group], s)
		}
	}
	return c
}

type origin struct {
	c                     catalog
	requests, connections atomic.Uint64
}

func (o *origin) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	o.requests.Add(1)
	s := o.c.paths[r.URL.Path]
	if r.Method != "GET" || s == nil || r.URL.RawQuery != "" {
		http.NotFound(w, r)
		return
	}
	body := s.render()
	h := w.Header()
	h.Set("Content-Type", "application/octet-stream")
	h.Set("Cache-Control", "no-store")
	if s.kind == "static" {
		h.Set("Cache-Control", "public, immutable, max-age=3600")
	}
	if s.kind == "json" || s.kind == "short" {
		h.Set("Content-Type", "application/json")
	}
	h.Set("Content-Length", strconv.Itoa(len(body)))
	_, _ = w.Write(body)
}

func (o *origin) count(_ net.Conn, state http.ConnState) {
	if state == http.StateNew {
		o.connections.Add(1)
	}
}

func serve(mode, ip string) error {
	o := &origin{c: fixtures()}
	addr := "127.0.0.1:19000"
	if mode == "container" {
		addr = "0.0.0.0:19000"
	}
	if mode == "direct" {
		addr = net.JoinHostPort(ip, "18443")
	}
	server := http.Server{Handler: o, ReadHeaderTimeout: 5 * time.Second, IdleTimeout: 30 * time.Second, ConnState: o.count}
	var listener net.Listener
	var err error
	if mode == "direct" {
		cert, e := tls.LoadX509KeyPair("default.crt", "default.key")
		if e != nil {
			return e
		}
		listener, err = tls.Listen("tcp4", addr, &tls.Config{Certificates: []tls.Certificate{cert}, MinVersion: tls.VersionTLS13})
	} else {
		listener, err = net.Listen("tcp4", addr)
	}
	if err != nil {
		return err
	}
	defer listener.Close()
	stopped := make(chan error, 1)
	go func() { stopped <- server.Serve(listener) }()
	fmt.Println("ready")
	scan := bufio.NewScanner(os.Stdin)
	for scan.Scan() {
		if scan.Text() != "stats" {
			return errors.New("expected stats")
		}
		fmt.Printf("{\"requests\":%d,\"connections\":%d}\n", o.requests.Load(), o.connections.Load())
	}
	if scan.Err() != nil {
		return scan.Err()
	}
	// Docker may start the scratch container without an attached stdin.
	if mode == "container" {
		return <-stopped
	}
	return server.Close()
}

type profile struct {
	mode, workload       string
	rate, seconds, slots int
}

func parse(line string, c catalog) (profile, error) {
	var p profile
	var extra string
	n, _ := fmt.Sscan(line, &p.mode, &p.workload, &p.rate, &p.seconds, &extra)
	p.slots = openSlots
	if p.mode == "closed" {
		p.slots = closedSlots
	}
	if n != 4 || c.workloads[p.workload] == nil || p.seconds < 1 || p.seconds > 900 ||
		(p.seconds > 60 && (p.mode != "spin" || p.workload != "mix" || p.rate != 5000)) ||
		!(p.mode == "closed" && p.rate == 0 || (p.mode == "spin" || p.mode == "sleep") && p.rate >= 1 && p.rate <= 100000) {
		return p, errors.New("expected spin|sleep|closed fixed|mix|json|static|short|train RATE SECONDS, closed rate 0")
	}
	return p, nil
}

type timings struct {
	sum  time.Duration
	bins [8192]uint32
	tail map[int64]uint32
}

func (t *timings) add(d time.Duration) {
	t.sum += d
	us := d.Microseconds()
	if us < int64(len(t.bins)) {
		t.bins[us]++
		return
	}
	if t.tail == nil {
		t.tail = make(map[int64]uint32)
	}
	t.tail[us]++
}

func distribution(out map[string]any, label string, times []*timings, n int) {
	if n == 0 {
		return
	}
	var sum time.Duration
	bins := make(map[int64]int)
	for _, t := range times {
		sum += t.sum
		for i, x := range t.bins {
			if x > 0 {
				bins[int64(i)] += int(x)
			}
		}
		for i, x := range t.tail {
			bins[i] += int(x)
		}
	}
	out[label+"mean_us"] = float64(sum.Nanoseconds()) / 1000 / float64(n)
	keys := make([]int64, 0, len(bins))
	for k := range bins {
		keys = append(keys, k)
	}
	sort.Slice(keys, func(i, j int) bool { return keys[i] < keys[j] })
	out[label+"max_us"] = keys[len(keys)-1]
	for _, q := range []int{50, 95, 99} {
		rank := (n*q + 99) / 100
		for _, k := range keys {
			rank -= bins[k]
			if rank <= 0 {
				out[fmt.Sprintf("%sp%d_us", label, q)] = k
				break
			}
		}
	}
}

type clients struct {
	normal, fresh, bounded *http.Client
	policy                 string
	tcp, reused, resumed   atomic.Uint64
}

func newClients(ip string, roots *x509.CertPool) *clients {
	c := &clients{policy: "load"}
	newClient := func(fresh bool, limit int) *http.Client {
		dial := net.Dialer{Timeout: time.Second}
		tr := &http.Transport{
			DisableKeepAlives: fresh, DisableCompression: true, MaxIdleConnsPerHost: limit, MaxConnsPerHost: limit,
			TLSClientConfig: &tls.Config{ServerName: "app.test", RootCAs: roots, MinVersion: tls.VersionTLS13, ClientSessionCache: nil},
			DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
				conn, err := dial.DialContext(ctx, "tcp4", net.JoinHostPort(ip, "18443"))
				if err == nil {
					c.tcp.Add(1)
				}
				return conn, err
			},
		}
		return &http.Client{Timeout: 2 * time.Second, Transport: tr, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	}
	c.normal, c.fresh = newClient(false, closedSlots), newClient(true, closedSlots)
	// Keep an independent pool across both windows. The transport accounts
	// for dialing, in-use and idle connections, including speculative dials.
	// The closed-loop and fresh-only transports never inherit this policy.
	c.bounded = newClient(false, openConnectionCap)
	return c
}

type arrival struct {
	due, dispatch time.Duration
	seq           int
}

type slot struct {
	total, request, backlog, dispatch, queue timings
	counts                                   map[string]int
	sizes                                    map[int]int
	failures                                 map[string]int
	buf                                      []byte
	valid, attempts                          int
	acquisitions                             chan struct{}
	bounded                                  bool
	waitTotal, waitMax                       time.Duration
	waited                                   int
	trace                                    *stageTrace
}

func (c *clients) fetch(ctx context.Context, s *specimen, buf []byte) string {
	return c.fetchVia(c.normal, ctx, s, buf)
}

func (c *clients) fetchVia(client *http.Client, ctx context.Context, s *specimen, buf []byte) string {
	if s.kind == "short" {
		client = c.fresh
	}
	req, err := http.NewRequestWithContext(ctx, "GET", "https://app.test"+s.path, nil)
	if err != nil {
		panic(err)
	}
	resp, err := client.Do(req)
	if err != nil {
		return "transport"
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 || resp.Proto != "HTTP/1.1" || resp.TLS == nil || resp.TLS.Version != tls.VersionTLS13 {
		return "protocol"
	}
	if resp.TLS.DidResume {
		c.resumed.Add(1)
		return "tls_resume"
	}
	// Require a clean end of body as well as a byte match. UnexpectedEOF
	// can indicate a truncated response even after the expected bytes.
	if resp.ContentLength >= 0 && resp.ContentLength != int64(len(s.body)) {
		return "body"
	}
	for n := 0; ; {
		read, err := resp.Body.Read(buf[n : len(s.body)+1])
		n += read
		if n > len(s.body) {
			return "body"
		}
		if err != nil {
			if err != io.EOF || !bytes.Equal(buf[:n], s.body) {
				return "body"
			}
			break
		}
	}
	return ""
}

// Gate only the wait for a reusable connection. While the pool is cold,
// Transport can start a speculative TLS dial for every outstanding request.
// Return the permit as soon as the connection is assigned, before writing
// the request. This is neither a cap on active requests nor a preflight.
// Fresh TLS and 64-slot closed traffic retain their original transport path.
func (w *slot) fetch(c *clients, ctx context.Context, s *specimen) string {
	if w.bounded {
		return c.fetchVia(c.bounded, ctx, s, w.buf)
	}
	if w.acquisitions == nil || s.kind == "short" {
		return c.fetch(ctx, s, w.buf)
	}
	started := time.Now()
	ctx, cancel := context.WithTimeout(ctx, c.normal.Timeout)
	defer cancel()
	acquired := false
	select {
	case w.acquisitions <- struct{}{}:
		acquired = true
	case <-ctx.Done():
	}
	wait := time.Since(started)
	w.waitTotal += wait
	w.waitMax = max(w.waitMax, wait)
	w.waited++
	if !acquired {
		return "acquire_timeout"
	}
	var once sync.Once
	release := func() { once.Do(func() { <-w.acquisitions }) }
	// A transport error may occur without GotConn; transparent retries can
	// invoke it multiple times. Each acquisition must release exactly once.
	defer release()
	trace := &httptrace.ClientTrace{GotConn: func(httptrace.GotConnInfo) { release() }}
	return c.fetch(httptrace.WithClientTrace(ctx, trace), s, w.buf)
}

// The callbacks may run concurrently, on retries, or after a request has
// ended. Give each request its own monotonic timestamps. Use assignment to
// a connection instead of dial hooks, as a speculative dial may outlive
// the request or be used by a different worker.
type marks struct {
	conn, first atomic.Int64
}

func (m *marks) attach(ctx context.Context, start time.Time) context.Context {
	return httptrace.WithClientTrace(ctx, &httptrace.ClientTrace{
		GotConn:              func(httptrace.GotConnInfo) { m.conn.CompareAndSwap(0, time.Since(start).Nanoseconds()) },
		GotFirstResponseByte: func() { m.first.CompareAndSwap(0, time.Since(start).Nanoseconds()) },
	})
}

// Keep one example per largest stage and the valid responses spanning
// the first queue overflow. Memory does not grow with request count.
type span struct {
	Seq      int    `json:"seq"`
	Kind     string `json:"kind"`
	Due      int64  `json:"due_us"`
	Dispatch int64  `json:"dispatch_us"`
	Begin    int64  `json:"begin_us"`
	Conn     int64  `json:"assigned_us"`
	First    int64  `json:"first_byte_us"`
	End      int64  `json:"verified_us"`
}

type stageTrace struct {
	overflow          *atomic.Int64
	blocked           *span
	longest           [6]span
	conn, first, body timings
	complete          int
}

func (s span) stages() [6]int64 {
	return [6]int64{s.Dispatch - s.Due, s.Begin - s.Dispatch, s.Conn - s.Begin, s.First - s.Conn, s.End - s.First, s.End - s.Begin}
}

func (t *stageTrace) record(a arrival, kind string, begin, end time.Duration, m *marks) {
	conn, first := time.Duration(m.conn.Load()), time.Duration(m.first.Load())
	if conn == 0 || conn < begin || first < conn || first > end {
		return
	}
	t.complete++
	t.conn.add(conn - begin)
	t.first.add(first - conn)
	t.body.add(end - first)
	s := span{a.seq, kind, a.due.Microseconds(), a.dispatch.Microseconds(), begin.Microseconds(), conn.Microseconds(), first.Microseconds(), end.Microseconds()}
	for i, d := range s.stages() {
		if t.complete == 1 || d > t.longest[i].stages()[i] {
			t.longest[i] = s
		}
	}
	when := time.Duration(t.overflow.Load())
	if when > 0 && begin <= when && when <= end && t.blocked == nil {
		t.blocked = &s
	}
}

func stageReport(slots []slot) map[string]any {
	n := 0
	blocked := make([]span, 0, len(slots))
	longest := make(map[string]span)
	hist := map[string][]*timings{}
	for i := range slots {
		t := slots[i].trace
		n += t.complete
		if t.blocked != nil {
			blocked = append(blocked, *t.blocked)
		}
		if t.complete == 0 {
			continue
		}
		for j, k := range []string{"dispatch", "queue", "assign", "first_byte", "body", "request"} {
			s := t.longest[j]
			if old, ok := longest[k]; !ok || s.stages()[j] > old.stages()[j] {
				longest[k] = s
			}
		}
		hist["assign_"] = append(hist["assign_"], &t.conn)
		hist["first_byte_"] = append(hist["first_byte_"], &t.first)
		hist["body_"] = append(hist["body_"], &t.body)
	}
	out := map[string]any{"complete": n, "longest": longest, "first_overflow_us": slots[0].trace.overflow.Load() / 1000, "in_flight": blocked}
	for key, times := range hist {
		distribution(out, key, times, n)
	}
	return out
}

func (w *slot) execute(c *clients, ctx context.Context, samples []*specimen, start time.Time, a arrival, closed bool) {
	s := samples[a.seq%len(samples)]
	begin := time.Since(start)
	if closed {
		a.due, a.dispatch = begin, begin
	}
	var m *marks
	if w.trace != nil {
		m = &marks{}
		ctx = m.attach(ctx, start)
	}
	failure := w.fetch(c, ctx, s)
	end := time.Since(start)
	w.attempts++
	if failure != "" {
		w.failures[failure]++
		return
	}
	if w.trace != nil {
		w.trace.record(a, s.kind, begin, end, m)
	}
	w.valid++
	w.counts[s.kind]++
	if s.kind == "static" {
		w.sizes[len(s.body)]++
	}
	w.total.add(end - a.due)
	w.request.add(end - begin)
	w.backlog.add(begin - a.due)
	w.dispatch.add(a.dispatch - a.due)
	w.queue.add(begin - a.dispatch)
}

func cpu() float64 {
	var u syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &u); err != nil {
		panic(err)
	}
	return float64(u.Utime.Nano()+u.Stime.Nano()) / 1e9
}

func pace(p profile, start time.Time, jobs chan<- arrival, overflow *atomic.Int64) (missed, late, first, last int) {
	first, last = -1, -1
	for i := 0; i < p.rate*p.seconds; i++ {
		due := time.Duration(i) * time.Second / time.Duration(p.rate)
		if p.mode == "sleep" {
			if d := due - time.Since(start); d > 0 {
				time.Sleep(d)
			}
		} else {
			for time.Since(start) < due {
			}
		}
		dispatched := time.Since(start)
		if dispatched-due >= time.Second/time.Duration(p.rate) {
			late++
		}
		select {
		case jobs <- arrival{due, dispatched, i}:
		default:
			if missed == 0 {
				first = i
				if overflow != nil {
					overflow.Store(time.Since(start).Nanoseconds())
				}
			}
			last = i
			missed++
		}
	}
	close(jobs)
	return
}

func run(c *clients, cat catalog, p profile) map[string]any {
	samples := cat.workloads[p.workload]
	closed := p.mode == "closed"
	duration := time.Duration(p.seconds) * time.Second
	jobs := make(chan arrival, p.slots)
	var acquisitions chan struct{}
	openCap := 0
	if !closed && p.workload != "short" {
		switch c.policy {
		case "load-bounded":
			openCap = openConnectionCap
		case "load":
			acquisitions = make(chan struct{}, acquisitionLimit)
		}
	}
	var overflow *atomic.Int64
	if c.policy == "load-trace" {
		overflow = &atomic.Int64{}
	}
	launch := make(chan struct{})
	slots := make([]slot, p.slots)
	var ready, done sync.WaitGroup
	ready.Add(p.slots)
	done.Add(p.slots)
	trace := &httptrace.ClientTrace{GotConn: func(info httptrace.GotConnInfo) {
		if info.Reused {
			c.reused.Add(1)
		}
	}}
	ctx := httptrace.WithClientTrace(context.Background(), trace)
	var start time.Time
	for i := range slots {
		w := &slots[i]
		if overflow != nil {
			w.trace = &stageTrace{overflow: overflow}
		}
		w.acquisitions = acquisitions
		w.bounded = openCap != 0
		w.counts = make(map[string]int)
		w.failures = make(map[string]int)
		w.sizes = make(map[int]int)
		w.buf = make([]byte, maxBody+1)
		go func(index int) {
			defer done.Done()
			ready.Done()
			<-launch
			if closed {
				for j := index; time.Since(start) < duration; j++ {
					w.execute(c, ctx, samples, start, arrival{seq: j}, true)
				}
			} else {
				for a := range jobs {
					w.execute(c, ctx, samples, start, a, false)
				}
			}
		}(i)
	}
	ready.Wait()
	tcp, reused, resumed := c.tcp.Load(), c.reused.Load(), c.resumed.Load()
	if p.mode == "spin" {
		runtime.LockOSThread()
	}
	used := cpu()
	start = time.Now()
	close(launch)
	missed, late, first, last := 0, 0, -1, -1
	if !closed {
		missed, late, first, last = pace(p, start, jobs, overflow)
		if p.mode == "spin" {
			runtime.UnlockOSThread()
		}
		time.Sleep(duration - time.Since(start))
	}
	done.Wait()
	elapsed := time.Since(start).Seconds()
	consumed := cpu() - used
	counts := make(map[string]int)
	sizes := make(map[int]int)
	failures := make(map[string]int)
	valid, attempts := 0, 0
	var waitTotal, waitMax time.Duration
	waited := 0
	hist := map[string][]*timings{}
	for i := range slots {
		w := &slots[i]
		waitTotal += w.waitTotal
		waitMax = max(waitMax, w.waitMax)
		waited += w.waited
		valid += w.valid
		attempts += w.attempts
		for k, v := range w.counts {
			counts[k] += v
		}
		for k, v := range w.sizes {
			sizes[k] += v
		}
		for k, v := range w.failures {
			failures[k] += v
		}
		for label, t := range map[string]*timings{"": &w.total, "request_": &w.request, "backlog_": &w.backlog, "dispatch_": &w.dispatch, "queue_": &w.queue} {
			hist[label] = append(hist[label], t)
		}
	}
	out := map[string]any{
		"mode": p.mode, "workload": p.workload, "rate": p.rate, "slots": p.slots,
		"valid": valid, "scheduled": attempts + missed, "started": attempts, "errors": attempts + missed - valid,
		"open_conn_cap": openCap, "acquisition_limit": cap(acquisitions), "first_missed_seq": first, "last_missed_seq": last,
		"acquire_wait_mean_us": float64(waitTotal.Nanoseconds()) / 1000 / float64(max(1, waited)),
		"acquire_wait_max_us":  waitMax.Microseconds(),
		"late_dispatches":      late, "missed": missed, "seconds": elapsed, "rps": float64(valid) / elapsed, "client_cores": consumed / elapsed,
		"new_tcp": c.tcp.Load() - tcp, "reused": c.reused.Load() - reused, "tls_resumed": c.resumed.Load() - resumed,
		"counts": counts, "static_sizes": sizes, "failures": failures,
	}
	if overflow != nil {
		out["trace"] = stageReport(slots)
	}
	for label, t := range hist {
		distribution(out, label, t, valid)
	}
	return out
}

func private(raw string) (string, error) {
	ip := net.ParseIP(raw)
	if ip == nil || ip.To4() == nil || !ip.IsPrivate() {
		return "", errors.New("private IPv4 address required")
	}
	return ip.String(), nil
}

func main() {
	if len(os.Args) == 2 && (os.Args[1] == "origin" || os.Args[1] == "container") {
		if err := serve(os.Args[1], ""); err != nil {
			panic(err)
		}
		return
	}
	if len(os.Args) != 3 || (os.Args[1] != "load" && os.Args[1] != "load-legacy" && os.Args[1] != "load-trace" && os.Args[1] != "load-bounded" && os.Args[1] != "direct") {
		panic("expected origin, container, direct IP, load IP, load-bounded IP, load-trace IP or load-legacy IP")
	}
	ip, err := private(os.Args[2])
	if err != nil {
		panic(err)
	}
	if os.Args[1] == "direct" {
		if err := serve("direct", ip); err != nil {
			panic(err)
		}
		return
	}
	runtime.GOMAXPROCS(12)
	b, err := os.ReadFile("default.crt")
	if err != nil {
		panic(err)
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(b) {
		panic("invalid synthetic certificate")
	}
	c := newClients(ip, roots)
	c.policy = os.Args[1]
	cat := fixtures()
	fmt.Println("ready")
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		p, e := parse(in.Text(), cat)
		if e != nil {
			panic(e)
		}
		if (p.seconds > 60 && c.policy != "load-trace") || (c.policy == "load-trace" && (p.mode != "spin" || p.workload != "mix" || p.rate != 5000)) {
			panic("extended durations require load-trace with spin mix 5000")
		}
		if e = json.NewEncoder(os.Stdout).Encode(run(c, cat, p)); e != nil {
			panic(e)
		}
	}
	if err = in.Err(); err != nil {
		panic(err)
	}
}
