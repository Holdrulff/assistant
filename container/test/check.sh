#!/usr/bin/env bash
# Checks the walls around the browser in a throwaway container without internet.
# Usage: container/test/check.sh <image>
set -uo pipefail
export MSYS_NO_PATHCONV=1 # Git Bash on Windows would change the paths.

image=$1
here=$(cd "$(dirname "$0")" && { pwd -W 2>/dev/null || pwd; })
name=browser-check-$$
failed=0

cleanup() {
  docker rm -f "$name" "$name-site" >/dev/null 2>&1
  docker network rm "$name" >/dev/null 2>&1
}
trap cleanup EXIT

check() { # <what> <command...>
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then echo "ok    $what"; else echo "FAIL  $what"; failed=1; fi
}
not() { ! "$@"; }
inside() { docker exec "$name" "$@"; }
as() { docker exec -u "$1" "$name" "${@:2}"; }

text_of() { as bot sh /ask "$@"; }
shows() { grep -q "$2" <<<"$(text_of "$1")"; }
bot_pid() { inside pgrep -u bot -x assistant; }

docker network create --internal "$name" >/dev/null
docker run -d --name "$name-site" --network "$name" --network-alias site \
  -v "$here/site:/site:ro" --entrypoint sh "$image" -c \
  'socat TCP-LISTEN:81,fork,reuseaddr EXEC:"sh /site" & exec socat TCP-LISTEN:80,fork,reuseaddr EXEC:"sh /site"' >/dev/null
site=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name-site")

# The test site has a private address, so this proxy lets port 80 of it through, and only that.
docker run -d --name "$name" --init --network "$name" -i -v "$here/ask:/ask:ro" \
  --cap-drop ALL --cap-add SETUID --cap-add SETGID --cap-add SETPCAP --cap-add NET_ADMIN --cap-add CHOWN \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  --memory 1g --shm-size 256m -e DEEPSEEK_API_KEY=made-up-key \
  --entrypoint sh "$image" -c "printf '#!/bin/sh\nexec /usr/local/bin/smokescreen \"\$@\" --allow-address $site:80\n' > /usr/local/sbin/smokescreen
    chmod 755 /usr/local/sbin/smokescreen; exec start terminal" >/dev/null
sleep 3

bot=$(bot_pid)
check "the bot runs as its own user" test -n "$bot"
check "no program keeps a privilege" test -z "$(inside sh -c 'grep -h CapEff $(ps -eo user,pid --no-headers | awk "\$1 != \"root\" {print \"/proc/\" \$2 \"/status\"}") | grep -v 0000000000000000')"
check "reads a page made by javascript" shows http://site/page "written by javascript"

# While a page is open: afterwards everything is closed.
open=$(text_of http://site/page 30 '
  ps -eo args | grep -q "[c]hromium --type=renderer" && echo "chromium runs"
  ps -eo args | grep -q -- "[-]-no-sandbox" && echo "no sandbox"
  for page in $(pgrep -u browser -f "chromium --type=renderer"); do
    echo "page pid namespaces: $(grep -c . /proc/$page/status) $(grep NSpid /proc/$page/status | wc -w)"
  done')
check "Chromium is running" grep -q "chromium runs" <<<"$open"
check "Chromium keeps its sandbox" not grep -q "no sandbox" <<<"$open"
# NSpid lists one number for each namespace: two words mean that there is only ours.
check "the page is in a namespace of its own" grep -qE "namespaces: [0-9]+ ([3-9])" <<<"$open"
sleep 2
check "nothing stays open afterwards" not inside pgrep -u browser "agent-browser|chrom"
check "the browser cannot read the bot'\''s data" not as browser ls /data
check "the browser cannot read the bot'\''s keys" not as browser cat "/proc/$bot/environ"
check "no program of the browser has the keys" not as browser sh -c 'cat $(pgrep -u browser "socat|agent|chrom" | sed "s|.*|/proc/&/environ|") 2>/dev/null | grep -q made-up-key'
check "the browser cannot go online without the proxy" not as browser socat -T 2 - "TCP:$site:80,connect-timeout=3"
check "the bot can" as bot socat -T 2 - "TCP:$site:80,connect-timeout=3"
check "a private address is refused" not shows http://site:81/secret "secret of the house"
check "also through a redirect" not shows http://site/to-secret "secret of the house"
check "the machine itself is refused" not shows http://127.0.0.1:4750/ "smokescreen"
check "a page cannot send it to a file" not shows http://site/to-file "root:x"

text_of http://site/loop 5 >/dev/null
check "works after a page that hangs" shows http://site/page "written by javascript"
text_of http://site/stuck 5 >/dev/null
check "works after a site that does not answer" shows http://site/page "written by javascript"
text_of http://site/memory 30 >/dev/null
check "the bot survives a page that eats the memory" test "$(bot_pid)" = "$bot"
check "the memory did run out" inside grep -q "^oom_kill [1-9]" /sys/fs/cgroup/memory.events
check "works after it" shows http://site/page "written by javascript"

inside pkill -x smokescreen 2>/dev/null || as proxy pkill -x smokescreen
check "without the proxy the browser is offline, not free" not shows http://site/page "written by"

[ "$failed" = 0 ] || docker logs "$name" 2>&1 | tail -20
exit "$failed"
