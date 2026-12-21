#!/usr/bin/env bash
# portable: no
# Builds Postgres 17 from the official source into $PG17 (default /opt/pg17) for the SQL
# oracle (scripts/pg-oracle.py) and the planning baseline (docs/decisions.md OQ-52). The
# tarball's SHA-256 is checked against the one ftp.postgresql.org publishes beside it.
# Needs gcc, make, bison, flex, zlib and readline headers. Idempotent: an existing build of the
# same version is kept.
#
#   scripts/pg17-build.sh            build and install
#   scripts/pg17-build.sh start      also init a cluster in /tmp/pg17 and start it on a socket there,
#                              port 5417, as the unprivileged user `pgo` when run as root
set -euo pipefail
VERSION=${PG17_VERSION:-17.12}
PREFIX=${PG17:-/opt/pg17}
SRC=${PG17_SRC:-/opt/src}
if [ "$("$PREFIX/bin/postgres" --version 2>/dev/null | awk '{print $3}')" != "$VERSION" ]; then
  mkdir -p "$SRC" && cd "$SRC"
  base=https://ftp.postgresql.org/pub/source/v$VERSION/postgresql-$VERSION.tar.bz2
  curl -sSfLO "$base" && curl -sSfLO "$base.sha256"
  sha256sum -c "postgresql-$VERSION.tar.bz2.sha256"
  rm -rf "postgresql-$VERSION" && tar xjf "postgresql-$VERSION.tar.bz2" && cd "postgresql-$VERSION"
  ./configure --prefix="$PREFIX" --without-icu --without-readline >/dev/null
  make -s -j"$(nproc)" >/dev/null && make -s install >/dev/null
  make -s -C contrib/pg_stat_statements install >/dev/null
fi
"$PREFIX/bin/postgres" --version
if [ "${1:-}" = start ]; then
  run=(bash -c)
  if [ "$(id -u)" = 0 ]; then id pgo >/dev/null 2>&1 || useradd -m pgo; run=(su pgo -c); fi
  mkdir -p /tmp/pg17 && chown "$( [ "$(id -u)" = 0 ] && echo pgo || id -un)" /tmp/pg17
  "${run[@]}" "[ -d /tmp/pg17/data ] || $PREFIX/bin/initdb -D /tmp/pg17/data -U postgres --no-locale -E UTF8 >/dev/null; \
    $PREFIX/bin/pg_ctl -D /tmp/pg17/data -o '-k /tmp/pg17 -p 5417 -c listen_addresses= -c shared_preload_libraries=pg_stat_statements' -l /tmp/pg17/log -w start"
fi
