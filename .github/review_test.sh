#!/usr/bin/env bash
# Runs review.sh with a fake model and a fake gh: no network, no key.
set -euo pipefail

script=$(realpath "$(dirname "$0")/review.sh")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/project/src"

cat > "$work/bin/gh" <<'FAKE'
#!/usr/bin/env bash
echo "+changed line"
FAKE
# Answers call N with the file answerN and keeps the body it got
cat > "$work/bin/curl" <<'FAKE'
#!/usr/bin/env bash
n=$(($(cat calls 2>/dev/null || echo 0) + 1))
echo "$n" > calls
cp body.json "body$n.json"
cp "answer$n" reply.txt
FAKE
chmod +x "$work/bin/"*

cd "$work/project"
git init -q
echo "fn unchanged() {}" > src/lib.rs
git add src
export PATH="$work/bin:$PATH" PR=1 MODEL=fake NVIDIA_API_KEY=fake

answer() { printf 'data: {"choices":[{"delta":{"content":"%s"}}]}\ndata: [DONE]\n' "$1"; }
fail() { echo "FAILED: $1"; exit 1; }
review() { rm -f calls review.md; bash "$script" 2> errors.txt; }

answer "bug A, bug B" > answer1
answer "bug A" > answer2
review || fail "should review"
grep -q "changed line" body1.json || fail "the model should see the diff"
grep -q "fn unchanged" body1.json || fail "the model should see the whole source"
grep -q "bug A, bug B" body2.json || fail "the second pass should see the report"
grep -q "fn unchanged" body2.json || fail "the second pass should see the source"
grep -q "bug A" review.md || fail "a kept problem should be shown"
! grep -q "bug B" review.md || fail "a dropped problem should not be shown"

answer "No real problems found." > answer1
review || fail "should accept a clean review"
[ "$(cat calls)" = 1 ] || fail "nothing to check should not need a second pass"
grep -q "No real problems" review.md || fail "a clean review should say so"

answer "No real problems found. But bug A" > answer1
review || fail "should review a mixed answer"
[ "$(cat calls)" = 2 ] || fail "a mixed answer still needs the second pass"

answer "bug A" > answer1
echo 'data: {"choices":[{"delta":{"content":"bug"}}]}' > answer2
! review || fail "a cut second pass should fail"
[ ! -e review.md ] || fail "a cut second pass should not become a comment"

echo "review.sh: ok"
