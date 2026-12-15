// Closed-loop TLS client for the isolated fixture. Uses Go's standard library.
package main

import (
	"bytes"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"runtime"
	"sync"
	"syscall"
	"time"
)

const concurrency = 16

type Counts struct {
	Latency map[int64]int  `json:"latency_us"`
	Errors  map[string]int `json:"errors"`
	Success int            `json:"success"`
}

func counts() Counts {
	return Counts{Latency: make(map[int64]int), Errors: make(map[string]int)}
}

func cpu() float64 {
	var ru syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &ru); err != nil {
		panic(err)
	}
	return float64(ru.Utime.Nano()+ru.Stime.Nano()) / 1e9
}

func worker(client *http.Client, expected []byte, end time.Time, result *Counts, group *sync.WaitGroup) {
	defer group.Done()
	for time.Now().Before(end) {
		req, _ := http.NewRequest("GET", "https://127.0.0.1/", nil)
		req.Host = "app.test"
		t := time.Now()
		res, err := client.Do(req)
		if err != nil {
			result.Errors["transport"]++
			continue
		}
		body, err := io.ReadAll(io.LimitReader(res.Body, 4096))
		res.Body.Close()
		elapsed := time.Since(t).Microseconds()
		switch {
		case err != nil:
			result.Errors["read"]++
		case res.StatusCode != 200:
			result.Errors[fmt.Sprint(res.StatusCode)]++
		case res.Proto != "HTTP/1.1":
			result.Errors["protocol"]++
		case !bytes.Equal(body, expected):
			result.Errors["body"]++
		default:
			result.Latency[elapsed]++
			result.Success++
		}
	}
}

func file(path string) []byte {
	b, err := os.ReadFile(path)
	if err != nil {
		panic(err)
	}
	return b
}

func main() {
	runtime.GOMAXPROCS(1)
	duration, err := time.ParseDuration(os.Args[1])
	if err != nil || duration < time.Second {
		panic("expected a duration of at least one second")
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(file("data/certs/default.crt")) {
		panic("missing local CA")
	}
	client := &http.Client{
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		Timeout:       2 * time.Second,
		Transport: &http.Transport{
			TLSClientConfig: &tls.Config{RootCAs: roots, ServerName: "app.test", MinVersion: tls.VersionTLS13},
			MaxConnsPerHost: concurrency, MaxIdleConnsPerHost: concurrency, DisableCompression: true,
		},
	}
	expected := file("data/body-3")
	var workers [concurrency]Counts
	var group sync.WaitGroup
	startCPU := cpu()
	start := time.Now()
	for i := range workers {
		workers[i] = counts()
		group.Add(1)
		go worker(client, expected, start.Add(duration), &workers[i], &group)
	}
	group.Wait()
	seconds := time.Since(start).Seconds()
	generatorCPU := cpu() - startCPU
	all := counts()
	for _, w := range workers {
		all.Success += w.Success
		for us, n := range w.Latency {
			all.Latency[us] += n
		}
		for label, n := range w.Errors {
			all.Errors[label] += n
		}
	}
	if err := json.NewEncoder(os.Stdout).Encode(map[string]any{
		"counts": all, "concurrency": concurrency, "seconds": seconds, "generator_cpu_seconds": generatorCPU,
	}); err != nil {
		panic(err)
	}
}
