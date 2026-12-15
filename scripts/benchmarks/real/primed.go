// Optional connection-pool experiment. Build with build-primed.sh.
// Keep diagnostic.go and the ordinary probe independent of this file.
package main

import (
	"context"
	"crypto/tls"
	"net"
	"net/http"
	"net/http/httptrace"
	"sync"
	"sync/atomic"
	"time"
)

// Count encrypted bytes at the socket so the measured window still uses
// the standard TLS transport and only samples HTTP trace every 251 requests.
type measuredSocket struct {
	net.Conn
	readBytes, writtenBytes atomic.Int64
	closed                  atomic.Bool
}

func (s *measuredSocket) Read(p []byte) (int, error) {
	n, err := s.Conn.Read(p)
	s.readBytes.Add(int64(n))
	return n, err
}

func (s *measuredSocket) Write(p []byte) (int, error) {
	n, err := s.Conn.Write(p)
	s.writtenBytes.Add(int64(n))
	return n, err
}

func (s *measuredSocket) Close() error {
	s.closed.Store(true)
	return s.Conn.Close()
}

type poolProbe struct {
	dials     atomic.Int64
	attempted bool
	baseline  map[*measuredSocket][2]int64
}

func trackPool(client *http.Client) *poolProbe {
	pool := new(poolProbe)
	tr := client.Transport.(*http.Transport)
	dial := tr.DialContext
	tr.DialContext = func(ctx context.Context, network, addr string) (net.Conn, error) {
		c, err := dial(ctx, network, addr)
		if err != nil {
			return nil, err
		}
		pool.dials.Add(1)
		return &measuredSocket{Conn: c}, nil
	}
	return pool
}

type arrival struct {
	socket *measuredSocket
	reused bool
}

// Reserve one distinct connection per job until every participant has
// arrived or failed. The original client timeout still applies.
func primeOne(client *http.Client, url string, bodies [][]byte, arrived chan<- arrival, release <-chan struct{}, retries *atomic.Int32) (ok, failed bool) {
	var reported atomic.Bool
	trace := httptrace.ClientTrace{
		GotConn: func(info httptrace.GotConnInfo) {
			if !reported.CompareAndSwap(false, true) {
				retries.Add(1)
				return
			}
			tlsConn, yes := info.Conn.(*tls.Conn)
			var s *measuredSocket
			if yes {
				s, _ = tlsConn.NetConn().(*measuredSocket)
			}
			arrived <- arrival{s, info.Reused}
			<-release
		},
	}
	// A failure before GotConn must not strand the other participants.
	defer func() {
		if reported.CompareAndSwap(false, true) {
			arrived <- arrival{}
		}
	}()
	req, err := http.NewRequestWithContext(httptrace.WithClientTrace(context.Background(), &trace), http.MethodGet, url, nil)
	if err != nil {
		return false, true
	}
	resp, err := client.Do(req)
	if err != nil {
		return false, true
	}
	return valid(resp, bodies), false
}

func (p *poolProbe) prime(client *http.Client, url string, bodies [][]byte) map[string]any {
	if p.attempted || mode != "single" || len(bodies) != 1 || len(bodies[0]) != 1024 {
		panic("expected at most one single-body prime")
	}
	p.attempted = true
	arrived := make(chan arrival, workers)
	release := make(chan struct{})
	held := map[*measuredSocket]bool{}
	var good, failed, retries atomic.Int32
	var wg sync.WaitGroup
	before := network()
	c := cpu()
	start := time.Now()
	for i := 0; i < workers; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			ok, bad := primeOne(client, url, bodies, arrived, release, &retries)
			if ok {
				good.Add(1)
			} else if bad {
				failed.Add(1)
			}
		}()
	}
	for i := 0; i < workers; i++ {
		a := <-arrived
		if a.socket != nil {
			held[a.socket] = a.reused
		}
	}
	reused, live := 0, 0
	for socket, old := range held {
		if old {
			reused++
		}
		if !socket.closed.Load() {
			live++
		}
	}
	barrier := time.Since(start)
	close(release)
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	consumed := cpu() - c
	netCounters := networkDelta(before, network())
	p.baseline = map[*measuredSocket][2]int64{}
	for socket := range held {
		if !socket.closed.Load() {
			p.baseline[socket] = [2]int64{socket.readBytes.Load(), socket.writtenBytes.Load()}
		}
	}
	validCount, transport, retryCount := int(good.Load()), int(failed.Load()), int(retries.Load())
	return map[string]any{
		"primed":   live == workers && validCount == workers && retryCount == 0 && len(p.baseline) == workers,
		"distinct": len(held), "held": live, "open_after": len(p.baseline), "reused": reused, "fresh": len(held) - reused,
		"scheduled": workers, "valid": validCount, "errors": workers - validCount, "transport_errors": transport, "invalid_responses": workers - validCount - transport,
		"retries": retryCount, "barrier_seconds": barrier.Seconds(), "seconds": elapsed, "client_cores": consumed / elapsed, "network": netCounters,
	}
}

func (p *poolProbe) countReused() int {
	count := 0
	for socket, baseline := range p.baseline {
		if socket.readBytes.Load()-baseline[0] >= 1024 && socket.writtenBytes.Load() > baseline[1] {
			count++
		}
	}
	return count
}

func (p *poolProbe) measure(client *http.Client, url string, bodies [][]byte, rate, secs int) map[string]any {
	before := p.dials.Load()
	out := run(client, url, bodies, rate, secs)
	d := out["diagnostics"].(map[string]any)
	d["fresh_dials"] = p.dials.Load() - before
	if p.baseline != nil {
		d["primed_reused"] = p.countReused()
		p.baseline = nil
	}
	return out
}
