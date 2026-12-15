// Closed-loop supplement for an isolated pair. Never target public IPs.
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
	"os"
	"runtime"
	"sort"
	"sync"
	"syscall"
	"time"
)

const slots = 64

func cpu() float64 {
	var u syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &u); err != nil {
		panic(err)
	}
	return float64(u.Utime.Nano()+u.Stime.Nano()) / 1e9
}

func run(client *http.Client, body []byte, seconds int) map[string]any {
	var times [slots][]int64
	var failures [slots]int
	var group sync.WaitGroup
	c := cpu()
	start := time.Now()
	end := start.Add(time.Duration(seconds) * time.Second)
	for i := range times {
		group.Add(1)
		go func(n int) {
			defer group.Done()
			for time.Now().Before(end) {
				t := time.Now()
				r, err := client.Get("https://app.test/")
				if err != nil {
					failures[n]++
					continue
				}
				b, err := io.ReadAll(io.LimitReader(r.Body, 1025))
				r.Body.Close()
				if err != nil || r.StatusCode != 200 || r.Proto != "HTTP/1.1" || !bytes.Equal(b, body) {
					failures[n]++
					continue
				}
				times[n] = append(times[n], time.Since(t).Microseconds())
			}
		}(i)
	}
	group.Wait()
	elapsed := time.Since(start).Seconds()
	consumed := cpu() - c
	var samples []int64
	errors := 0
	for n, t := range times {
		samples = append(samples, t...)
		errors += failures[n]
	}
	sort.Slice(samples, func(i, j int) bool { return samples[i] < samples[j] })
	out := map[string]any{"valid": len(samples), "errors": errors, "seconds": elapsed, "slots": slots, "client_cores": consumed / elapsed, "rps": float64(len(samples)) / elapsed}
	if len(samples) > 0 {
		for _, q := range []int{50, 95, 99} {
			out[fmt.Sprintf("p%d_us", q)] = samples[(len(samples)*q+99)/100-1]
		}
	}
	return out
}

func read(name string) []byte {
	b, err := os.ReadFile(name)
	if err != nil {
		panic(err)
	}
	return b
}
func main() {
	if len(os.Args) != 2 {
		panic("expected private fixture IP")
	}
	ip := net.ParseIP(os.Args[1])
	if ip.To4() == nil || !ip.IsPrivate() {
		panic("private IPv4 only")
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(read("default.crt")) {
		panic("bad certificate")
	}
	expected := read("body")
	if !bytes.Equal(expected, make([]byte, 1024)) {
		panic("bad fixture")
	}
	runtime.GOMAXPROCS(12)
	dial := net.Dialer{Timeout: time.Second}
	client := &http.Client{Timeout: 2 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }, Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return dial.DialContext(ctx, "tcp", net.JoinHostPort(ip.String(), "18443"))
		},
		TLSClientConfig: &tls.Config{RootCAs: roots, ServerName: "app.test", MinVersion: tls.VersionTLS13}, DisableCompression: true, MaxIdleConnsPerHost: slots, MaxConnsPerHost: slots,
	}}
	fmt.Println("ready")
	s := bufio.NewScanner(os.Stdin)
	for s.Scan() {
		var secs int
		if _, err := fmt.Sscan(s.Text(), &secs); err != nil || (secs != 3 && secs != 15) {
			panic("expected 3 or 15 seconds")
		}
		if err := json.NewEncoder(os.Stdout).Encode(run(client, expected, secs)); err != nil {
			panic(err)
		}
	}
	if err := s.Err(); err != nil {
		panic(err)
	}
}
