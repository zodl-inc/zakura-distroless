package main

import (
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
)

// fakeNode answers getblockcount and getblockchaininfo like zakurad.
func fakeNode(t *testing.T, blocks, headers int64, broken bool) *httptest.Server {
	t.Helper()
	return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		var req struct{ Method string }
		if err := json.Unmarshal(body, &req); err != nil {
			http.Error(w, "bad", http.StatusBadRequest)
			return
		}
		if broken {
			fmt.Fprint(w, `{"result":null,"error":{"code":-28,"message":"warming up"},"id":"probe"}`)
			return
		}
		switch req.Method {
		case "getblockcount":
			fmt.Fprintf(w, `{"result":%d,"error":null,"id":"probe"}`, blocks)
		case "getblockchaininfo":
			fmt.Fprintf(w, `{"result":{"chain":"test","blocks":%d,"headers":%d},"error":null,"id":"probe"}`, blocks, headers)
		default:
			fmt.Fprint(w, `{"result":null,"error":{"code":-32601,"message":"Method not found"},"id":"probe"}`)
		}
	}))
}

func addr(s *httptest.Server) string { return s.Listener.Addr().String() }

func TestLive(t *testing.T) {
	ok := fakeNode(t, 100, 100, false)
	defer ok.Close()
	if got := run([]string{"live", "-rpc", addr(ok)}); got != exitOK {
		t.Fatalf("live on healthy node = %d", got)
	}
	bad := fakeNode(t, 0, 0, true)
	defer bad.Close()
	if got := run([]string{"live", "-rpc", addr(bad)}); got != exitUnhealthy {
		t.Fatalf("live on erroring node = %d", got)
	}
	if got := run([]string{"live", "-rpc", "127.0.0.1:1", "-timeout", "500ms"}); got != exitUnhealthy {
		t.Fatalf("live on closed port = %d", got)
	}
}

func TestLiveTimeout(t *testing.T) {
	slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(2 * time.Second)
	}))
	defer slow.Close()
	start := time.Now()
	if got := run([]string{"live", "-rpc", addr(slow), "-timeout", "200ms"}); got != exitUnhealthy {
		t.Fatalf("live on slow node = %d", got)
	}
	if time.Since(start) > time.Second {
		t.Fatalf("timeout not honoured: %s", time.Since(start))
	}
}

func TestReadyLag(t *testing.T) {
	cases := []struct {
		blocks, headers int64
		want            int
	}{
		{100, 100, exitOK},
		{100, 105, exitOK},
		{100, 106, exitUnhealthy},
	}
	for _, c := range cases {
		s := fakeNode(t, c.blocks, c.headers, false)
		if got := run([]string{"ready", "-rpc", addr(s)}); got != c.want {
			t.Errorf("ready blocks=%d headers=%d = %d, want %d", c.blocks, c.headers, got, c.want)
		}
		s.Close()
	}
}

func TestReadyMissingFields(t *testing.T) {
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprint(w, `{"result":{"chain":"test","blocks":5},"error":null}`)
	}))
	defer s.Close()
	if got := run([]string{"ready", "-rpc", addr(s)}); got != exitUnhealthy {
		t.Fatalf("ready without headers = %d", got)
	}
}

func TestReadyPeers(t *testing.T) {
	// The sibling listens on 127.0.0.1; "localhost" resolves to it.
	sibling := fakeNode(t, 200, 200, false)
	defer sibling.Close()
	_, port, _ := net.SplitHostPort(addr(sibling))

	behind := fakeNode(t, 190, 190, false)
	defer behind.Close()
	if got := run([]string{"ready", "-rpc", addr(behind), "-peers", "localhost", "-peer-port", port}); got != exitUnhealthy {
		t.Fatalf("ready 10 blocks behind sibling = %d", got)
	}

	close := fakeNode(t, 196, 196, false)
	defer close.Close()
	if got := run([]string{"ready", "-rpc", addr(close), "-peers", "localhost", "-peer-port", port}); got != exitOK {
		t.Fatalf("ready 4 blocks behind sibling = %d", got)
	}

	// Unanswered siblings and unresolvable names are ignored.
	if got := run([]string{"ready", "-rpc", addr(behind), "-peers", "localhost", "-peer-port", "1", "-peer-timeout", "300ms"}); got != exitOK {
		t.Fatalf("ready with silent sibling = %d", got)
	}
	if got := run([]string{"ready", "-rpc", addr(behind), "-peers", "no-such-host.invalid", "-peer-timeout", "300ms"}); got != exitOK {
		t.Fatalf("ready with unresolvable siblings = %d", got)
	}
}

func TestUsage(t *testing.T) {
	for _, args := range [][]string{nil, {"bogus"}, {"live", "-nope"}, {"ready", "-max-lag", "-1"}} {
		if got := run(args); got != exitUsage {
			t.Errorf("run(%q) = %d, want %d", args, got, exitUsage)
		}
	}
}
