-- name|statement: what shapes.rs and scripts/shapes-vs-pg.sh time. Postgres reads no column of a
-- plain SELECT * under EXPLAIN, so the statements that measure reading columns count them.
scan_count|SELECT count(*) FROM facts
scan_all|SELECT count(id), count(uniq), count(few), count(many), count(skew), count(half), count(rare), count(f), count(b), count(d), count(ts), count(price), count(big), count(u) FROM facts
scan_one_of_40|SELECT c39 FROM wide
scan_40|SELECT count(c0), count(c1), count(c2), count(c3), count(c4), count(c5), count(c6), count(c7), count(c8), count(c9), count(c10), count(c11), count(c12), count(c13), count(c14), count(c15), count(c16), count(c17), count(c18), count(c19), count(c20), count(c21), count(c22), count(c23), count(c24), count(c25), count(c26), count(c27), count(c28), count(c29), count(c30), count(c31), count(c32), count(c33), count(c34), count(c35), count(c36), count(c37), count(c38), count(c39) FROM wide
scan_text|SELECT title, body FROM strings
filter_none|SELECT id FROM facts WHERE many < 0
filter_1pct|SELECT id, price, u FROM facts WHERE many < 500
filter_half|SELECT id, price, u FROM facts WHERE many < 25000
filter_most|SELECT id, price, u FROM facts WHERE many < 49500
filter_1pct_wide|SELECT * FROM wide WHERE c1 < 10
filter_1pct_text|SELECT * FROM strings WHERE id % 100 = 7
filter_and|SELECT id FROM facts WHERE few = 3 AND f < 5000 AND b AND half > 500
filter_or|SELECT id FROM facts WHERE few = 3 OR f < 500 OR skew = 7
filter_in_10|SELECT id FROM facts WHERE many IN (1, 5, 90, 777, 1200, 4000, 9000, 17000, 33000, 49000)
filter_null|SELECT id FROM facts WHERE rare IS NOT NULL
filter_between_date|SELECT id FROM facts WHERE d BETWEEN '2003-01-01' AND '2003-12-31'
filter_numeric|SELECT id FROM facts WHERE price > 99000.5
filter_uuid|SELECT id FROM facts WHERE u < '10000000-0000-0000-0000-000000000000'
filter_text_eq|SELECT id FROM strings WHERE state = 'paid'
filter_text_in|SELECT id FROM strings WHERE state IN ('paid', 'returned')
filter_text_range|SELECT id FROM strings WHERE code >= 'k100000' AND code < 'k110000'
arith_int|SELECT id * 3 + many - few FROM facts
arith_float|SELECT f * 1.5 + many / 3.0::float8 FROM facts
arith_numeric|SELECT price * 1.0825 + 5 FROM facts
arith_numeric_big|SELECT big + price FROM facts
arith_half_null|SELECT half * 2 + rare FROM facts
div_mod|SELECT id / 7, id % 7 FROM facts
case_when|SELECT CASE WHEN many < 1000 THEN 'low' WHEN many < 40000 THEN 'mid' ELSE 'high' END FROM facts
cast_int_text|SELECT id::text, many::text FROM facts
cast_float_text|SELECT f::text FROM facts
cast_numeric_text|SELECT price::text FROM facts
cast_ts_text|SELECT ts::text, d::text FROM facts
cast_text_int|SELECT substr(code, 2)::int FROM strings
cast_text_numeric|SELECT price::text::numeric FROM facts
cast_text_bool|SELECT b::text::bool FROM facts
cast_float_int|SELECT f::int FROM facts
cast_int_small|SELECT few::smallint, uniq::int FROM facts
cast_float_numeric|SELECT f::numeric FROM facts
cast_numeric_float|SELECT price::float8, big::float8 FROM facts
cast_numeric_int|SELECT price::int, price::numeric(12,1) FROM facts
cast_int_numeric|SELECT many::numeric FROM facts
date_trunc|SELECT date_trunc('month', ts) FROM facts
extract_year|SELECT extract(year FROM ts), extract(dow FROM d) FROM facts
agg_plain|SELECT count(*), sum(many), avg(f), min(ts), max(price) FROM facts
agg_nulls|SELECT count(half), sum(half), count(rare), max(rare) FROM facts
agg_filter|SELECT count(*) FILTER (WHERE few = 1), sum(f) FILTER (WHERE b) FROM facts
agg_numeric|SELECT sum(price), avg(price) FROM facts
agg_numeric_big|SELECT sum(big) FROM facts
agg_expr|SELECT sum(price * (1 - 0.05) * (1 + 0.08)) FROM facts
agg_min_text|SELECT min(title), max(email) FROM strings
group_few|SELECT few, count(*), sum(f), avg(many) FROM facts GROUP BY few
group_many|SELECT many, count(*), sum(f) FROM facts GROUP BY many
group_skew|SELECT skew, count(*), sum(f) FROM facts GROUP BY skew
group_uniq|SELECT uniq, count(*), sum(f) FROM facts GROUP BY uniq
group_two|SELECT few, d, sum(many) FROM facts GROUP BY few, d
group_date|SELECT date_trunc('month', ts), count(*) FROM facts GROUP BY 1
group_numeric|SELECT price, count(*) FROM facts GROUP BY price
group_numeric_sum|SELECT few, sum(price), avg(price), max(price) FROM facts GROUP BY few
group_uuid|SELECT u, count(*) FROM facts GROUP BY u
group_half_null|SELECT half, count(*), sum(rare) FROM facts GROUP BY half
group_text_few|SELECT state, count(*) FROM strings GROUP BY state
group_text_uniq|SELECT email, count(*) FROM strings GROUP BY email
group_text_long|SELECT body, count(*) FROM strings GROUP BY body
group_min_text|SELECT state, min(title), max(email) FROM strings GROUP BY state
group_code_max|SELECT code, max(title) FROM strings GROUP BY code
distinct_count|SELECT count(DISTINCT many) FROM facts
distinct_group|SELECT few, count(DISTINCT many) FROM facts GROUP BY few
sort_int|SELECT id, many FROM facts ORDER BY many
sort_uniq|SELECT id, uniq FROM facts ORDER BY uniq DESC
sort_few|SELECT id, few FROM facts ORDER BY few
sort_two|SELECT id FROM facts ORDER BY few, f DESC
sort_nulls|SELECT id FROM facts ORDER BY rare, id
sort_numeric|SELECT id FROM facts ORDER BY price
sort_text|SELECT id FROM strings ORDER BY email
sort_text_prefix|SELECT id FROM strings ORDER BY title
sort_wide|SELECT * FROM wide ORDER BY c1, c0
sort_sorted|SELECT id, f FROM facts ORDER BY id + 0
top_10|SELECT * FROM facts ORDER BY f LIMIT 10
top_10_text|SELECT id, title FROM strings ORDER BY title, id LIMIT 10
top_10000|SELECT id, f FROM facts ORDER BY f LIMIT 10000
join_uniq|SELECT count(*) FROM facts a JOIN facts b ON a.id = b.uniq
join_small|SELECT a.id, b.c1 FROM facts a JOIN wide b ON a.many = b.c0
join_payload|SELECT a.id, b.title, b.email FROM facts a JOIN strings b ON a.uniq = b.id
join_selective|SELECT a.id, b.c1 FROM facts a JOIN wide b ON a.uniq = b.c0 WHERE b.c1 < 10
join_text|SELECT count(*) FROM strings a JOIN strings b ON a.email = b.email
join_two_keys|SELECT count(*) FROM facts a JOIN facts b ON a.few = b.few AND a.id = b.uniq
join_skew|SELECT count(*) FROM facts a JOIN wide b ON a.skew = b.c1
join_left|SELECT a.id, b.c2 FROM facts a LEFT JOIN wide b ON a.uniq = b.c0
join_full|SELECT count(*), count(a.id), count(b.id) FROM facts a FULL JOIN facts b ON a.id = b.uniq
join_full_half|SELECT a.id, b.title FROM facts a FULL JOIN strings b ON a.uniq = b.id + 100000
join_full_small|SELECT a.id, b.c2 FROM facts a FULL JOIN wide b ON a.uniq = b.c0 + 150000
join_full_test|SELECT count(*), count(b.id) FROM facts a FULL JOIN facts b ON a.id = b.uniq AND a.few < b.few
join_numeric|SELECT count(*) FROM facts a JOIN facts b ON a.price = b.price
join_uuid|SELECT count(*) FROM facts a JOIN facts b ON a.u = b.u
semi|SELECT count(*) FROM facts a WHERE EXISTS (SELECT 1 FROM wide b WHERE b.c0 = a.uniq)
anti|SELECT count(*) FROM facts a WHERE NOT EXISTS (SELECT 1 FROM wide b WHERE b.c0 = a.uniq)
in_subquery|SELECT id FROM facts WHERE many IN (SELECT c4 FROM wide)
like_prefix|SELECT count(*) FROM strings WHERE title LIKE 'the quick%'
like_middle|SELECT count(*) FROM strings WHERE title LIKE '%fox%dog%'
like_long|SELECT count(*) FROM strings WHERE body LIKE '%invoice invoice invoice%'
like_utf8|SELECT count(*) FROM strings WHERE place LIKE '__京%'
ilike|SELECT count(*) FROM strings WHERE title ILIKE '%FOX%'
regex_simple|SELECT count(*) FROM strings WHERE title ~ 'fox'
regex_class|SELECT count(*) FROM strings WHERE email ~ '^[a-z]+[0-9]+@example-[0-9]{2}\.com$'
regex_alt|SELECT count(*) FROM strings WHERE title ~ '(fox|dog|order) (over|of)'
regex_long|SELECT count(*) FROM strings WHERE body ~ 'invoice (a|of) invoice'
regex_icase|SELECT count(*) FROM strings WHERE title ~* 'FOX (jumps|over)'
regex_utf8|SELECT count(*) FROM strings WHERE place ~ '^\w+ 9\d+$'
regex_replace|SELECT regexp_replace(title, '[aeiou]+', '*', 'g') FROM strings
regex_replace_ref|SELECT regexp_replace(email, '^(.*)@(.*)$', '\2 at \1') FROM strings
regex_match|SELECT (regexp_match(email, '([0-9]+)@'))[1] FROM strings
regex_split|SELECT regexp_split_to_array(title, '\s+') FROM strings
regex_backref|SELECT count(*) FROM strings WHERE title ~ '(\w+) \1'
text_lower|SELECT lower(title), upper(email) FROM strings
text_lower_utf8|SELECT upper(place) FROM strings
text_lower_long|SELECT upper(body) FROM strings
text_length|SELECT length(title), length(body) FROM strings
text_length_utf8|SELECT length(place) FROM strings
text_substr|SELECT substr(title, 3, 10), left(body, 50) FROM strings
text_substr_utf8|SELECT substr(place, 2, 4) FROM strings
text_concat|SELECT state || '-' || code || ':' || id FROM strings
text_concat_ws|SELECT concat_ws(',', state, code, id) FROM strings
text_replace|SELECT replace(title, 'fox', 'cat') FROM strings
text_replace_long|SELECT replace(body, 'invoice', 'bill') FROM strings
text_split_part|SELECT split_part(csv, ',', 2) FROM strings
text_split|SELECT string_to_array(csv, ',') FROM strings
text_strpos|SELECT strpos(title, 'dog'), strpos(body, 'warehouse warehouse') FROM strings
text_trim|SELECT trim(both 'aeiou ' from title) FROM strings
text_pad|SELECT lpad(code, 12, '0') FROM strings
text_reverse|SELECT reverse(title) FROM strings
text_initcap|SELECT initcap(title) FROM strings
text_md5|SELECT md5(email) FROM strings
text_md5_long|SELECT md5(body) FROM strings
text_format|SELECT format('%s <%s>', title, email) FROM strings
bytea_encode|SELECT encode(raw, 'hex'), encode(raw, 'base64') FROM strings
bytea_sha256|SELECT sha256(raw) FROM strings
to_char_ts|SELECT to_char(ts, 'YYYY-MM-DD HH24:MI:SS') FROM facts
to_char_num|SELECT to_char(price, 'FM999,999.00') FROM facts
round_numeric|SELECT round(price, 1), trunc(price) FROM facts
array_any|SELECT id FROM facts WHERE few = ANY (ARRAY[1, few, 3])
array_build|SELECT ARRAY[few, many, skew] FROM facts
array_agg_group|SELECT few, array_agg(many) FROM facts GROUP BY few
string_agg_group|SELECT many % 1000, string_agg(d::text, ',') FROM facts GROUP BY 1
unnest|SELECT count(*) FROM facts, unnest(ARRAY[few, many, skew]) x
series|SELECT count(*) FROM generate_series(1, 200000) x WHERE x % 3 = 0
row_make|SELECT x FROM facts x
row_text|SELECT length(x::text) FROM facts x
row_json|SELECT row_to_json(x) FROM facts x
row_json_strings|SELECT row_to_json(s) FROM strings s
row_json_agg|SELECT length(json_agg(x)::text) FROM facts x
row_sort|SELECT id FROM facts ORDER BY row(few, many)
row_pairs|SELECT count(*) FROM facts WHERE (few, many) > (3, 500)
row_group|SELECT row(few, rare), count(*) FROM facts GROUP BY 1
row_outer|SELECT count(length(m::text)) FROM facts f LEFT JOIN (SELECT id, few FROM facts) m ON m.id = f.many
row_field|SELECT sum((s.r).many) FROM (SELECT x r FROM facts x) s WHERE (s.r).few = 3
json_get_small|SELECT j ->> 'name' FROM small
json_get_medium|SELECT j ->> 'field_7' FROM medium
json_get_large|SELECT j ->> 'field_59' FROM large
json_path_small|SELECT j #>> '{address,city}' FROM small
json_in_small|SELECT t::json FROM small
json_in_large|SELECT t::json FROM large
jsonb_in_small|SELECT t::jsonb FROM small
jsonb_in_medium|SELECT t::jsonb FROM medium
jsonb_in_large|SELECT t::jsonb FROM large
jsonb_out_small|SELECT b::text FROM small
jsonb_out_medium|SELECT b::text FROM medium
jsonb_out_large|SELECT b::text FROM large
jsonb_get_small|SELECT b ->> 'name', b -> 'age' FROM small
jsonb_get_medium|SELECT b ->> 'field_7' FROM medium
jsonb_get_large|SELECT b ->> 'field_59' FROM large
jsonb_get_int|SELECT sum((b ->> 'age')::int) FROM small
jsonb_get_deep|SELECT b -> 'address' ->> 'zip' FROM small
jsonb_item|SELECT b -> 'items' -> 200 ->> 'sku' FROM large
jsonb_contains|SELECT count(*) FROM small WHERE b @> '{"active": true, "tags": ["t3"]}'
jsonb_contains_large|SELECT count(*) FROM large WHERE b @> '{"items": [{"sku": "s77"}]}'
jsonb_exists|SELECT count(*) FROM medium WHERE b ? 'field_7'
jsonb_group|SELECT b -> 'age', count(*) FROM small GROUP BY 1
jsonb_eq|SELECT count(*) FROM small WHERE b -> 'address' = '{"city": "Springfield", "zip": "00042"}'
jsonb_path|SELECT count(*) FROM medium WHERE b @@ '$.items[*].qty > 8'
jsonb_path_filter|SELECT jsonb_path_query_array(b, '$.items[*] ? (@.price > 400).sku') FROM medium
jsonb_path_large|SELECT jsonb_path_query_array(b, '$.items[*] ? (@.price > 400).sku') FROM large
jsonb_elements|SELECT count(e ->> 'sku') FROM medium, jsonb_array_elements(b -> 'items') e
jsonb_each|SELECT count(k) FROM medium, jsonb_each_text(b) e(k, v)
jsonb_record|SELECT sum(r.age) FROM small, jsonb_to_record(b) r(name text, age int, active bool)
json_record|SELECT sum(r.age) FROM small, json_to_record(j) r(name text, age int, active bool)
json_record_wide|SELECT count(r.field_9) FROM medium, json_to_record(j) r(id int, name text, age int, score float8, field_0 int, field_3 int, field_6 int, field_9 int, field_1 text, field_4 text)
json_recordset|SELECT sum(r.qty) FROM medium, json_to_recordset(j -> 'items') r(sku text, qty int, price numeric)
jsonb_recordset|SELECT sum(r.qty) FROM medium, jsonb_to_recordset(b -> 'items') r(sku text, qty int, price numeric)
jsonb_set|SELECT jsonb_set(b, '{address,zip}', '"1"') FROM small
jsonb_delete|SELECT b - 'tags' FROM small
jsonb_concat|SELECT b || '{"x": 1}' FROM small
jsonb_build|SELECT jsonb_build_object('id', id, 'few', few, 'price', price, 'at', ts) FROM facts
json_build|SELECT json_build_object('id', id, 'few', few, 'price', price, 'at', ts) FROM facts
jsonb_agg_group|SELECT few, jsonb_agg(many) FROM facts GROUP BY few
jsonb_pretty|SELECT jsonb_pretty(b) FROM small
not_in|SELECT count(*) FROM facts WHERE many NOT IN (SELECT c4 FROM wide WHERE c4 IS NOT NULL)
not_in_small|SELECT count(*) FROM facts WHERE half NOT IN (SELECT c1 FROM wide WHERE c0 + 0 < 500)
join_expr|SELECT count(*) FROM strings a JOIN strings b ON lower(a.email) = lower(b.email)
join_varchar|SELECT count(*) FROM strings a JOIN strings b ON a.email::varchar = b.email
union_all|SELECT id, price, u FROM facts UNION ALL SELECT c0, c1, NULL FROM wide
union_all_agg|SELECT few, sum(n) FROM (SELECT few, many AS n FROM facts UNION ALL SELECT skew, many FROM facts) s GROUP BY few
union_all_filter|SELECT * FROM (SELECT id, many, price FROM facts UNION ALL SELECT id, skew, price FROM facts) s WHERE many < 500
union_all_first|SELECT id, f FROM facts UNION ALL SELECT id, price FROM facts ORDER BY f LIMIT 10
union_ints|SELECT many FROM facts UNION SELECT half FROM facts
union_uniq|SELECT uniq FROM facts UNION SELECT id FROM facts
union_text|SELECT state FROM strings UNION SELECT title FROM strings
union_two|SELECT few, skew FROM facts UNION SELECT skew, few FROM facts
intersect_ints|SELECT many FROM facts INTERSECT SELECT half FROM facts
intersect_uniq|SELECT uniq FROM facts INTERSECT SELECT id FROM facts
intersect_all_ints|SELECT many FROM facts INTERSECT ALL SELECT half FROM facts
intersect_text|SELECT email FROM strings INTERSECT SELECT title FROM strings
except_ints|SELECT many FROM facts EXCEPT SELECT half FROM facts
except_uniq|SELECT uniq FROM facts EXCEPT SELECT id FROM facts WHERE id % 2 = 0
except_all_ints|SELECT many FROM facts EXCEPT ALL SELECT half FROM facts
except_small|SELECT id FROM small EXCEPT SELECT uniq FROM facts
with_twice|WITH x AS (SELECT few, many, sum(id) AS s FROM facts GROUP BY few, many) SELECT count(*) FROM x p JOIN x q ON p.many = q.many AND p.few = q.few + 1
with_kept|WITH x AS MATERIALIZED (SELECT id, many, price FROM facts) SELECT count(*), max(id), max(price) FROM x WHERE many < 25000
with_once|WITH x AS (SELECT id, many, price FROM facts) SELECT count(*), max(id), max(price) FROM x WHERE many < 25000
rec_count|WITH RECURSIVE x(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM x WHERE n < 100000) SELECT count(*), sum(n) FROM x
rec_count_union|WITH RECURSIVE x(n) AS (SELECT 1 UNION SELECT n + 1 FROM x WHERE n < 100000) SELECT count(*), sum(n) FROM x
rec_wide|WITH RECURSIVE x(n, d) AS (SELECT many, 0 FROM facts UNION ALL SELECT n / 2, d + 1 FROM x WHERE n > 0) SELECT d, count(*) FROM x GROUP BY d
rec_distinct|WITH RECURSIVE x(n) AS (SELECT many FROM facts UNION SELECT n / 2 FROM x) SELECT count(*) FROM x
rec_join_step|WITH RECURSIVE x(n, d) AS (SELECT id, 0 FROM small UNION ALL SELECT f.uniq, x.d + 1 FROM x JOIN facts f ON f.id = x.n WHERE x.d < 20) SELECT count(*), sum(n) FROM x
rec_join_long|WITH RECURSIVE x(n, d) AS (SELECT 1::bigint, 0 UNION ALL SELECT f.id, x.d + 1 FROM x JOIN facts f ON f.uniq = x.n WHERE x.d < 100) SELECT count(*), sum(n) FROM x
rec_dedup_step|WITH RECURSIVE x(n, d) AS (SELECT 1::bigint, 0 UNION ALL SELECT DISTINCT f.id, x.d + 1 FROM x JOIN facts f ON f.uniq = x.n WHERE x.d < 100) SELECT count(*), sum(n) FROM x
rec_text|WITH RECURSIVE x(n, s) AS (SELECT id, code FROM strings UNION ALL SELECT n, substr(s, 2) FROM x WHERE length(s) > 1) SELECT count(*), max(s) FROM x
win_row_number|SELECT max(n) FROM (SELECT row_number() OVER (PARTITION BY few ORDER BY id) AS n FROM facts) x
win_row_number_all|SELECT max(n) FROM (SELECT row_number() OVER () AS n FROM facts) x
win_rank|SELECT sum(r), sum(d) FROM (SELECT rank() OVER w AS r, dense_rank() OVER w AS d FROM facts WINDOW w AS (PARTITION BY few ORDER BY many)) x
win_lag|SELECT sum(id - p) FROM (SELECT id, lag(id) OVER (ORDER BY id) AS p FROM facts) x
win_lag_uuid|SELECT count(*), max(p::text) FROM (SELECT lag(u) OVER (PARTITION BY few ORDER BY id) AS p FROM facts) x
win_running_sum|SELECT max(s) FROM (SELECT sum(many) OVER (PARTITION BY few ORDER BY id) AS s FROM facts) x
win_running_numeric|SELECT max(s) FROM (SELECT sum(price) OVER (PARTITION BY few ORDER BY id) AS s FROM facts) x
win_moving_sum|SELECT max(s) FROM (SELECT sum(many) OVER (ORDER BY id ROWS BETWEEN 9 PRECEDING AND CURRENT ROW) AS s FROM facts) x
win_moving_max|SELECT sum(s) FROM (SELECT max(many) OVER (ORDER BY id ROWS BETWEEN 99 PRECEDING AND CURRENT ROW) AS s FROM facts) x
win_range|SELECT max(s) FROM (SELECT count(*) OVER (ORDER BY many RANGE BETWEEN 10 PRECEDING AND 10 FOLLOWING) AS s FROM facts) x
win_share|SELECT max(many - a) FROM (SELECT many, avg(many) OVER (PARTITION BY few) AS a FROM facts) x
win_small_parts|SELECT max(s) FROM (SELECT sum(id) OVER (PARTITION BY many) AS s FROM facts) x
win_two_orders|SELECT sum(a), sum(b) FROM (SELECT rank() OVER (ORDER BY many) AS a, rank() OVER (ORDER BY few) AS b FROM facts) x
win_top_each|SELECT count(*), sum(id) FROM (SELECT id, row_number() OVER (PARTITION BY few ORDER BY many, id) AS n FROM facts) x WHERE n <= 3
win_first_last|SELECT count(f), max(l) FROM (SELECT first_value(u) OVER w AS f, last_value(many) OVER w AS l FROM facts WINDOW w AS (PARTITION BY few ORDER BY id)) x
win_ntile|SELECT max(n) FROM (SELECT ntile(100) OVER (ORDER BY id) AS n FROM facts) x
win_grouped|SELECT few, sum(many), rank() OVER (ORDER BY sum(many) DESC) FROM facts GROUP BY few
win_moving_float|SELECT max(s) FROM (SELECT sum(f) OVER (ORDER BY id ROWS BETWEEN 49 PRECEDING AND CURRENT ROW) AS s FROM facts) x
win_exclude|SELECT max(s) FROM (SELECT sum(many) OVER (ORDER BY id ROWS BETWEEN 9 PRECEDING AND 9 FOLLOWING EXCLUDE CURRENT ROW) AS s FROM facts) x
win_nth|SELECT max(s) FROM (SELECT nth_value(many, 3) OVER (ORDER BY id ROWS BETWEEN 9 PRECEDING AND 9 FOLLOWING) AS s FROM facts) x
win_wide_rows|SELECT max(r), max(u::text), max(big), max(ts), max(price) FROM (SELECT *, rank() OVER (PARTITION BY few ORDER BY many) AS r FROM facts) x
win_running_max|SELECT max(s) FROM (SELECT max(price) OVER (PARTITION BY few ORDER BY id) AS s FROM facts) x
win_moving_avg_numeric|SELECT max(s) FROM (SELECT avg(price) OVER (ORDER BY id ROWS 19 PRECEDING) AS s FROM facts) x
win_moving_stddev|SELECT max(s) FROM (SELECT stddev(price) OVER (ORDER BY id ROWS 999 PRECEDING) AS s FROM facts) x
win_moving_all|SELECT count(*) FROM (SELECT bool_and(many > 5) OVER (ORDER BY id ROWS 999 PRECEDING) AS s FROM facts) x WHERE s
win_longest_text|SELECT count(s) FROM (SELECT max(body) OVER () AS s FROM strings) x
win_sparse_text|SELECT max(length(s)) FROM (SELECT string_agg(CASE WHEN id % 10000 = 0 THEN id::text END, ',') OVER (ORDER BY id) AS s FROM facts) x
sub_few_answers|SELECT sum((SELECT count(*) FROM medium m WHERE m.id % 10 < f.few)) FROM facts f WHERE f.id % 1000 = 1
sub_scan_top|SELECT id, (SELECT max(m.id % 1000) FROM medium m WHERE m.id % 50 = s.id % 50) FROM small s WHERE s.id % 250 = 1
sub_in_or|SELECT count(*) FROM facts WHERE few = 3 OR many IN (SELECT id FROM small)
sub_any_less|SELECT count(*) FROM small s WHERE s.id % 500 = 1 AND (s.id % 100 < ANY (SELECT m.id % 50 FROM medium m WHERE m.id % 7 = s.id % 7)) IS NOT FALSE
lat_values|SELECT count(l.x) FROM facts f, LATERAL (VALUES (f.few), (f.many)) l(x)
on_few|SELECT DISTINCT ON (few) few, id, f FROM facts ORDER BY few, uniq DESC
on_many|SELECT DISTINCT ON (many) many, id FROM facts ORDER BY many, id
on_text|SELECT DISTINCT ON (title) title, id FROM strings ORDER BY title, id DESC
on_two|SELECT DISTINCT ON (few, rare) id FROM facts ORDER BY few, rare, id
on_known|SELECT DISTINCT ON (few) few, id FROM facts WHERE few = 3 ORDER BY few, uniq DESC
