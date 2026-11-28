// Loopback TLS-terminating proxy for the Web v1 browser fixture.
package main

import (
	"flag"
	"log"
	"net/http"
	"net/http/httputil"
	"net/url"
	"strconv"
	"time"
)

func main() {
	port := flag.Int("port", 0, "HTTPS listener port")
	upstream := flag.Int("upstream", 0, "Gateway HTTP port")
	cert := flag.String("cert", "", "fixture certificate")
	key := flag.String("key", "", "fixture private key")
	flag.Parse()

	gateway := &url.URL{Scheme: "http", Host: "127.0.0.1:" + strconv.Itoa(*upstream)}
	proxy := &httputil.ReverseProxy{
		Rewrite: func(request *httputil.ProxyRequest) {
			request.SetURL(gateway)
			request.Out.Host = request.In.Host
			request.SetXForwarded()
		},
	}
	server := &http.Server{
		Addr:              "127.0.0.1:" + strconv.Itoa(*port),
		Handler:           proxy,
		ReadHeaderTimeout: 5 * time.Second,
	}
	log.Fatal(server.ListenAndServeTLS(*cert, *key))
}
