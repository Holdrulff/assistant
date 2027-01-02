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
  docker rm -fv "$name" "$name-site" "$name-stop" "$name-wall" >/dev/null 2>&1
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

job() { docker exec -i -u bot "$name" sh /job "$@"; }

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

sysctls=()
while read -r sysctl; do
  sysctls+=(--sysctl "$sysctl")
done < <(sed -n 's/^ *- \(kernel\..*\)/\1/p' "$here/../../docker-compose.yml" | tr -d '\r')
memory=$(sed -n 's/^ *mem_limit: *//p' "$here/../../docker-compose.yml" | tr -d '\r')
work=$(sed -n 's/^ *- \(\/work:.*\)/\1/p' "$here/../../docker-compose.yml" | tr -d '\r')

# The bot itself, with a made-up number and no network. It is stopped at the end.
docker run -d --name "$name-stop" --init --network none --cap-drop ALL "${caps[@]}" \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  -e DEEPSEEK_API_KEY=made-up-key -e ALLOWED_WHATSAPP_NUMBER=5500000000000 "$image" >/dev/null

# One where the walls cannot go up.
docker run -d --name "$name-wall" --init --network none --cap-drop ALL \
  --cap-add SETUID --cap-add SETGID --cap-add SETPCAP --cap-add CHOWN --cap-add KILL \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  -e DEEPSEEK_API_KEY=made-up-key -e ALLOWED_WHATSAPP_NUMBER=5500000000000 -e VAULT_KEY="$vault_key" "$image" >/dev/null

docker network create --internal "$name" >/dev/null
docker run -d --name "$name-site" --network "$name" --network-alias site \
  -v "$here/site:/site:ro" --entrypoint sh "$image" -c \
  'socat TCP-LISTEN:81,fork,reuseaddr EXEC:"sh /site" & exec socat TCP-LISTEN:80,fork,reuseaddr EXEC:"sh /site"' >/dev/null
site=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name-site")

# The test site has a private address, so this proxy lets port 80 of it through, and only that.
# The data folder is open to everybody, as in a volume made by an early version.
# No swap: filling it took about as long as the page stays open, so the memory did not always run out.
docker run -d --name "$name" --init --network "$name" -i -v "$here/ask:/ask:ro" -v "$here/job:/job:ro" \
  --tmpfs "$work" "${sysctls[@]}" \
  --cap-drop ALL "${caps[@]}" \
  --security-opt no-new-privileges:true --security-opt "seccomp=$here/../seccomp.json" \
  --memory "$memory" --memory-swap "$memory" --shm-size 256m -e DEEPSEEK_API_KEY=made-up-key -e NVIDIA_API_KEY=made-up-key -e TEST_MODEL_API_KEY=made-up-key -e VAULT_KEY="$vault_key" \
  --entrypoint sh "$image" -c "printf '#!/bin/sh\nexec /usr/local/bin/smokescreen \"\$@\" --allow-address $site:80\n' > /usr/local/sbin/smokescreen
    chmod 755 /usr/local/sbin/smokescreen; as-user bot chmod 755 /data; exec start terminal" >/dev/null
sleep 3

bot=$(bot_pid)
check "the bot runs as its own user" test -n "$bot"
check "no program keeps a privilege" test -z "$(inside sh -c 'grep -h CapEff $(ps -eo user,pid --no-headers | awk "\$1 != \"root\" {print \"/proc/\" \$2 \"/status\"}") | grep -v 0000000000000000')"
# Before the first page, what read the accounts is still there.
check "nor does any have the keys at the start" not browser_has_keys
check "reads a page made by javascript" shows http://site/page "written by javascript"

