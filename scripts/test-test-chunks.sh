#!/usr/bin/env bash
# Tests scripts/test-chunks.sh, the script of `make test-chunks`, against a stand-in for cargo.
#
# Usage: scripts/test-test-chunks.sh
#
# Runs on macOS and Linux with nothing but bash, awk and grep, and writes only under a temporary directory.

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

failures=0

# Reports a check and counts it as failed when its condition does not hold.
check() {
  local what="$1"
  shift
  if "$@"; then
    echo "ok   ${what}"
  else
    echo "FAIL ${what}"
    failures=$((failures + 1))
  fi
}

# The stand-in knows 2 unit test binaries, one integration test binary per file of crates/app/tests, and the doc tests.
# Each of them reports 2 passed and 1 ignored.
cat > "${work}/cargo.src" <<'FAKE'
#!/usr/bin/env bash
echo "$*" >> "${FAKE_CALLS:?}"
status=0

binary() {
  echo "     Running $2 (target/debug/deps/$1-0123456789abcdef)"
  result "$1"
}

result() {
  if [ "${FAKE_FAIL:-}" = "$1" ]; then
    echo "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
    status=101
  else
    echo "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s"
  fi
}

built() {
  echo "  Executable $2 (target/debug/deps/$1-0123456789abcdef)"
}

case " $* " in
*" --no-run "*)
  if [ -n "${FAKE_NOBUILD:-}" ]; then
    echo "error: could not compile \`app\` due to 1 previous error"
    exit 101
  fi
  if [ -n "${FAKE_EMPTY:-}" ]; then exit 0; fi
  built unit_lib "unittests src/lib.rs"
  built unit_bin "unittests src/main.rs"
  for file in crates/app/tests/*.rs; do
    name="$(basename "${file}" .rs)"
    built "${name}" "tests/${name}.rs"
  done
  # A test binary cargo knows and no file of a `tests` folder stands for.
  if [ -n "${FAKE_ORPHAN:-}" ]; then built "${FAKE_ORPHAN}" "elsewhere/${FAKE_ORPHAN}.rs"; fi
  exit 0
  ;;
esac

case " $* " in
*" --test ${FAKE_BROKEN:-none} "*)
  echo "error: could not compile \`app\` (test \"${FAKE_BROKEN}\") due to 1 previous error"
  exit 101
  ;;
esac

while [ "$#" -gt 0 ]; do
  case "$1" in
  --lib) binary unit_lib "unittests src/lib.rs" ;;
  --bins) binary unit_bin "unittests src/main.rs" ;;
  --test)
    shift
    binary "$1" "tests/$1.rs"
    ;;
  --doc)
    echo "   Doc-tests app"
    result doc
    ;;
  esac
  shift
done
exit "${status}"
FAKE
install -m 0755 "${work}/cargo.src" "${work}/cargo"

named="isolated compose drivers service_tree agent groups leases port_mismatch services lifecycle portless foreign"

# A repository with one test file per binary the script names, one it does not name, and a shared module.
fresh_repository() {
  rm -rf "${work}/repo"
  mkdir -p "${work}/repo/scripts" "${work}/repo/crates/app/tests/common"
  cp "${here}/test-chunks.sh" "${work}/repo/scripts/"
  local name
  for name in ${named} cli; do
    : > "${work}/repo/crates/app/tests/${name}.rs"
  done
  : > "${work}/repo/crates/app/tests/common/mod.rs"
}

# Runs the script with the variables named in the arguments, its output in ${work}/out and its exit status in ${status}.
chunks() {
  : > "${work}/calls"
  status=0
  env CARGO="${work}/cargo" FAKE_CALLS="${work}/calls" "$@" bash "${work}/repo/scripts/test-chunks.sh" \
    > "${work}/out" 2>&1 || status=$?
}

said() {
  grep -q -- "$1" "${work}/out"
}

# How many times a cargo run, the build aside, was asked for the argument.
asked() {
  { grep -v -- '--no-run' "${work}/calls" | tr ' ' '\n' | grep -c -x -- "$1"; } || true
}

each_binary_once() {
  local name
  for name in ${named} cli; do
    [ "$(grep -v -- '--no-run' "${work}/calls" | grep -c -E -- "--test ${name}( |\$)")" -eq 1 ] || return 1
  done
}

every_run_goes_on_after_a_failure() {
  ! grep -v -- '--no-run' "${work}/calls" | grep -v -q -- '--no-fail-fast'
}

fresh_repository
chunks
check "a green suite exits 0" test "${status}" -eq 0
check "every integration test binary runs once" each_binary_once
check "the unit tests of the libraries run once" test "$(asked --lib)" -eq 1
check "the unit tests of the binaries run once" test "$(asked --bins)" -eq 1
check "the doc tests run once" test "$(asked --doc)" -eq 1
check "every cargo run goes on after a failure" every_run_goes_on_after_a_failure
check "the shared module is not taken for a binary" test "$(asked common)$(asked mod)" = "00"
check "the counts of chunk 1 are printed" said '^chunk 1: 14 passed, 0 failed, 7 ignored'
check "the counts of chunk 2 are printed" said '^chunk 2: 14 passed, 0 failed, 7 ignored'
check "the counts of chunk 3 are printed" said '^chunk 3: 4 passed, 0 failed, 2 ignored'
check "the total is printed" said '^total: 32 passed, 0 failed, 16 ignored$'

chunks FAKE_FAIL=agent
check "a failed test in chunk 1 exits 1" test "${status}" -eq 1
check "the chunks after a failed one still run" each_binary_once
check "the doc tests still run after a failed chunk" test "$(asked --doc)" -eq 1
check "the failed chunk is marked" said '^chunk 1: 13 passed, 1 failed, 6 ignored, [0-9]* s, FAILED$'
check "the total shows the failure" said '^total: 31 passed, 1 failed, 15 ignored$'

chunks FAKE_FAIL=doc
check "a failed doc test exits 1" test "${status}" -eq 1

chunks FAKE_BROKEN=compose
check "a chunk that does not compile exits 1" test "${status}" -eq 1
check "the chunk that does not compile is marked" said '^chunk 1: 0 passed, 0 failed, 0 ignored, [0-9]* s, FAILED$'
check "the chunks after one that does not compile still run" said '^chunk 2: 14 passed'

chunks FAKE_NOBUILD=1
check "a failed build exits 1" test "${status}" -eq 1

chunks FAKE_EMPTY=1
check "a cargo that lists no test binary exits 1" test "${status}" -eq 1
check "and the script says so" said 'cargo listed no test binary'

chunks FAKE_ORPHAN=orphan
check "a test binary that no chunk runs exits 1" test "${status}" -eq 1
check "the binary that no chunk runs is named" said 'no chunk ran .*elsewhere/orphan.rs'

fresh_repository
: > "${work}/repo/crates/app/tests/new_binary.rs"
chunks
check "a new test file runs without editing the script" test "$(asked new_binary)" -eq 1
check "a new test file leaves the suite green" test "${status}" -eq 0

fresh_repository
rm "${work}/repo/crates/app/tests/compose.rs"
chunks
check "a named test binary that is gone exits 1" test "${status}" -eq 1
check "the test binary that is gone is named" said 'compose is named in this script and has no test file'

if [ "${failures}" -ne 0 ]; then
  echo "${failures} check(s) failed"
  exit 1
fi
