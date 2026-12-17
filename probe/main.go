// Command zakura-probe is a small exec probe for zakurad's JSON-RPC endpoint.
//
// It replaces shell + curl probes in images that have neither (distroless).
//
//	zakura-probe live  [-rpc 127.0.0.1:8232] [-timeout 10s]
//	zakura-probe ready [-rpc 127.0.0.1:8232] [-timeout 5s] [-max-lag 5]
//	                   [-peers <dns name>] [-peer-port <port>] [-peer-timeout 3s]
//
// live:  getblockcount answers with a numeric result.
// ready: getblockchaininfo answers with "blocks" and "headers", and headers - blocks
//
//	<= max-lag. With -peers, every IPv4 address of that name is asked for
//	getblockcount (unanswered peers are ignored) and the local height must be
//	within max-lag of the best one.
//
// Exit status: 0 healthy, 1 unhealthy, 2 usage error. The reason is printed on
// stdout, which Kubernetes records in the probe failure event.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"sort"
	"strconv"
	"sync"
	"time"
)

const (
	exitOK        = 0
	exitUnhealthy = 1
	exitUsage     = 2

	// Largest response body read; getblockchaininfo is a few KiB.
	maxBody = 1 << 20
)

type rpcResponse struct {
	Result json.RawMessage `json:"result"`
	Error  json.RawMessage `json:"error"`
}

type chainInfo struct {
	Blocks  *int64 `json:"blocks"`
	Headers *int64 `json:"headers"`
}

// call sends one JSON-RPC 1.0 request without params and returns its result.
func call(ctx context.Context, client *http.Client, addr, method string) (json.RawMessage, error) {
	body := fmt.Sprintf(`{"jsonrpc":"1.0","id":"probe","method":%q,"params":[]}`, method)
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, "http://"+addr+"/", bytes.NewBufferString(body))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "text/plain")
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, maxBody))
	if err != nil {
		return nil, err
	}
	var r rpcResponse
	if err := json.Unmarshal(raw, &r); err != nil {
		return nil, fmt.Errorf("%s: HTTP %d, invalid JSON-RPC response", method, resp.StatusCode)
	}
	if len(r.Error) > 0 && string(r.Error) != "null" {
		return nil, fmt.Errorf("%s: error %s", method, r.Error)
	}
	if len(r.Result) == 0 || string(r.Result) == "null" {
		return nil, fmt.Errorf("%s: HTTP %d, no result", method, resp.StatusCode)
	}
	return r.Result, nil
}

func blockCount(ctx context.Context, client *http.Client, addr string) (int64, error) {
	res, err := call(ctx, client, addr, "getblockcount")
	if err != nil {
		return 0, err
	}
	n, err := strconv.ParseInt(string(res), 10, 64)
	if err != nil {
		return 0, fmt.Errorf("getblockcount: non-numeric result %.40s", res)
	}
	return n, nil
}

func chainHeights(ctx context.Context, client *http.Client, addr string) (blocks, headers int64, err error) {
	res, err := call(ctx, client, addr, "getblockchaininfo")
	if err != nil {
		return 0, 0, err
	}
	var info chainInfo
	if err := json.Unmarshal(res, &info); err != nil {
		return 0, 0, errors.New("getblockchaininfo: result is not an object")
	}
	if info.Blocks == nil || info.Headers == nil {
		return 0, 0, errors.New("getblockchaininfo: blocks or headers missing")
	}
	return *info.Blocks, *info.Headers, nil
}

// bestPeerHeight asks every IPv4 address of name for its height, in parallel,
// and returns the highest answer (or -1 when no peer answered).
func bestPeerHeight(name, port string, timeout time.Duration) int64 {
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	ips, err := net.DefaultResolver.LookupIP(ctx, "ip4", name)
	if err != nil {
		return -1
	}
	uniq := map[string]bool{}
	for _, ip := range ips {
		uniq[ip.String()] = true
	}
	addrs := make([]string, 0, len(uniq))
	for a := range uniq {
		addrs = append(addrs, a)
	}
	sort.Strings(addrs)

	client := &http.Client{Timeout: timeout}
	var (
		mu   sync.Mutex
		best int64 = -1
		wg   sync.WaitGroup
	)
	for _, ip := range addrs {
		wg.Add(1)
		go func(ip string) {
			defer wg.Done()
			pctx, pcancel := context.WithTimeout(context.Background(), timeout)
			defer pcancel()
			h, err := blockCount(pctx, client, net.JoinHostPort(ip, port))
			if err != nil {
				return
			}
			mu.Lock()
			if h > best {
				best = h
			}
			mu.Unlock()
		}(ip)
	}
	wg.Wait()
	return best
}

func live(args []string) int {
	fs := flag.NewFlagSet("live", flag.ContinueOnError)
	rpc := fs.String("rpc", "127.0.0.1:8232", "zakurad JSON-RPC host:port")
	timeout := fs.Duration("timeout", 10*time.Second, "request timeout")
	if err := fs.Parse(args); err != nil {
		return exitUsage
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	h, err := blockCount(ctx, &http.Client{Timeout: *timeout}, *rpc)
	if err != nil {
		fmt.Println("not live:", err)
		return exitUnhealthy
	}
	fmt.Println("live: height", h)
	return exitOK
}

func ready(args []string) int {
	fs := flag.NewFlagSet("ready", flag.ContinueOnError)
	rpc := fs.String("rpc", "127.0.0.1:8232", "zakurad JSON-RPC host:port")
	timeout := fs.Duration("timeout", 5*time.Second, "local request timeout")
	maxLag := fs.Int64("max-lag", 5, "largest allowed lag in blocks (headers and peers)")
	peers := fs.String("peers", "", "DNS name whose IPv4 addresses are sibling nodes (optional)")
	peerPort := fs.String("peer-port", "", "JSON-RPC port of the siblings (default: port of -rpc)")
	peerTimeout := fs.Duration("peer-timeout", 3*time.Second, "per-sibling request timeout")
	if err := fs.Parse(args); err != nil {
		return exitUsage
	}
	if *maxLag < 0 {
		fmt.Println("-max-lag must be >= 0")
		return exitUsage
	}

	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	blocks, headers, err := chainHeights(ctx, &http.Client{Timeout: *timeout}, *rpc)
	if err != nil {
		fmt.Println("not ready:", err)
		return exitUnhealthy
	}
	if headers-blocks > *maxLag {
		fmt.Printf("not ready: blocks %d, headers %d\n", blocks, headers)
		return exitUnhealthy
	}

	if *peers != "" {
		port := *peerPort
		if port == "" {
			_, p, err := net.SplitHostPort(*rpc)
			if err != nil {
				fmt.Println("invalid -rpc:", err)
				return exitUsage
			}
			port = p
		}
		if best := bestPeerHeight(*peers, port, *peerTimeout); best-blocks > *maxLag {
			fmt.Printf("behind siblings: %d vs %d\n", blocks, best)
			return exitUnhealthy
		}
	}
	fmt.Printf("ready: blocks %d, headers %d\n", blocks, headers)
	return exitOK
}

func usage() int {
	fmt.Fprintln(os.Stderr, "usage: zakura-probe live|ready [flags] (zakura-probe <cmd> -h for flags)")
	return exitUsage
}

func run(args []string) int {
	if len(args) < 1 {
		return usage()
	}
	switch args[0] {
	case "live":
		return live(args[1:])
	case "ready":
		return ready(args[1:])
	default:
		return usage()
	}
}

func main() {
	os.Exit(run(os.Args[1:]))
}
