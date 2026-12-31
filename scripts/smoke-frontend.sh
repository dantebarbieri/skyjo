#!/usr/bin/env bash
# Checks a running nginx with docker/nginx.conf the way the public proxy uses it: every address in
# the pages starts with /skyjo, and every request arrives with that prefix removed.
#   bash scripts/smoke-frontend.sh http://127.0.0.1:8090 [command that prints its logs]
# With the command, such as `docker logs frontend`, it also checks that no secret address is logged.
# That needs an nginx whose backend is down, so that requests fail.
set -euo pipefail
host=${1:?usage: smoke-frontend.sh http://host:port [log command]}
shift
base=/skyjo
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
  echo "smoke test: $*" >&2
  exit 1
}

# expect <path> <status> <content type prefix>
expect() {
  local got
  got=$(curl -sS -o "$work/body" -w '%{http_code} %{content_type}' "$host$1")
  case "$got" in
    "$2 $3"*) ;;
    *) fail "$1 answered '$got', expected '$2 $3'" ;;
  esac
}

# cached <path> <Cache-Control>
cached() {
  local got
  got=$(curl -sSI "$host$1" | tr -d '\r' | sed -n 's/^[Cc]ache-[Cc]ontrol: //p')
  [ "$got" = "$2" ] || fail "$1 is sent with Cache-Control '$got', expected '$2'"
}

curl -fsS -o /dev/null --retry 30 --retry-delay 1 --retry-all-errors "$host/"

expect / 200 text/html
cp "$work/body" "$work/index.html"
for path in /play/online /scorecard '/scorecard?id=3f2b8c1e-7a4d-4e0b-9c55-0d1f6a2b7e90' '/rooms/ABC234?x=1' /replay/3f2b8c1e-7a4d-4e0b-9c55-0d1f6a2b7e90 /party/3f2b8c1e-7a4d-4e0b-9c55-0d1f6a2b7e90; do
  expect "$path" 200 text/html
  cmp -s "$work/body" "$work/index.html" || fail "$path is not the app shell"
  cached "$path" no-cache
done

# The page of a shared replay is private, and says where its data is.
token=0123456789abcdef0123456789abcdef01234567
header() {
  curl -sSI "$host$1" | tr -d '\r' | sed -n "s/^$2: //Ip"
}
for path in "/shared/$token" "$base/shared/$token?x=1"; do
  expect "$path" 200 text/html
  cmp -s "$work/body" "$work/index.html" || fail "$path is not the app shell"
  cached "$path" no-store
  [ "$(header "$path" referrer-policy)" = no-referrer ] || fail "$path has no Referrer-Policy"
  [ "$(header "$path" x-content-type-options)" = nosniff ] || fail "$path has no X-Content-Type-Options"
  [ "$(header "$path" x-robots-tag)" = 'noindex, nofollow, noarchive' ] || fail "$path has no X-Robots-Tag"
  got=$(header "$path" link)
  [ "$got" = "<$base/api/shared/$token>; rel=\"alternate\"; type=\"application/json\"" ] || fail "$path has the Link '$got'"
done
for path in "/shared/${token}0" /shared/x "/shared/$token%0d%0aX-Evil:%20a" "/shared/$token/more"; do
  expect "$path" 200 text/html
  [ -z "$(header "$path" link)$(header "$path" x-evil)" ] || fail "$path has a header it should not have"
done

refs=$(grep -oE '(href|src)="/[^"]*' "$work/index.html" | sed -E 's/^[^"]*"//' | sort -u)
[ -n "$refs" ] || fail "the app shell refers to no files"
for ref in $refs; do
  case "$ref" in
    "$base"/*) ;;
    *) fail "the app shell refers to $ref, outside $base/" ;;
  esac
  case "$ref" in
    *.js) type= ;; # application/ or text/javascript, by nginx version
    *.css) type=text/css ;;
    *.webmanifest) type=application/manifest+json ;;
    *) type=image/ ;;
  esac
  expect "${ref#"$base"}" 200 "$type"
  case "$ref" in
    "$base"/assets/*) cached "${ref#"$base"}" 'public, max-age=31536000, immutable' ;;
    *) cached "${ref#"$base"}" no-cache ;;
  esac
done

expect /sw.js 200 ""
cached /sw.js no-cache
expect /assets/missing.js 404 text/html
expect /assets 200 text/html

# Opened directly, without a proxy that removes the prefix.
expect "$base/" 200 text/html
expect "$base/sw.js" 200 ""
location=$(curl -sSI "$host$base" | tr -d '\r' | sed -n 's/^[Ll]ocation: //p')
[ "$location" = "$base/" ] || fail "$base redirects to '$location'"

if [ $# -gt 0 ]; then
  # Each of these addresses, and the Referer, holds a word that must not be logged.
  answers() {
    local got
    got=$(curl -sS -o /dev/null -w '%{http_code}' -H "Referer: https://games.danteb.com$base/play?code=leak-referer" "${@:2}")
    [ "$got" = "$1" ] || fail "${*:2} answered $got, expected $1"
  }
  socket=(-H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==')
  answers 200 "$host/play?code=leak-query"
  answers 200 "$host/shared/leak-share?x=leak-query"
  answers 200 "$host$base/shared/leak-share"
  answers 200 "$host/%73hared/leak-share"
  answers 404 "$host/assets/missing.js?token=leak-query"
  answers 502 "${socket[@]}" "$host/api/rooms/ABC234/ws?token=leak-query"
  answers 502 "$host/api/shared/leak-share"
  head -c 2000000 /dev/zero >"$work/large"
  answers 413 -H 'Expect:' --data-binary "@$work/large" "$host/api/rooms?token=leak-query"
  answers 414 "$host/play?token=leak-query$(head -c 40000 /dev/zero | tr '\0' a)"
  answers 400 -H 'Host: a b' "$host/play?token=leak-query"

  sleep 1
  "$@" >"$work/log" 2>&1
  for line in '/api/rooms/ABC234/ws" 502' '/api/rooms" 413' '/api/shared/..." 502' "$base/shared/...\" 200"; do
    grep -qF "$line" "$work/log" || fail "the log has no line with: $line"
  done
  if grep -m 5 leak- "$work/log" >&2; then fail "the log holds a secret address"; fi
fi
echo "smoke test: ok"