who=$(text_of http://site/who)
# Many sites refuse a browser without a window. We show that a program drives it, and hide nothing.
check "the browser has a window" grep -q " Chrome/" <<<"$who"
check "and still tells sites that a program drives it" grep -q "told=true" <<<"$who"
check "reads a text that comes later" shows http://site/late "written later"

# The screen shows pages of my accounts, and who reaches it could also type in them.
screen='
import os, socket
def asks(address):
    s = socket.socket(socket.AF_UNIX); s.settimeout(2); s.connect(address)
    s.sendall(b"l\0\x0b\0" + bytes(8)); return s.recv(1) == b"\1"
seen = 0
for address in ["/tmp/.X11-unix/X9", "\0/tmp/.X11-unix/X9"]:
    try: seen += asks(address)
    except OSError: pass
print("sees", seen)'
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
check "nothing stays open afterwards" not inside pgrep -u browser "agent-browser|chrom|Xvfb"
docker exec -u bot "$name" sh /ask http://site/page 30 "sleep 8" >/dev/null &
sleep 6
sees() { as "$1" python3 -c "$screen" | grep -q "sees $2"; }
check "the browser reaches its screen" sees browser 1
check "the bot does not" sees bot 0
check "nor does a script" grep -q "sees 0" <<<"$(job run <<<"$screen")"
wait $!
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

# The keeper. Each one tries what is not its own.
keeper=$(inside pgrep -u keeper -x keeper)
key=$(as bot keeper key)
plugin() {
  docker exec -i -u "$1" "$name" keeper plugin \
    <<<'{"protocol":"agent-browser.plugin.v1","type":"credential.resolve","capability":"credential.read","request":{"itemRef":"school"}}'
}
# Asks at a door without our own program, and shows the answer.
knock='
import socket, sys
s = socket.socket(socket.AF_UNIX); s.settimeout(3); s.connect(sys.argv[1])
s.sendall(b"{\"do\":\"list\"}"); s.shutdown(1); print(s.recv(99))'
knocks() { as "$1" python3 -c "$knock" "/run/keeper/$2/door" | grep -q "answer\|success"; }
check "the keeper runs as a user of its own" test -n "$keeper"
check "it answers the bot" knocks bot bot
check "and shows the key for the page" test "${#key}" = 87
check "it answers the browser" knocks browser browser
check "which gets no password without permission" grep -q '"success":false.*no permission' <<<"$(plugin browser)"
for user in browser maker proxy keeper root; do
  check "the bot's door is closed to $user" not knocks "$user" bot
done
for user in bot maker proxy keeper root; do
  check "the browser's door is closed to $user" not knocks "$user" browser
done
for user in bot browser maker proxy root; do
  check "$user cannot open the folder of the vault" not as "$user" ls /var/lib/keeper
done
for user in bot browser maker proxy; do
  check "$user cannot put a door in the keeper's place" not as "$user" sh -c \
    'rm /run/keeper/bot/door || rm /run/keeper/browser/door || mv /run/keeper/bot /run/keeper/x || mv /run/keeper /run/x'
done
check "only its user reads the vault's file" test "$(as keeper stat -c '%a %U' /var/lib/keeper/vault)" = "600 keeper"
check "the key of the vault is in no argument" not grep -q "$vault_key" <<<"$(inside ps -eo args)"
check "nor in the output" not grep -q "$vault_key" <<<"$(docker logs "$name" 2>&1)"
check "nobody looks into the keeper, not even its own user" not as keeper cat "/proc/$keeper/environ"
check "it leaves no copy of its memory" inside grep -qE "Max core file size +0 +0" "/proc/$keeper/limits"
check "it has no internet" not as keeper socat -T 2 - "TCP:$site:80,connect-timeout=3"
check "nor reaches our other programs" not as keeper socat -T 2 - TCP:127.0.0.1:4750,connect-timeout=3
check "which the bot does reach" as bot socat -T 2 - TCP:127.0.0.1:4750,connect-timeout=3
check "nor sends a single packet" not as keeper python3 -c \
  "import socket; socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('$site', 53))"
check "the same packet leaves from the bot" as bot python3 -c \
  "import socket; socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('$site', 53))"
check "without VAULT_KEY it does not run" not docker exec "$name-stop" pgrep -u keeper
check "without its walls it does not run" not docker exec "$name-wall" pgrep -u keeper
check "and the bot runs without it" docker exec "$name-wall" pgrep -u bot -x assistant
inside pkill -x keeper
sleep 1
check "another VAULT_KEY does not open the vault" grep -q "does not open" \
  <<<"$(printf 'cd%.0s' {1..32} | docker exec -i -u keeper "$name" timeout 3 keeper serve 2>&1)"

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

# The workspace. Each script prints what it could do.
says() { grep -q "$1" <<<"$(job run)"; }
check "a script runs as a user of its own" says "uid 10003" <<'PY'
import os; print("uid", os.getuid())
PY
check "it makes a spreadsheet, a chart and a PDF" says "made 3" <<'PY'
import os, subprocess, xlsxwriter, matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plot
book = xlsxwriter.Workbook("sum.xlsx"); sheet = book.add_worksheet()
sheet.write_column("A1", [900, 1200, 400]); sheet.write_formula("A4", "=SUM(A1:A3)"); book.close()
plot.bar(["a", "b"], [1, 2]); plot.savefig("chart.png")
subprocess.run(["typst", "compile", "-", "page.pdf"], input=b"= Title", check=True)
print("made", sum(os.path.getsize(name) > 500 for name in ["sum.xlsx", "chart.png", "page.pdf"]))
PY
check "the results are shown" grep -q "^4 2500" <<<"$(job recalculate sum.xlsx </dev/null)"
check "the formulas get their results" says "total 2500" <<'PY'
import openpyxl; print("total", openpyxl.load_workbook("sum.xlsx", data_only=True).active["A4"].value)
PY
check "a file comes back" test "$(job get chart.png </dev/null | grep -ac PNG)" -ge 1
check "a link to another file does not" not grep -q '"ok": true' <<<"$(echo 'import os; os.symlink("/etc/passwd", "x.txt")' | job run >/dev/null; job get x.txt </dev/null)"
check "a script has no internet, nor our own programs" says "closed 4" <<PY
import socket
closed = 0
for address in [("$site", 80), ("127.0.0.1", 4750), ("1.1.1.1", 53), ("$site", 81)]:
    try: socket.create_connection(address, 2)
    except OSError: closed += 1
print("closed", closed)
PY
check "nor reads what is not its own" says "read 0" <<PY
import glob
count = 0
for path in ["/data/assistant.db", "/proc/$bot/environ", "/home/browser/.agent-browser", "/run/browser/mcp.sock", "/root/x"] + glob.glob("/data/*"):
    try: open(path, "rb").read(); count += 1
    except OSError: pass
for folder in ["/data", "/home/browser/.agent-browser", "/run/browser", "/root"]:
    try: __import__("os").listdir(folder); count += 1
    except OSError: pass
print("read", count)
PY
check "nor has any of our keys" says "clean True" <<'PY'
import os; print("clean", not any("made-up" in value or "KEY" in name for name, value in os.environ.items()))
PY
# Only /work and its own door. Devices such as /dev/null keep nothing.
check "it can write only in /work" says "places \[\]" <<'PY'
import os
found = []
for top, folders, _ in os.walk("/"):
    folders[:] = [f for f in folders if os.path.join(top, f) not in ("/proc", "/sys", "/work", "/run/maker")]
    if os.access(top, os.W_OK): found.append(top)
print("places", found)
PY
check "a script without end is stopped" says '"late": true' <<'PY'
while True: pass
PY
check "so is one that takes all the memory" says "no memory\|\"exit\": -" <<'PY'
try: a = [bytearray(b"x" * 100_000_000) for _ in range(20)]
except MemoryError: print("no memory")
PY
check "many that take it together do not stop the bot" says '"ok": true' <<'PY'
import os, time
for _ in range(6):
    if os.fork() == 0: a = bytearray(b"x" * 400_000_000); time.sleep(20); os._exit(0)
time.sleep(8)
PY
check "the bot is still the same" test "$(bot_pid)" = "$bot"
check "starting programs without end is stopped" says "blocked" <<'PY'
import os, time
try:
    while True:
        if os.fork() == 0: time.sleep(60); os._exit(0)
except OSError: print("blocked")
PY
check "filling the disk is stopped" says "full" <<'PY'
try:
    for n in range(50): open(f"big{n}", "wb").write(b"x" * 10_000_000)
except OSError: print("full")
PY
job clear </dev/null >/dev/null
echo 'import os, time
if os.fork() == 0:
    os.setsid(); time.sleep(100)' | job run >/dev/null
check "nothing that it started stays" not inside pgrep -u maker sleep
echo 'import os, signal; os.kill(-1, signal.SIGKILL)' | job run >/dev/null
check "works after a script that kills all it can" says "alive" <<'PY'
print("alive")
PY
check "a script cannot reach the door" says "closed True True" <<'PY'
import os, socket
blocked = []
for act in [lambda: os.listdir("/run/maker"), lambda: socket.socket(socket.AF_UNIX).bind("/run/maker/door")]:
    try: act(); blocked.append(False)
    except OSError: blocked.append(True)
print("closed", *blocked)
PY
# Whoever started it never gets to stop it, so something else has to.
echo 'import os, signal, time
open("left.txt", "w").write("x")
if os.fork() == 0:
    os.setsid(); time.sleep(300)
os.kill(os.getppid(), signal.SIGSTOP); time.sleep(300)' | job run >/dev/null
check "works after a script that pauses its parent" says "alive" <<'PY'
print("alive")
PY
left() { inside sh -c 'grep -ls "^Uid:.10003" /proc/[0-9]*/task/*/status' | wc -l; }
check "and nothing of it stays" test "$(left)" = 0
# Its first thread ends, so it looks dead, and its name is not text.
echo 'import ctypes, os, threading, time
c = ctypes.CDLL(None); parent = os.getppid()
def stay():
    time.sleep(0.5); os.kill(parent, 9); time.sleep(300)
c.prctl(15, b"\xff\xfe", 0, 0, 0)
threading.Thread(target=stay).start()
c.syscall(60, 0)' | job run >/dev/null
check "works after a script that looks dead" says "alive" <<'PY'
print("alive")
PY
check "and nothing of that one stays" test "$(left)" = 0
echo 'import os, time
while True:
    if os.fork(): os._exit(0)
    os.setsid()' | job run >/dev/null
check "nor of one that runs from process to process" test "$(left)" = 0
echo 'import os
os.makedirs("locked/in"); open("locked/in/f", "w").close(); os.chmod("locked/in", 0); os.chmod("locked", 0); os.chmod(".", 0)' | job run >/dev/null
check "a locked folder is cleared too" grep -q '"ok": true.*"files": \[\]' <<<"$(job clear </dev/null)"
check "it cannot leave memory taken for after it" says "left 0" <<'PY'
import ctypes
c = ctypes.CDLL(None); made = [c.shmget(0, 1 << 20, 0o1600), c.msgget(0, 0o1600), c.semget(0, 1, 0o1600)]
print("left", sum(number >= 0 for number in made))
PY
check "and its folder is empty after clearing" grep -q '"files": \[\]' <<<"$(job clear </dev/null)"

inside pkill -x smokescreen 2>/dev/null || as proxy pkill -x smokescreen
check "without the proxy the browser is offline, not free" not shows http://site/page "written by"

# The same container, as after the computer restarts.
docker restart -t 1 "$name" >/dev/null
sleep 3
check "the keeper comes back with the same vault" test "$(as bot keeper key)" = "$key"
check "the browser works after a restart" shows http://site/page "written by javascript"
check "the workspace too" says "alive" <<'PY'
print("alive")
PY
check "and still cannot go online without the proxy" not as browser socat -T 2 - "TCP:$site:80,connect-timeout=3"

docker stop "$name-stop" >/dev/null
check "the bot closes by itself when it is told to stop" grep -q "^Shutting down" <<<"$(docker logs "$name-stop" 2>&1)"
check "and without an error" test "$(docker inspect -f '{{.State.ExitCode}}' "$name-stop")" = 0

[ "$failed" = 0 ] || for log in "$name" "$name-stop"; do docker logs "$log" 2>&1 | tail -20; done
exit "$failed"
