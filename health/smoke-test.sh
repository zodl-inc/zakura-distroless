#!/usr/bin/env bash
# Checks the image given as $1: contents, endpoints against a fake node, sibling lookup by DNS
# name, and a clean stop.
set -euo pipefail
image=$1
net=zakura-health-test
cleanup() { docker rm -f zh-test zh-node zh-sibling >/dev/null 2>&1 || true; docker network rm "$net" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

test "$(docker inspect -f '{{.Config.User}}' "$image")" = 65532:65532
docker create --name zh-test "$image" >/dev/null
if docker export zh-test | tar -t | grep -E '(^|/)(sh|bash|busybox|apt|dpkg|curl|ld-linux[^/]*|libc\.so[^/]*)$'; then
  echo "unexpected files in the image" >&2; exit 1
fi
docker rm zh-test >/dev/null

docker network create "$net" >/dev/null
# A fake node: blocks = headers = $2.
node() {
  docker run -d --name "$1" --network "$net" --network-alias "$1" python:3.13-alpine python -c "
import http.server, json
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(s):
        m = json.loads(s.rfile.read(int(s.headers['content-length'])))['method']
        r = $2 if m == 'getblockcount' else {'blocks': $2, 'headers': $2}
        b = json.dumps({'result': r, 'error': None}).encode()
        s.send_response(200); s.send_header('content-length', str(len(b))); s.end_headers(); s.wfile.write(b)
http.server.ThreadingHTTPServer(('0.0.0.0', 8232), H).serve_forever()" >/dev/null
}
expect() {
  local got
  for _ in {1..20}; do
    got=$(docker exec zh-node python -c "
import urllib.request, urllib.error
try: r = urllib.request.urlopen('http://127.0.0.1:8081$1', timeout=15)
except urllib.error.HTTPError as e: r = e
except OSError: print('down'); raise SystemExit
print(r.status, r.read().decode().strip())")
    if [[ $got == "$2"* ]]; then echo "$1: $got"; return 0; fi
    sleep 1
  done
  echo "$1: got '$got', want '$2'" >&2; return 1
}
node zh-node 100
node zh-sibling 200
# In the network namespace of the node, like a container of the same pod.
docker run -d --name zh-test --network container:zh-node --read-only --cap-drop ALL \
  "$image" --peers zh-sibling >/dev/null
expect /live "200 live: block 100"
expect /ready "503 behind siblings: 100 vs 200"
docker rm -f zh-sibling >/dev/null
expect /ready "200 ready: blocks 100, headers 100, no sibling answered"
docker stats --no-stream --format 'memory {{.MemUsage}}' zh-test
start=$(date +%s); docker stop -t 10 zh-test >/dev/null
(( $(date +%s) - start < 5 ))
test "$(docker inspect -f '{{.State.ExitCode}}' zh-test)" = 0
docker logs zh-test
echo "smoke test passed"
