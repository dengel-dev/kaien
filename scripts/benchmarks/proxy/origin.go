// Fixed byte fixture. Count accepted TCP sockets and requests independently of the proxy.
package main

import (
	"bufio"
	"fmt"
	"net"
	"net/http"
	"os"
	"sync/atomic"
	"time"
)

func main() {
	body, err := os.ReadFile("body")
	if err != nil || len(body) != 1024 {
		panic("missing 1024-byte fixture")
	}
	var logo []byte
	if len(os.Args) == 2 && os.Args[1] == "image" {
		logo, err = os.ReadFile("logo.png")
		if err != nil || len(logo) != 63716 {
			panic("missing PNG fixture")
		}
	}
	var requests, connections atomic.Uint64
	server := http.Server{Addr: "127.0.0.1:19000", IdleTimeout: 30 * time.Second,
		ConnState: func(_ net.Conn, s http.ConnState) {
			if s == http.StateNew {
				connections.Add(1)
			}
		},
		Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			requests.Add(1)
			if logo != nil && r.URL.Path == "/logo.png" {
				w.Header().Set("Content-Type", "image/png")
				w.Header().Set("Content-Length", fmt.Sprint(len(logo)))
				w.Header().Set("Cache-Control", "public, immutable, max-age=3600")
				w.Write(logo)
				return
			}
			w.Header().Set("Content-Type", "application/octet-stream")
			w.Header().Set("Cache-Control", "no-store")
			w.Write(body)
		})}
	listener, err := net.Listen("tcp", server.Addr)
	if err != nil {
		panic(err)
	}
	go func() { panic(server.Serve(listener)) }()
	fmt.Println("ready")
	s := bufio.NewScanner(os.Stdin)
	for s.Scan() {
		fmt.Printf(`{"requests":%d,"connections":%d}`+"\n", requests.Load(), connections.Load())
	}
}
