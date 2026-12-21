#!/usr/bin/env bash
# Puts Postgres 17 server binaries (initdb, pg_ctl, postgres) on disk for the
# differential tests and the per-core baselines, and prints their bin directory.
#
#   scripts/pg17.sh              download once, verify, print the bin directory
#
# The binaries are the zonky.io embedded-postgres build of Postgres 17.12, from
# Maven Central, pinned by SHA-256. No Docker, no apt repository. Clients come
# from the system: any psql or pgbench of version 14 or newer speaks to 17.
set -euo pipefail

PG_VERSION=17.12.0
JAR_SHA256=7a8951dc117490f2d4161600836c8b1055306aff86e0a472aad55457651e5cbd
URL="https://repo1.maven.org/maven2/io/zonky/test/postgres/embedded-postgres-binaries-linux-amd64/${PG_VERSION}/embedded-postgres-binaries-linux-amd64-${PG_VERSION}.jar"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) ;;
  *) echo "pg17.sh: only Linux x86-64 binaries are pinned" >&2; exit 2 ;;
esac

# As root the server runs as nobody, who cannot read root's cache: a shared directory then.
if [ "$(id -u)" = 0 ]; then
  default="/var/tmp/pscale/pg-${PG_VERSION}"
else
  default="${XDG_CACHE_HOME:-$HOME/.cache}/pscale/pg-${PG_VERSION}"
fi
root="${PSCALE_PG17_DIR:-$default}"
if [ ! -x "$root/bin/postgres" ]; then
  mkdir -p "$root"
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL --retry 4 --retry-delay 5 -o "$tmp/pg.jar" "$URL"
  got=$(sha256sum "$tmp/pg.jar" | cut -d' ' -f1)
  if [ "$got" != "$JAR_SHA256" ]; then
    echo "pg17.sh: jar SHA-256 $got, expected $JAR_SHA256" >&2
    exit 1
  fi
  (cd "$tmp" && unzip -q pg.jar 'postgres-linux-x86_64.txz')
  tar -xJf "$tmp/postgres-linux-x86_64.txz" -C "$root"
fi
"$root/bin/postgres" --version >&2
echo "$root/bin"
