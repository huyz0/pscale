#!/usr/bin/env bash
# portable: no
# Postgres's own tests for what the wire front end ports from it
# (docs/milestones/M3/wire/SPEC.md, AC-22, AC-23): Postgres 17.12's `libpq_pipeline`
# program, built from the official source, runs every one of its tests
# unchanged against pscale-wire over the libpq_pipeline test engine
# (crates/wire/src/testkit/pipeline.rs), and each protocol trace Postgres
# ships in src/test/modules/libpq_pipeline/traces must come out equal. The
# only normalisation is the one Postgres's TAP test leaves in: pscale sends no
# F/L/R (C source file, line, routine) fields, so those are removed from both.
# Then the SCRAM cases of src/test/authentication (001_password.pl,
# 002_saslprep.pl), ported in scripts/lib/pg_auth_tests.py, connect through
# the same build's libpq.
#
#   scripts/pg-tests.sh        build (once) and run
#
# Needs gcc, make, bison and flex. The source tarball's SHA-256 is checked
# against the one ftp.postgresql.org publishes beside it.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
version=17.12
src=${PSCALE_PG_SRC:-/var/tmp/pscale/pg-$version-src}
port=${PSCALE_PG_TESTS_PORT:-54120}

tree="$src/postgresql-$version"
prog="$tree/src/test/modules/libpq_pipeline/libpq_pipeline"
if [ ! -x "$prog" ]; then
  mkdir -p "$src"
  (
    cd "$src"
    base=https://ftp.postgresql.org/pub/source/v$version/postgresql-$version.tar.bz2
    curl -sSfL --retry 4 -O "$base" && curl -sSfL --retry 4 -O "$base.sha256"
    sha256sum -c "postgresql-$version.tar.bz2.sha256" >/dev/null
    rm -rf "postgresql-$version" && tar xjf "postgresql-$version.tar.bz2"
    cd "postgresql-$version"
    ./configure --without-icu --without-readline --without-zlib >/dev/null
    make -s -C src/backend generated-headers >/dev/null
    for dir in src/common src/port src/interfaces/libpq src/test/modules/libpq_pipeline; do
      make -s -j"$(nproc)" -C "$dir" >/dev/null
    done
  )
fi
export LD_LIBRARY_PATH="$tree/src/interfaces/libpq"

cargo build -q --release -p pscale-wire --features testkit --example wire_server
"$root/target/release/examples/wire_server" "127.0.0.1:$port" pipeline >/dev/null &
server=$!
out=$(mktemp -d)
trap 'kill $server 2>/dev/null || true; rm -rf "$out"' EXIT
for _ in $(seq 50); do
  (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
  sleep 0.1
done

conn="host=127.0.0.1 port=$port user=postgres dbname=postgres password=secret"
strip() { sed -E 's/ F "SSSS" L "SSSS" R "SSSS"//' "$1"; }
failed=0
for test in $("$prog" tests); do
  expected="$tree/src/test/modules/libpq_pipeline/traces/$test.trace"
  args=(-r 700)
  [ -f "$expected" ] && args+=(-t "$out/$test.trace")
  if ! timeout 120 "$prog" "${args[@]}" "$test" "$conn" >"$out/$test.log" 2>&1; then
    echo "pg-tests: libpq_pipeline $test failed:" >&2
    tail -n 5 "$out/$test.log" >&2
    failed=1
    continue
  fi
  if [ -f "$expected" ] && ! diff -u <(strip "$expected") <(strip "$out/$test.trace") >&2; then
    echo "pg-tests: libpq_pipeline $test: trace differs from Postgres's (above)" >&2
    failed=1
    continue
  fi
  echo "pg-tests: libpq_pipeline $test ok$([ -f "$expected" ] && echo ', trace equal')"
done
python3 -I scripts/lib/pg_auth_tests.py "$tree/src/interfaces/libpq/libpq.so.5" 127.0.0.1 "$port" || failed=1
exit "$failed"
