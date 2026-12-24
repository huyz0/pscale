#!/usr/bin/env bash
# Times the functions of crates/exec/benches/funcs.rs, times.rs, draws.rs, formats.rs, arrays.rs,
# json.rs, patterns.rs, nets.rs, bits.rs, money.rs, names.rs and searches.rs on Postgres 17 and on pscale-exec, per call: Postgres over a million rows, less the same scan without the call. The numbers are
# provisional on a shared machine; run it with nothing else running.
#   PSCALE_PG17=<conninfo> scripts/exec-funcs-vs-pg.sh
# PSCALE_ONLY is a pattern of the names to run, such as 'jsonb?_.*'; all by default.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rows=${ROWS:-1000000}

calls='abs|abs(i)|i
sqrt|sqrt(f)|f
floor|floor(f)|f
exp|exp(f / 1e4)|f
round|round(n, 1)|n
numeric_sqrt|sqrt(n)|n
numeric_exp|exp(n * 0.01)|n
numeric_ln|ln(n + 1)|n
numeric_log|log(2, n + 1)|n
numeric_power|power(n + 1, 1.5)|n
numeric_cube|power(n, 3)|n
erf|erf(f / 1e3)|f
to_hex|to_hex(i)|i
lower|lower(t)|t
length|length(t)|t
substr|substr(t, 5, 6)|t
left|left(t, 8)|t
btrim|btrim(t)|t
strpos|strpos(t, '\''TABLE'\'')|t
replace|replace(t, '\''the'\'', '\''a'\'')|t
split_part|split_part(t, '\'' '\'', 3)|t
lpad|lpad(t, 40)|t
reverse|reverse(t)|t
translate|translate(t, '\''abc'\'', '\''xyz'\'')|t
translate_case|translate(t, '\''abcdefghijklmnopqrstuvwxyz'\'', '\''ABCDEFGHIJKLMNOPQRSTUVWXYZ'\'')|t
concat|concat(t, i)|t
format|format('\''%s-%s'\'', t, i)|t
format_ident|format('\''%I=%L'\'', w, i)|w
quote_ident|quote_ident(w)|w
md5|md5(t)|t
sha256|sha256(b)|b
encode|encode(b, '\''base64'\'')|b
case_int|case when i < 50000 then i else 0 end|i
case_text|case when i < 50000 then t else w end|t
case_of|case i % 4 when 0 then '\''a'\'' when 1 then '\''b'\'' when 2 then '\''c'\'' else '\''d'\'' end|i
coalesce|coalesce(nullif(i, 5), 0)|i
greatest|greatest(i, 50000)|i
greatest_float|greatest(f, 500)|f
greatest_text|greatest(t, w)|t
join_text|t || '\''k'\''|t
join_texts|w || t|t
ts_pl_interval|s + v|s
tstz_pl_day|z + interval '\''1 day'\''|z
ts_mi|s - timestamp '\''2000-01-01'\''|s
interval_mul|v * 1.5|v
at_zone|z at time zone '\''Asia/Tokyo'\''|z
extract_hour|extract(hour from s)|s
extract_epoch|extract(epoch from z)|z
part_dow|date_part('\''dow'\'', s)|s
part_week|date_part('\''week'\'', s)|s
trunc_hour|date_trunc('\''hour'\'', s)|s
trunc_day_tz|date_trunc('\''day'\'', z)|z
trunc_month|date_trunc('\''month'\'', s)|s
date_bin|date_bin('\''15 minutes'\'', s, '\''2000-01-01'\'')|s
age|age(s, '\''2000-01-01'\'')|s
tstz_date|z::date|z
ts_tstz|s::timestamptz|s
tstz_out|z::text|z
tstz_in|st::timestamptz|st
interval_out|v::text|v
interval_in|vt::interval|vt
random|random()|1
random_int|random(1, 1000)|1
random_numeric|random(0, 999.99)|1
uuid|gen_random_uuid()|1
clock|clock_timestamp()|1
char_int|to_char(i, '\''000000'\'')|i
char_float|to_char(f, '\''99,999.99'\'')|f
char_price|to_char(n, '\''FM99,999.00'\'')|n
char_day|to_char(z, '\''YYYY-MM-DD'\'')|z
char_time|to_char(z, '\''YYYY-MM-DD HH24:MI:SS'\'')|z
char_words|to_char(z, '\''FMDay, DD Mon YYYY'\'')|z
to_number|to_number(nt, '\''99G999D99'\'')|nt
to_date|to_date(zt, '\''YYYY-MM-DD'\'')|zt
to_timestamp|to_timestamp(zt, '\''YYYY-MM-DD HH24:MI:SS'\'')|zt
any_3|i = any('\''{0,3,6}'\'')|i
any_100|i = any('\''{'$(seq -s, 0 3 297)'}'\'')|i
any_10000|i = any('\''{'$(seq -s, 0 3 29997)'}'\'')|i
any_names|w = any('\''{'$(seq -s, -f 'name_%g' 0 31 589)'}'\'')|w
any_column|5 = any(ia)|ia
subscript|ia[2]|ia
subscript_text|ta[3]|ta
slice|ia[2:3]|ia
build|array[i, i]|i
array_length|array_length(ia, 1)|ia
append|array_append(ia, i)|ia
array_cat|array_cat(ia, ia)|ia
contains|ia @> '\''{5,7}'\''|ia
array_position|array_position(ia, 5)|ia
array_remove|array_remove(ia, 5)|ia
to_string|array_to_string(ia, '\'','\'')|ia
string_to|string_to_array(iat, '\'','\'')|iat
array_out|ia::text|ia
array_in|iat::int4[]|iat
array_eq|ia = ia|ia
json_in|jt::json|jt
jsonb_in|jt::jsonb|jt
jsonb_out|jb::text|jb
jsonb_eq|jb = jb|jb
jsonb_lt|jb < '\''{"id": 5}'\''|jb
jsonb_contains|jb @> '\''{"tags": ["tag_5"]}'\''|jb
jsonb_contains_deep|jb @> '\''{"active": true, "address": {"geo": [12.5]}}'\''|jb
jsonb_int|jn::int4|jn
jsonb_get|jb -> '\''active'\''|jb
jsonb_get_text|jb ->> '\''name'\''|jb
jsonb_path_text|jb #>> '\''{address,geo,1}'\''|jb
jsonb_subscript|jb['\''address'\'']['\''geo'\''][1]|jb
jsonb_exists|jb ? '\''note'\''|jb
json_get|js -> '\''active'\''|js
json_get_text|js ->> '\''name'\''|js
json_path_text|js #>> '\''{address,geo,1}'\''|js
jsonb_concat|jsonb_concat(jb, '\''{"active": false, "extra": [1, 2]}'\'')|jb
jsonb_delete|jb - '\''address'\''|jb
jsonb_delete_path|jb #- '\''{address,geo,1}'\''|jb
jsonb_set|jsonb_set(jb, '\''{address,geo,1}'\'', '\''7'\'')|jb
jsonb_insert|jsonb_insert(jb, '\''{address,geo,1}'\'', '\''7'\'', true)|jb
jsonb_strip_nulls|jsonb_strip_nulls(jb)|jb
json_strip_nulls|json_strip_nulls(js)|js
json_object|json_object(ta, ta)|ta
jsonb_object|jsonb_object(ta, ta)|ta
re_literal|t ~ '\''99 of'\''|t
re_digits|t ~ '\''[0-9]{5}'\''|t
re_icase|t ~* '\''table, 7'\''|t
re_similar|t similar to '\''Row %[17]7'\''|t
re_substring|substring(t from '\''([0-9]+) of'\'')|t
re_replace|regexp_replace(t, '\''[0-9]+'\'', '\''#'\'')|t
re_replace_all|regexp_replace(t, '\''([a-z])([a-z])'\'', '\''\2\1'\'', '\''g'\'')|t
re_count|regexp_count(t, '\''[a-z]+'\'')|t
re_match|regexp_match(t, '\''([0-9]+) of the ([A-Z]+)'\'')|t
re_split|regexp_split_to_array(t, '\''\s+'\'')|t
inet_out|text(a)|a
inet6_out|text(a6)|a6
inet_in|at::inet|at
inet6_in|a6t::inet|a6t
inet_host|host(a)|a
inet_network|network(a)|a
inet_within|a << inet '\''10.1.0.0/16'\''|a
inet_add|a + 77|a
inet_masklen|set_masklen(a, 16)|a
inet_lt|a < inet '\''10.1.0.0/16'\''|a
mac_out|m::text|m
mac_in|mt::macaddr|mt
mac_trunc|trunc(m)|m
json_build_object|json_build_object('\''id'\'', jn::int4, '\''name'\'', iat, '\''active'\'', true, '\''tags'\'', ta)|ta
jsonb_build_object|jsonb_build_object('\''id'\'', jn::int4, '\''name'\'', iat, '\''active'\'', true, '\''tags'\'', ta)|ta
json_build_array|json_build_array(jn::int4, iat, true, ta)|ta
jsonb_build_array|jsonb_build_array(jn::int4, iat, true, ta)|ta
to_json|to_json(ta)|ta
to_jsonb|to_jsonb(ta)|ta
jsonpath_in|pt::jsonpath|pt
jsonpath_out|pp::text|pp
bit_out|bi::text|bi
bits_out|bl::text|bl
bit_in|bit::"bit"|bit
bits_in|blt::varbit|blt
bit_and|bi & x'\''0f0f0f'\''|bi
bits_xor|bl # bl|bl
bits_not|~bl|bl
bits_shift|bl << 13|bl
bit_cat|bitcat(bi, b'\''101'\'')|bi
bits_cat|bitcat(b'\''101'\'', bl)|bl
bits_part|substring(bl, 14, 100)|bl
bits_count|bit_count(bl)|bl
bits_find|position(b'\''1111111111'\'' in bl)|bl
bit_int|bi::int4|bi
bit_length|bi::bit(32)|bi
bit_lt|bi < x'\''0f0f0f'\''|bi
jsonb_path_opr|jb @? '\''$.tags[*] ? (@ == "tag_5")'\''|jb
jsonb_path_match|jb @@ '\''$.price > 500'\''|jb
jsonb_path_exists|jsonb_path_exists(jb, '\''$.address.geo[1] ? (@ > 90 && @ < 170)'\'')|jb
jsonb_path_like|jsonb_path_exists(jb, '\''$.name ? (@ like_regex "_9+[0-4]")'\'')|jb
jsonb_path_deep|jsonb_path_exists(jb, '\''$.** ? (@ == "Springfield")'\'')|jb
jsonb_path_first|jsonb_path_query_first(jb, '\''$.address.geo[*] ? (@ > 100)'\'')|jb
jsonb_path_array|jsonb_path_query_array(jb, '\''$.address.geo[1] * 2'\'')|jb
money_out|mo::text|mo
money_in|mot::money|mot
money_add|mo + mo|mo
money_int|mo * 3|mo
money_float|mo * 1.1::float8|mo
money_div|mo / '\''3'\''::money|mo
money_numeric|mo::numeric|mo
money_words|cash_words(mo)|mo
money_lt|mo < '\''500'\''|mo
name_cut|nl::name|nl
name_eq|nm = '\''orders_50'\''|nm
name_like|nm like '\''%\_50%'\''|nm
varchar_lt|vc < '\''orders_50'\''|vc
char_out|nc::text|nc
char_eq|nc = '\''F'\''|nc
char_int|nc::int|nc
convert_from|convert_from(nb, '\''UTF8'\'')|nb
convert_to|convert_to(nl, '\''LATIN1'\'')|nl
jsonb_path_before|jsonb_path_exists(jd, '\''$ ? (@.datetime() < "2012-07-01".datetime())'\'')|jd
jsonb_path_time|jsonb_path_query_first(jd, '\''$.datetime()'\'')|jd
jsonb_path_form|jsonb_path_query_first(jd, '\''$.datetime("yyyy-mm-dd\"T\"HH24:MI:SS.US")'\'')|jd
tsv_vector|to_tsvector('\''english'\'', doc)|doc
tsv_query|plainto_tsquery('\''english'\'', nl)|nl
tsv_match|sv @@ '\''databas & search'\''|sv
tsv_match_none|sv @@ '\''zebra | apple'\''|sv
tsv_match_phrase|sv @@ '\''index <-> document'\''|sv
tsv_match_prefix|sv @@ '\''wareh:*'\''|sv
tsv_match_text|doc @@ '\''search'\''::tsquery|doc
tsv_rank|ts_rank(sv, '\''databas & search'\'')|sv
tsv_rank_cd|ts_rank_cd(sv, '\''databas & search'\'')|sv
tsv_out|sv::text|sv
tsv_in|svt::tsvector|svt
tsv_concat|sv || sv|sv
tsv_strip|strip(sv)|sv
tsv_weight|setweight(sv, '\''A'\'')|sv
tsv_length|length(sv)|sv
tsv_eq|sv = sv|sv
tsv_array|tsvector_to_array(sv)|sv
tsq_out|sq::text|sq
tsq_in|sqt::tsquery|sqt
tsq_and|sq && '\''row'\''|sq
tsq_rewrite|ts_rewrite(sq, '\''databas'\'', '\''databas | store'\'')|sq
tsv_headline|ts_headline('\''english'\'', doc, '\''databas & search'\'')|doc
tsv_fragments|ts_headline('\''english'\'', doc, '\''databas & search'\'', '\''MaxFragments=2, MaxWords=8, MinWords=3'\'')|doc'
calls=$(grep -E "^(${PSCALE_ONLY:-.*})\|" <<<"$calls")

{
  echo "set timezone = 'America/New_York';
  create temp table fb as select (i * 7919 % 100003)::int4 as i,
    (i * 7919 % 100003) / 64.0::float8 as f, ((i * 7919 % 100003) / 100.0)::numeric(12,2) as n,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97) as t,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97)::bytea as b, format('name_%s', i * 7919 % 100003) as w,
    s, s at time zone 'UTC' as z, v,
    to_char((i * 7919 % 100003) / 100.0, 'FM99,999.00') as nt, to_char(s at time zone 'UTC', 'YYYY-MM-DD HH24:MI:SS') as zt, (s at time zone 'UTC')::text as st, v::text as vt,
    ia, ia::text as iat, array[format('name_%s', n), 'x', format('name_%s', n)] as ta,
    jt, jt::jsonb as jb, jt::json as js, n::text::jsonb as jn, to_jsonb(s + interval '2 microseconds') as jd,
    at::inet as a, at, a6t::inet as a6, a6t, mt::macaddr as m, mt::macaddr::text as mt,
    pt, pt::jsonpath as pp,
    n::bit(24)::\"bit\" as bi, n::bit(24)::text as bit,
    repeat(n::bit(24)::text, 21)::varbit as bl, repeat(n::bit(24)::text, 21) as blt,
     ((n * 12345 - 99999) / 100.0)::money as mo, ((n * 12345 - 99999) / 100.0)::money::text as mot,
     ('orders_' || n)::name as nm, repeat('pg_index_é', 7) || n as nl,
     chr((65 + n % 26)::int)::\"char\" as nc, convert_to(repeat('café ', 8) || n, 'UTF8') as nb,
     ('orders_' || n)::varchar as vc
    from generate_series(0, $((rows - 1))::int8) i,
    lateral (select i * 7919 % 100003 as n) n,
    lateral (select timestamp '2000-01-01' + n * 7654.321987 * interval '1 second' as s,
      make_interval(months => (n % 30)::int, days => (n % 40)::int, secs => n * 1.234567) as v) x,
    lateral (select array[n, n % 7, n % 1000, 5]::int4[] as ia) y,
    lateral (select format('{\"id\": %s, \"name\": \"name_%s\", \"price\": %s.%s, \"active\": true, \"tags\": [\"red\", \"tag_%s\", \"x\"], \"address\": {\"city\": \"Springfield\", \"zip\": \"%s\", \"geo\": [12.5, %s]}, \"note\": null}',
      n, n, n / 100, lpad((n % 100)::text, 2, '0'), n % 7, n, n % 180) as jt,
      format('\$.items[*] ? (@.id == %s && @.name starts with \"name\").price', n) as pt) j,
    lateral (select format('10.%s.%s.%s/24', n >> 16, n >> 8 & 255, n & 255) as at,
      format('2001:db8:%s::%s', to_hex(n % 65536), to_hex(n / 7)) as a6t,
      lpad(to_hex(n * 2654435761 % (1::int8 << 48)), 12, '0') as mt) k;
  -- Apart, for values in rows so wide would be kept out of line, and reading them would count.
  create temp table fs as select doc, to_tsvector('english', doc) as sv, to_tsvector('english', doc)::text as svt,
    sqt::tsquery as sq, sqt, repeat('pg_index_é', 7) || n as nl
    from generate_series(0, $((rows - 1))::int8) i, lateral (select i * 7919 % 100003 as n) n,
    lateral (select format('Row %s of the running databases stores indexed documents about searching rows quickly, while the merchants of harbour %s were worried that their warehouses would stand empty', n, n % 97) as doc,
      format('word_%s & (databas | !search) <-> index:*A', n) as sqt) s;
  analyze fs;
  analyze fb; set jit = off; set max_parallel_workers_per_gather = 0;"
  while read -r line; do
    # A call may hold a `|`, a name and a column never.
    name=${line%%|*} column=${line##*|} call=${line#*|} call=${call%|*}
    from=fb
    [[ $name != tsv_* && $name != tsq_* ]] || from=fs
    for e in "$column" "$call"; do
      # The best of three.
      for _ in 1 2 3; do echo "\\echo $name"; echo "explain (analyze, timing off, summary on) select $e from $from;"; done
    done
  done <<<"$calls"
} >"$tmp/pg.sql"
psql -X -q -A -t -v ON_ERROR_STOP=1 "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"
cargo bench -q -p pscale-exec --bench funcs --bench times --bench draws \
  --bench formats --bench arrays --bench json --bench patterns --bench nets --bench bits --bench money --bench names --bench searches -- --warm-up-time 0.3 --measurement-time 0.7 \
  --sample-size 20 --output-format bencher "funcs/(${PSCALE_ONLY:-.*})\$" >"$tmp/ours.txt"

python3 - "$tmp" "$rows" <<'P'
import re, sys

tmp, rows = sys.argv[1], int(sys.argv[2])
times, name = {}, None
for line in open(f"{tmp}/pg.txt"):
    m = re.match(r"Execution Time: ([\d.]+) ms", line)
    if m:
        times.setdefault(name, []).append(float(m[1]))
    elif re.fullmatch(r"\w+", line.strip()):
        name = line.strip()
for m in re.finditer(r"funcs/(\w+) .*?([\d,]+) ns/iter", open(f"{tmp}/ours.txt").read()):
    t = times[m[1]]
    theirs = (min(t[3:]) - min(t[:3])) * 1e6 / rows
    ours = int(m[2].replace(",", "")) / 2048
    print(f"{m[1]:<14} postgres {theirs:7.1f} ns  pscale-exec {ours:7.1f} ns  {theirs / ours:5.1f}x")
P
