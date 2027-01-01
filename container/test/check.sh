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
  docker rm -fv "$name" "$name-site" "$name-stop" >/dev/null 2>&1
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

browser_has_keys() {
  as browser sh -c 'cat $(pgrep -u browser "socat|agent|chrom" | sed "s|.*|/proc/&/environ|") 2>/dev/null | grep -q made-up-key'
}

vault_key=$(printf 'ab%.0s' {1..32})
password=made-up-Pass-9

# The real ones, so that a permission missing there fails here.
caps=()
for cap in $(sed -n 's/^ *cap_add: \[\(.*\)\].*/\1/p' "$here/../../docker-compose.yml" | tr -d ','); do
  caps+=(--cap-add "$cap")
done

# The bot itself, with a made-up number and no network. It is stopped at the end.
docker run -d --name "$name-stop" --init --network none --cap-drop ALL "${caps[@]}" \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  -e DEEPSEEK_API_KEY=made-up-key -e ALLOWED_WHATSAPP_NUMBER=5500000000000 "$image" >/dev/null

docker network create --internal "$name" >/dev/null
docker run -d --name "$name-site" --network "$name" --network-alias site \
  -v "$here/site:/site:ro" --entrypoint sh "$image" -c \
  'socat TCP-LISTEN:81,fork,reuseaddr EXEC:"sh /site" & exec socat TCP-LISTEN:80,fork,reuseaddr EXEC:"sh /site"' >/dev/null
site=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name-site")

# The test site has a private address, so this proxy lets port 80 of it through, and only that.
# No swap: filling it took about as long as the page stays open, so the memory did not always run out.
docker run -d --name "$name" --init --network "$name" -i -v "$here/ask:/ask:ro" \
  --cap-drop ALL "${caps[@]}" \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  --memory 1g --memory-swap 1g --shm-size 256m -e DEEPSEEK_API_KEY=made-up-key -e NVIDIA_API_KEY=made-up-key -e TEST_MODEL_API_KEY=made-up-key -e VAULT_KEY="$vault_key" \
  --entrypoint sh "$image" -c "printf '#!/bin/sh\nexec /usr/local/bin/smokescreen \"\$@\" --allow-address $site:80\n' > /usr/local/sbin/smokescreen
    chmod 755 /usr/local/sbin/smokescreen; exec start terminal" >/dev/null
sleep 3

bot=$(bot_pid)
check "the bot runs as its own user" test -n "$bot"
check "no program keeps a privilege" test -z "$(inside sh -c 'grep -h CapEff $(ps -eo user,pid --no-headers | awk "\$1 != \"root\" {print \"/proc/\" \$2 \"/status\"}") | grep -v 0000000000000000')"
# Before the first page, what read the accounts is still there.
check "nor does any have the keys at the start" not browser_has_keys
check "reads a page made by javascript" shows http://site/page "written by javascript"

check "reads a text that comes later" shows http://site/late "written later"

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
check "no program of the browser has the keys" not browser_has_keys
# Adds an account: <name> <address>
add() { printf 'joe\n%s\n' "$password" | docker exec -i "$name" account add "$1" "$2"; }
vault=/home/browser/.agent-browser
check "an account is saved" add school http://site/login
check "the bot sees its name" as bot grep -q '"school"' /run/browser/accounts
check "its password is nowhere on disk in plain text" not as browser grep -rq "$password" "$vault" /tmp /run/browser
check "nor in the container's output" not grep -q "$password" <<<"$(docker logs "$name" 2>&1)"
check "the bot cannot read the vault" not as bot ls "$vault"
check "the bot does not have its key" not as bot grep -qz VAULT_KEY "/proc/$bot/environ"
check "a bank is refused" not add bank https://www.itau.com.br/login
check "also with another port and capitals" not add bank https://LOGIN.Gov.BR:443/x
check "and with a false address in front" not add bank https://school.example@itau.com.br/
check "an account of Google is accepted" add google https://accounts.google.com/
check "and removed" inside account remove google
check "http is refused" not add shop http://shop.example/login
check "a name cannot be a path" not add ../school https://shop.example/login
check "only the account that was accepted is there" test "$(inside account list | grep -c joe)" = 1
as browser rm /run/browser/accounts
text_of http://site/page >/dev/null
check "an account added with the browser open is seen afterwards" as bot grep -q '"school"' /run/browser/accounts
check "a new key has the right size" test "$(inside account key | tr -d '\n' | wc -c)" = 64
check "no key, no accounts" not docker exec -e VAULT_KEY= "$name" account list
check "an account is removed" inside account remove school
check "and the bot no longer sees it" not as bot grep -q '"school"' /run/browser/accounts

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

# The same container, as after the computer restarts.
docker restart -t 1 "$name" >/dev/null
sleep 3
check "the browser works after a restart" shows http://site/page "written by javascript"
check "and still cannot go online without the proxy" not as browser socat -T 2 - "TCP:$site:80,connect-timeout=3"

docker stop "$name-stop" >/dev/null
check "the bot closes by itself when it is told to stop" grep -q "^Shutting down" <<<"$(docker logs "$name-stop" 2>&1)"
check "and without an error" test "$(docker inspect -f '{{.State.ExitCode}}' "$name-stop")" = 0

[ "$failed" = 0 ] || for log in "$name" "$name-stop"; do docker logs "$log" 2>&1 | tail -20; done
exit "$failed"
