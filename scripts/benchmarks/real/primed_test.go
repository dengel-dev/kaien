package main

import (
	"context"
	"crypto/x509"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
)

func primeFixture(t *testing.T, good bool) (*http.Client, *poolProbe) {
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if good {
			fmt.Fprintf(w, "%01024d", 1)
		} else {
			fmt.Fprintf(w, "%01024d", 2)
		}
	}))
	t.Cleanup(server.Close)
	host, port, err := net.SplitHostPort(server.Listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	roots := x509.NewCertPool()
	roots.AddCert(server.Certificate())
	c := makeClient(net.ParseIP(host), port, roots)
	t.Cleanup(c.CloseIdleConnections)
	tr := c.Transport.(*http.Transport)
	tr.TLSClientConfig.ServerName = host
	return c, trackPool(c)
}

func TestPrimeWithWarmSocket(t *testing.T) {
	client, p := primeFixture(t, true)
	url := "https://app.test/"
	bodies := [][]byte{[]byte(fmt.Sprintf("%01024d", 1))}
	resp, err := client.Get(url)
	if err != nil || !valid(resp, bodies) {
		t.Fatal("warm-up failed")
	}
	row := p.prime(client, url, bodies)
	if row["primed"] != true || row["distinct"] != workers || row["valid"] != workers || row["fresh"] != workers-1 || row["reused"] != 1 || row["errors"] != 0 || row["retries"] != 0 {
		t.Fatal(row)
	}
	if p.countReused() != 0 {
		t.Fatal("priming counted as reuse")
	}
	window := p.measure(client, url, bodies, 10, 1)
	d := window["diagnostics"].(map[string]any)
	if d["primed_reused"].(int) < 1 || d["primed_reused"].(int) > 10 || d["fresh_dials"] != int64(0) || window["valid"] != 10 {
		t.Fatal(window)
	}
}

func TestPrimeRejectsWrongBody(t *testing.T) {
	client, p := primeFixture(t, false)
	row := p.prime(client, "https://app.test/", [][]byte{[]byte(fmt.Sprintf("%01024d", 1))})
	if row["primed"] != false || row["valid"] != 0 || row["errors"] != workers || row["invalid_responses"] != workers {
		t.Fatal(row)
	}
}

func TestPrimeReportsFailuresBeforeGotConn(t *testing.T) {
	client, p := primeFixture(t, true)
	client.Transport.(*http.Transport).DialContext = func(context.Context, string, string) (net.Conn, error) {
		return nil, io.ErrUnexpectedEOF
	}
	row := p.prime(client, "https://app.test/", [][]byte{make([]byte, 1024)})
	if row["primed"] != false || row["held"] != 0 || row["transport_errors"] != workers || row["valid"] != 0 {
		t.Fatal(row)
	}
}

func TestPrimeClosedPoolDoesNotCountReplacementConnections(t *testing.T) {
	client, p := primeFixture(t, true)
	bodies := [][]byte{[]byte(fmt.Sprintf("%01024d", 1))}
	row := p.prime(client, "https://app.test/", bodies)
	if row["primed"] != true {
		t.Fatal(row)
	}
	client.CloseIdleConnections()
	window := p.measure(client, "https://app.test/", bodies, 10, 1)
	d := window["diagnostics"].(map[string]any)
	if d["primed_reused"] != 0 || d["fresh_dials"].(int64) < 1 || window["valid"] != 10 {
		t.Fatal(window)
	}
}
