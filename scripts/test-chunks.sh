#!/usr/bin/env bash
# Runs the Rust tests of the workspace in 3 chunks, for `make test-chunks`.
#
# Usage: scripts/test-chunks.sh
#
# Every `cargo test` runs with `--no-fail-fast` and a failed chunk does not stop the next one. The counts of each chunk
# and their total are printed at the end, and the exit status is 1 when anything failed.
#
# Chunk 1 holds the unit tests and the integration test binaries of `first`, chunk 2 those of `second`, chunk 3 every
# other file of a `tests` folder, so that a new one is picked up without editing this script, then the doc tests.
#
# CARGO names the cargo to run. Runs with the bash 3.2 of macOS and on Linux.

set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
cargo="${CARGO:-cargo}"
# The lines read below have to come without color codes.
export CARGO_TERM_COLOR=never

# Spread by their measured run times so that the 3 chunks last about the same.
first="isolated compose drivers service_tree agent"
second="groups leases port_mismatch services lifecycle portless foreign"

work="$(mktemp -d)" || exit 1
trap 'rm -rf "${work}"' EXIT

found=""
others=""
for file in crates/*/tests/*.rs apps/desktop/src-tauri/tests/*.rs; do
  [ -f "${file}" ] || continue
  name="${file##*/}"
  name="${name%.rs}"
  found="${found} ${name}"
  case " ${first} ${second} ${others} " in
  *" ${name} "*) ;;
  *) others="${others} ${name}" ;;
  esac
done

for name in ${first} ${second}; do
  case " ${found} " in
  *" ${name} "*) ;;
  *)
    echo "test-chunks: ${name} is named in this script and has no test file, remove it from its chunk"
    exit 1
    ;;
  esac
done

# The `--test` arguments of the binaries named in the first argument.
tests() {
  local name
  for name in $1; do
    printf -- '--test %s ' "${name}"
  done
}

# One `cargo test` of the chunk that is running. Always on the whole workspace: a single package builds fewer features,
# so fewer tests.
suite() {
  "${cargo}" test --workspace --locked --no-fail-fast "$@" 2>&1 | tee -a "${log}"
  [ "${PIPESTATUS[0]}" -eq 0 ] || chunk_failed=1
}

# The unquoted substitutions are split into one argument per word on purpose.
chunk_1() {
  suite --lib --bins $(tests "${first}")
}

chunk_2() {
  suite $(tests "${second}")
}

# `--doc` cannot be combined with another choice of targets.
chunk_3() {
  [ -z "${others}" ] || suite $(tests "${others}")
  suite --doc
}

status=0
summary=""
total_passed=0
total_failed=0
total_ignored=0

# Building everything first keeps the compile time out of the chunks, and cargo lists every test binary it builds.
echo "== build"
build_failed=0
"${cargo}" test --workspace --locked --no-run 2>&1 | tee "${work}/build.log"
if [ "${PIPESTATUS[0]}" -ne 0 ]; then
  build_failed=1
  status=1
fi

for number in 1 2 3; do
  echo "== chunk ${number}"
  log="${work}/chunk-${number}.log"
  chunk_failed=0
  # The load average around a chunk says how much of its duration is the machine's.
  uptime
  SECONDS=0
  "chunk_${number}"
  seconds="${SECONDS}"
  uptime
  read -r passed failed ignored <<< "$(awk '/^test result: / { p += $4; f += $6; i += $8 }
    END { print p + 0, f + 0, i + 0 }' "${log}")"
  line="chunk ${number}: ${passed} passed, ${failed} failed, ${ignored} ignored, ${seconds} s"
  if [ "${chunk_failed}" -ne 0 ]; then
    line="${line}, FAILED"
    status=1
  fi
  summary="${summary}${line}"$'\n'
  total_passed=$((total_passed + passed))
  total_failed=$((total_failed + failed))
  total_ignored=$((total_ignored + ignored))
done

echo "== test-chunks"
printf '%s' "${summary}"
echo "total: ${total_passed} passed, ${total_failed} failed, ${total_ignored} ignored"

# Each binary cargo built has to be one a chunk ran, whatever its file is called or where it sits. A build that failed
# lists only a part of them, and the run has already failed then.
if [ "${build_failed}" -eq 0 ]; then
  sed -n 's/^ *Executable .* (\(.*\))$/\1/p' "${work}/build.log" | sort -u > "${work}/built"
  sed -n 's/^ *Running .* (\(.*\))$/\1/p' "${work}"/chunk-*.log | sort -u > "${work}/ran"
  if [ ! -s "${work}/built" ]; then
    echo "test-chunks: cargo listed no test binary"
    status=1
  fi
  while read -r binary; do
    echo "test-chunks: no chunk ran $(grep -F "(${binary})" "${work}/build.log" | sed 's/^ *Executable //')"
    status=1
  done < <(comm -23 "${work}/built" "${work}/ran")
fi

[ "${status}" -eq 0 ] || echo "test-chunks: FAILED"
exit "${status}"
