#!/usr/bin/env bash
# The real tools, each at a pinned version, against this server and Postgres 17: every step has to
# give the same, but for those that scripts/real-tools/differs.tsv lists with the feature they lack,
# and those have to differ (AC-440). By hand: it takes the tools from their registries once.
#   PG17="postgresql://postgres:x@127.0.0.1:5417" PSCALE=target/debug/pscale scripts/real-tools.sh [tool...]
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
from=$root/scripts/real-tools
home=${REAL_TOOLS:-$root/target/real-tools}
pg=${PG17:-postgresql://postgres:x@127.0.0.1:5417}
port=${PORT:-5498}
server=$root/${PSCALE:-target/debug/pscale}
tools=("$@")
[ $# -gt 0 ] || tools=(sqlalchemy drivers django rails gorm knex sequelize typeorm drizzle prisma)

mkdir -p "$home"
cp "$from"/* "$home"
cd "$home"
if ! cmp -s requirements.txt venv/done; then
    python3 -m venv venv && venv/bin/pip install -q -r requirements.txt && cp requirements.txt venv/done
fi
if ! cmp -s package.json node_modules/done; then
    npm ci --silent --no-audit --no-fund && cp package.json node_modules/done
fi
gem list -i activerecord -v 8.1.4.1 >/dev/null || gem install -N activerecord:8.1.4.1 pg:1.7.1
go build -o gorm . || echo "real-tools: GORM is not built" >&2

work=$(mktemp -d)
pids=()
trap 'kill "${pids[@]}" 2>/dev/null; rm -rf "$work"' EXIT

run() { # tool, url
    mkdir -p "$work/$1.$3" && cd "$work/$1.$3"
    case $1 in
    sqlalchemy | drivers | django) "$home/venv/bin/python" "$home/app_$1.py" "$2" ;;
    rails) ruby "$home/app.rb" "$2" ;;
    gorm) "$home/gorm" "$2" ;;
    *) node "$home/app.js" "$2" "$1" ;;
    esac 2>"$work/$1.$3.err" || echo "$1: ERROR it ended: $(tail -1 "$work/$1.$3.err")"
}

psql=${PG17BIN:-/opt/pg17/bin}/psql
: >"$home/ours" && : >"$home/theirs"
for tool in "${tools[@]}"; do
    # A server of its own, so that each tool finds an empty database.
    PSCALE_PASSWORD=secret "$server" --data "$work/$tool" --listen "127.0.0.1:$port" --buffered \
        >"$work/$tool.log" 2>&1 &
    pid=$!
    pids+=("$pid")
    db=real_tools_$tool
    "$psql" -X -q "$pg/postgres" -c "drop database if exists $db" -c "create database $db" 2>/dev/null
    (run "$tool" "$pg/$db" theirs) >>"$home/theirs" &
    other=$!
    ours=postgresql://postgres:secret@127.0.0.1:$port/postgres
    for _ in $(seq 50); do
        # Another server on the port would answer for ours, which then ended.
        kill -0 "$pid" 2>/dev/null || { cat "$work/$tool.log" >&2 && exit 1; }
        "$psql" -X -q "$ours" -c "select 1" >/dev/null 2>&1 && break
        sleep 0.2
    done
    (run "$tool" "$ours" ours) >>"$home/ours"
    wait "$other"
    "$psql" -X -q "$pg/postgres" -c "drop database $db"
    kill "$pid" && wait "$pid" 2>/dev/null || true
done
python3 "$from/compare.py" "$home/ours" "$home/theirs" "$from/differs.tsv" "${tools[@]}"
