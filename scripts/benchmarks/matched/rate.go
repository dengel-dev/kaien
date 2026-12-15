// Fixed-rate TLS probe for the separate, private load guest.
// Each line on stdin requests a window. Scheduled-to-completion latency
// includes client backlog. Overloaded clients must not hide missed requests.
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
func run(client *http.Client, url string, expected []byte, rate, secs int) map[string]any {
	if rate < 1 || rate > 100000 || secs < 1 || secs > 60 {
		panic("invalid window")
	}
	const workers = 32
	slots := make(chan time.Time, workers)
	samples := make([][]int64, workers)
	var wg sync.WaitGroup
	for i := range samples {
		wg.Add(1)
		go func(n int) {
			defer wg.Done()
			for scheduled := range slots {
				resp, err := client.Get(url)
				if err != nil {
					continue
				}
				body, err := io.ReadAll(io.LimitReader(resp.Body, int64(len(expected)+1)))
				resp.Body.Close()
				if err == nil && resp.StatusCode == 200 && resp.Proto == "HTTP/1.1" && bytes.Equal(body, expected) {
					samples[n] = append(samples[n], time.Since(scheduled).Microseconds())
				}
			}
		}(i)
	}
	missed := 0
	c := cpu()
	start := time.Now()
	for i := 0; i < rate*secs; i++ {
		scheduled := start.Add(time.Duration(i) * time.Second / time.Duration(rate))
		if wait := time.Until(scheduled); wait > 0 {
			time.Sleep(wait)
		}
		select {
		case slots <- scheduled:
		default:
			missed++
		}
	}
	close(slots)
	time.Sleep(time.Until(start.Add(time.Duration(secs) * time.Second)))
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	consumed := cpu() - c
	var data []int64
	for _, part := range samples {
		data = append(data, part...)
	}
	sort.Slice(data, func(i, j int) bool { return data[i] < data[j] })
	out := map[string]any{"rate": rate, "scheduled": rate * secs, "valid": len(data), "missed": missed, "errors": rate*secs - len(data), "seconds": elapsed, "client_cores": consumed / elapsed}
	if len(data) > 0 {
		for _, p := range []int{50, 95, 99} {
			out[fmt.Sprintf("p%d_us", p)] = data[(len(data)*p+99)/100-1]
		}
	}
	return out
}
func main() {
	runtime.GOMAXPROCS(2)
	image := len(os.Args) == 4 && os.Args[3] == "image"
	if len(os.Args) < 2 || (len(os.Args) > 3 && !image) {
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
	dial := net.Dialer{Timeout: time.Second}
	client := &http.Client{Timeout: 2 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }, Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return dial.DialContext(ctx, "tcp", net.JoinHostPort(ip.String(), port))
		},
		TLSClientConfig: &tls.Config{RootCAs: roots, ServerName: "app.test", MinVersion: tls.VersionTLS13}, DisableCompression: true, MaxIdleConnsPerHost: 32, MaxConnsPerHost: 32,
	}}
	url := "https://app.test/"
	expected := read("body")
	if len(expected) != 1024 {
		panic("bad reference")
	}
	if image {
		url += "logo.png"
		expected = read("logo.png")
		if len(expected) != 63716 {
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
		if err := json.NewEncoder(os.Stdout).Encode(run(client, url, expected, rate, secs)); err != nil {
			panic(err)
		}
	}
	if err := in.Err(); err != nil {
		panic(err)
	}
}
