//! Key order against Postgres 17's btree order, recorded in `fixtures/key_order.txt`:
//! for each type, texts of values and their rank by `ORDER BY v` (equal values share one).
//!
//! `PSCALE_RECORD=1 PSCALE_PG17="host=..." cargo test -p pscale-catalog --test key_order`
//! records it again.

use std::fmt::Write as _;
use std::process::Command;

use pscale_catalog::key;
use pscale_exec::SqlState;
use pscale_exec::expr::Expr;
use pscale_exec::scalar::datetime::DateStyle;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Datum, SqlType, TypeKind};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/key_order.txt");

const TYPES: [(&str, TypeKind); 36] = [
    ("bool", TypeKind::Bool),
    ("int2", TypeKind::Int2),
    ("int4", TypeKind::Int4),
    ("int8", TypeKind::Int8),
    ("float8", TypeKind::Float8),
    ("numeric", TypeKind::Numeric),
    ("text", TypeKind::Text),
    ("varchar", TypeKind::Varchar),
    ("date", TypeKind::Date),
    ("timestamp", TypeKind::Timestamp),
    ("float4", TypeKind::Float4),
    ("bpchar", TypeKind::Bpchar),
    ("bytea", TypeKind::Bytea),
    ("uuid", TypeKind::Uuid),
    ("oid", TypeKind::Oid),
    ("time", TypeKind::Time),
    ("timetz", TypeKind::TimeTz),
    ("timestamptz", TypeKind::TimestampTz),
    ("interval", TypeKind::Interval),
    ("inet", TypeKind::Inet),
    ("cidr", TypeKind::Cidr),
    ("macaddr", TypeKind::Macaddr),
    ("macaddr8", TypeKind::Macaddr8),
    ("money", TypeKind::Money),
    ("name", TypeKind::Name),
    ("\"char\"", TypeKind::Char),
    ("varbit", TypeKind::Varbit),
    ("varbit[]", TypeKind::Varbit.array().unwrap()),
    ("inet[]", TypeKind::Inet.array().unwrap()),
    ("int4[]", TypeKind::Int4.array().unwrap()),
    ("text[]", TypeKind::Text.array().unwrap()),
    ("numeric[]", TypeKind::Numeric.array().unwrap()),
    ("bpchar[]", TypeKind::Bpchar.array().unwrap()),
    ("bool[]", TypeKind::Bool.array().unwrap()),
    ("jsonb", TypeKind::Jsonb),
    ("vector", TypeKind::Vector),
];

/// SQL that gives values of the type as column `v`: edges, then random ones of every magnitude.
fn values(name: &str) -> &'static str {
    match name {
        "bool" => "SELECT unnest(ARRAY[true, false]) v",
        "int2" => {
            "SELECT unnest('{-32768,-1,0,1,255,256,-256,32767}'::int2[]) v
             UNION SELECT ((random() - 0.5) * 65535)::int2 FROM generate_series(1, 150)"
        }
        "int4" => {
            "SELECT unnest('{-2147483648,-1,0,1,65536,-65536,2147483647}'::int4[]) v
             UNION SELECT ((random() - 0.5) * 2 ^ (random() * 32))::int4
             FROM generate_series(1, 200)"
        }
        "int8" => {
            "SELECT unnest('{-9223372036854775808,-1,0,1,9223372036854775807}'::int8[]) v
             UNION SELECT ((random() - 0.5) * 2 ^ (random() * 63))::int8
             FROM generate_series(1, 200)"
        }
        "float8" => {
            "SELECT unnest('{NaN,Infinity,-Infinity,0,-0,1,-1,5e-324,-5e-324,
                             1.7976931348623157e308,-1.7976931348623157e308}'::float8[]) v
             UNION ALL SELECT (random() - 0.5) * 10 ^ ((random() - 0.5) * 600)
             FROM generate_series(1, 200)"
        }
        "numeric" => {
            "SELECT unnest('{NaN,Infinity,-Infinity,0,0.000,1,1.0,1.000,10,100,99,-1,-1.00,-10,
                 0.1,0.10,0.01,-0.1,-0.01,0.099,12,1.2,120,123,12.3,1.23,-12,-1.2,-123,-12.3,
                 99999999999999999999999999999999999999,-99999999999999999999999999999999999999,
                 0.00000000000000000000000000000000000001,18446744073709551615,
                 18446744073709551616,170141183460469231731687303715884105727,
                 -170141183460469231731687303715884105727,
                 100000000000000000000000000000000000000}'::numeric[]) v
             UNION ALL SELECT round(((random() - 0.5) * 10 ^ (random() * 15))::numeric,
                                    (random() * 6)::int)
             FROM generate_series(1, 400)
             UNION ALL SELECT ((random() - 0.5) * 10 ^ ((random() - 0.5) * 20))::numeric
             FROM generate_series(1, 200)"
        }
        "text" | "varchar" => {
            "SELECT unnest(ARRAY['', ' ', 'a', 'A', 'aa', 'ab', 'a b', 'a!', 'z', 'é', 'ü', 'ß',
                 '日本', '日', '😀', E'\\x01', E'a\\x01', E'\\x7f', '0', '00', '01', '1']) v
             UNION SELECT left(md5(random()::text), (random() * 5)::int)
             FROM generate_series(1, 200)"
        }
        "date" => {
            "SELECT unnest('{infinity,-infinity,2000-01-01,1999-12-31,0001-01-01,
                             4713-01-01 BC,5874897-12-31}'::date[]) v
             UNION SELECT '2000-01-01'::date + ((random() - 0.5) * 2000000)::int
             FROM generate_series(1, 200)"
        }
        "timestamp" => {
            "SELECT unnest('{infinity,-infinity,2000-01-01,1999-12-31 23:59:59.999999,
                             4713-01-01 BC}'::timestamp[]) v
             UNION SELECT '2000-01-01'::timestamp + (random() - 0.5) * interval '4000 years'
             FROM generate_series(1, 200)"
        }
        "float4" => {
            "SELECT unnest('{NaN,Infinity,-Infinity,0,-0,1,-1,1e-45,-1e-45,
                             3.4028235e38,-3.4028235e38}'::float4[]) v
             UNION ALL SELECT ((random() - 0.5) * 10 ^ ((random() - 0.5) * 70))::float4
             FROM generate_series(1, 200)"
        }
        "bpchar" => {
            "SELECT unnest(ARRAY['', 'a', 'A', 'a!', 'a b', 'é', '日本', E'a\\x01']::bpchar[]) v
             UNION ALL SELECT unnest(ARRAY[' ', 'a  ', 'a b ', 'é ', '  a']::bpchar[])
             UNION ALL SELECT left(md5(random()::text), (random() * 5)::int)::bpchar(4)
             FROM generate_series(1, 200)"
        }
        "bytea" => {
            "SELECT unnest('{\"\",\"\\\\x00\",\"\\\\x0000\",\"\\\\x0001\",\"\\\\x00ff\",\"\\\\x01\",
                             \"\\\\xff\",\"\\\\xff00\",\"\\\\xffff\",\"\\\\x6100\",\"\\\\x61\",\"\\\\x6101\"}'::bytea[]) v
             UNION SELECT decode(translate(left(md5(random()::text), 2 * (random() * 4)::int),
                                           '23456789abcde', '000000ff11111'), 'hex')
             FROM generate_series(1, 300)"
        }
        "uuid" => {
            "SELECT unnest(ARRAY['00000000-0000-0000-0000-000000000000',
                 'ffffffff-ffff-ffff-ffff-ffffffffffff', '7fffffff-ffff-ffff-ffff-ffffffffffff',
                 '80000000-0000-0000-0000-000000000000']::uuid[]) v
             UNION SELECT md5(random()::text)::uuid FROM generate_series(1, 200)"
        }
        "oid" => {
            "SELECT unnest('{0,1,2147483647,2147483648,4294967295}'::oid[]) v
             UNION SELECT (random() * 2 ^ (random() * 32))::int8::oid
             FROM generate_series(1, 200)"
        }
        "inet" => {
            "SELECT unnest('{0.0.0.0/0,0.0.0.1/0,0.0.0.0,255.255.255.255,255.0.0.0/8,255.0.0.1/8,
                             10.0.0.0/8,10.0.0.0/9,10.0.0.1/8,10.128.0.0/9,::/0,::1/0,::,::1,
                             ffff::/16,ffff:8000::/16,ffff:8000::/17}'::inet[]) v
             UNION SELECT set_masklen(('10.' || (random() * 3)::int || '.0.' ||
                                       (random() * 255)::int)::inet, (random() * 32)::int)
             FROM generate_series(1, 200)
             UNION SELECT set_masklen('ff00::'::inet + (random() * 2 ^ (random() * 62))::int8,
                                      (random() * 128)::int)
             FROM generate_series(1, 200)"
        }
        "cidr" => {
            "SELECT unnest('{0.0.0.0/0,0.0.0.0/32,255.0.0.0/8,10.0.0.0/8,10.0.0.0/9,
                             10.128.0.0/9,::/0,::/128,ffff::/16,ffff:8000::/17}'::cidr[]) v
             UNION SELECT network(set_masklen(('10.' || (random() * 3)::int || '.0.' ||
                                               (random() * 255)::int)::inet, (random() * 32)::int))
             FROM generate_series(1, 200)"
        }
        "macaddr" => {
            "SELECT unnest('{00:00:00:00:00:00,ff:ff:ff:ff:ff:ff,7f:ff:ff:ff:ff:ff,
                             80:00:00:00:00:00}'::macaddr[]) v
             UNION SELECT left(md5(random()::text), 12)::macaddr FROM generate_series(1, 200)"
        }
        "macaddr8" => {
            "SELECT unnest('{00:00:00:00:00:00:00:00,ff:ff:ff:ff:ff:ff:ff:ff,
                             7f:ff:ff:ff:ff:ff:ff:ff,80:00:00:00:00:00:00:00}'::macaddr8[]) v
             UNION SELECT left(md5(random()::text), 16)::macaddr8 FROM generate_series(1, 200)"
        }
        // Of all bits like another's, but fewer or more of them.
        "vector" => {
            "SELECT unnest('{[0],[-0],[0\\,0],[-0\\,0],[0\\,-1],[1],[1\\,0],[-1],[-1\\,5],[1e-45],[-1e-45],
                             [3.4028235e38],[-3.4028235e38],[-3.4028235e38\\,1]}'::vector[]) v
             UNION ALL SELECT (SELECT array_agg((random() * 3 - 1)::int + g * 0 * i)::vector
                               FROM generate_series(1, 1 + g % 4) i)
             FROM generate_series(1, 100) g
             UNION ALL SELECT array[((random() - 0.5) * 10 ^ ((random() - 0.5) * 70))::float4]::vector
             FROM generate_series(1, 100)"
        }
        "varbit" => {
            "SELECT unnest(ARRAY['', '0', '1', '00', '01', '10', '00000000', '000000000',
                                 '0000000000000001', '11111111', '111111110', '10000000']::varbit[]) v
             UNION SELECT substring((random() * 2 ^ 62)::int8::bit(64) & x'5000ff0000ff0fff'
                                    from (random() * 9)::int * 4 for (random() * 19)::int)
             FROM generate_series(1, 200)"
        }
        "varbit[]" => {
            "SELECT unnest(ARRAY['{}', '{NULL}', '{0}', '{0,1}', '{00}', '{1}', '{\"\"}',
                                 '{\"\",0}', '{00000000,1}', '{000000000}'])::varbit[] v"
        }
        "inet[]" => {
            "SELECT unnest(ARRAY['{}', '{NULL}', '{0.0.0.0/0}', '{0.0.0.0/0,::}', '{0.0.0.1/0}',
                                 '{1.2.3.4}', '{1.2.3.4,NULL}', '{::1,1.2.3.4}'])::inet[] v"
        }
        "time" => {
            "SELECT unnest('{00:00,00:00:00.000001,12:00,23:59:59.999999,24:00}'::time[]) v
             UNION SELECT '00:00'::time + random() * interval '1 day' FROM generate_series(1, 200)"
        }
        // The same moment at several zones: the zone orders them.
        "timetz" => {
            "SELECT unnest('{00:00+15:59:59,24:00-15:59:59,00:00+00,24:00+00,12:00+02,11:00+01,
                             10:00+00,09:00-01,12:00+02:00:01}'::timetz[]) v
             UNION SELECT ((time '00:00' + random() * interval '1 day')::text
                           || case when random() < 0.5 then '-' else '+' end
                           || (random() * 14)::int)::timetz
             FROM generate_series(1, 200)"
        }
        "timestamptz" => {
            "SELECT unnest('{infinity,-infinity,2000-01-01 00:00+00,1999-12-31 23:59:59.999999+00,
                             2000-01-01 01:00+01,4713-01-01 00:00+00 BC}'::timestamptz[]) v
             UNION SELECT '2000-01-01'::timestamptz + (random() - 0.5) * interval '4000 years'
             FROM generate_series(1, 200)"
        }
        // Equal spans of other months, days and microseconds share a rank.
        "interval" => {
            "SELECT unnest('{infinity,-infinity,00:00,1 mon,30 days,720:00,1 mon -30 days,-1 mon,
                             1 day,24:00,-1 day,1 day -24:00,1 us,-1 us,178956970 years,
                             -178956970 years,2147483647 days,-2147483648 days,
                             2562047788:00:54.775807,-2562047788:00:54.775807}'::interval[]) v
             UNION ALL SELECT make_interval(months => ((random() - 0.5) * 6)::int,
                                            days => ((random() - 0.5) * 60)::int,
                                            hours => ((random() - 0.5) * 48)::int)
             FROM generate_series(1, 200)
             UNION ALL SELECT (random() - 0.5) * 10 ^ (random() * 5) * interval '1 day 1 mon'
             FROM generate_series(1, 200)"
        }
        "\"char\"" => "SELECT n::\"char\" v FROM generate_series(-128, 127) n",
        "name" => {
            "SELECT unnest(ARRAY['', ' ', 'a', 'A', 'aa', 'ab', 'a!', 'z', 'é', '日本', E'\\x01'])::name v
             UNION SELECT repeat(left(md5(random()::text), 2), (random() * 40)::int)::name
             FROM generate_series(1, 200)"
        }
        "money" => {
            "SELECT unnest(ARRAY['0', '0.01', '-0.01', '1', '-1', '2.56', '-2.56', '92233720368547758.07',
                 '-92233720368547758.08'])::money v
             UNION ALL SELECT (((random() - 0.5) * 10 ^ (random() * 16))::numeric)::money
             FROM generate_series(1, 200)"
        }
        // Numbers in containers and alone, some of more digits than a `numeric` has here.
        "jsonb" => {
            r#"SELECT unnest(ARRAY['null', 'true', 'false', '0', '0.00', '1', '1.0', '-1', '10', '100', '1e50',
                 '1.00e50', '1.5e50', '-1e50', '-1.5e50', '1e-50', '-1e-50', '1e131071', '1e-16383', '""', '"a"',
                 '"b"', '"ab"', '"é"', '" "', '[]', '{}', '[[]]', '[{}]', '[null]', '[1]', '[1.0]', '["a"]', '[1,2]',
                 '[1,[2]]', '[[1],2]', '[[1,2]]', '{"a":1}', '{"a":1.00}', '{"b":1}', '{"aa":1}', '{"a":null}',
                 '{"a":[]}', '{"a":{}}', '{"":""}', '{"a":1,"b":2}', '{"b":1,"aa":2}', '{"a":{"a":{"a":[[[]]]}}}',
                 '12345678901234567890123456789012345678901234567890', '0.1', '0.10', '0.01', '0.012',
                 '12345678901234567890123456789012345678901234567890.5'])::jsonb v
             UNION ALL SELECT to_jsonb(((random() - 0.5) * 10 ^ ((random() - 0.5) * 30))::numeric)
             FROM generate_series(1, 200)
             UNION ALL SELECT jsonb_agg(case when random() < 0.5 then to_jsonb((random() * 3)::int)
                                             when random() < 0.5 then to_jsonb(left(md5(random()::text), 1))
                                             else jsonb_build_object(left(md5(random()::text), (random() * 2)::int),
                                                                     (random() * 2)::int) end)
             FROM generate_series(1, 200) g, generate_series(1, 1 + g % 3) GROUP BY g"#
        }
        _ => array_values(name),
    }
}

/// Arrays: of few different elements, so that many share a beginning, and of other dimensions
/// than their elements alone tell apart.
fn array_values(name: &str) -> &'static str {
    match name {
        "int4[]" => {
            "SELECT unnest('{\"{}\",\"{1}\",\"{1,2}\",\"{1,2,3,4}\",\"{{1,2},{3,4}}\",\"{{1},{2}}\",\"{{1,2}}\",
                 \"{{{1,2}}}\",\"{{{{{{1}}}}}}\",\"[0:1]={1,2}\",\"[-5:-4]={1,2}\",\"[2:2][1:2]={{1,2}}\",
                 \"[1:1][0:1]={{1,2}}\",\"{NULL}\",\"{NULL,NULL}\",\"{1,NULL}\",\"{NULL,1}\",\"{-1}\",
                 \"{2147483647}\",\"{-2147483648}\",\"[2147483646:2147483646]={1}\"}'::text[])::int4[] v
             UNION ALL SELECT array_agg(case when random() < 0.9 then (random() * 3 - 1)::int end)
             FROM generate_series(1, 200) g, generate_series(1, 1 + g % 5) GROUP BY g"
        }
        "text[]" => {
            "SELECT unnest(ARRAY['{}', '{\"\"}', '{\"\",\"\"}', '{a}', '{a,\"\"}', '{ab}', '{a,b}', '{a,NULL}',
                 '{NULL}', '{\"NULL\"}', '{\"a\\\\b\"}', '{\" \"}', '{日,本}', '{日本}', '{{a,b},{c,d}}',
                 '{a,b,c,d}', '{A}'])::text[] v
             UNION ALL SELECT array_agg(case when random() < 0.9
                                        then left(md5(random()::text), (random() * 2)::int) end)
             FROM generate_series(1, 200) g, generate_series(1, 1 + g % 3) GROUP BY g"
        }
        "numeric[]" => {
            "SELECT unnest(ARRAY['{1.0}', '{1}', '{1.00,2}', '{1,2.0}', '{NaN}', '{-Infinity,1}',
                 '{0,0.00}'])::numeric[] v
             UNION ALL SELECT array_agg(round((random() * 4 - 2)::numeric, (random() * 2)::int))
             FROM generate_series(1, 200) g, generate_series(1, 1 + g % 3) GROUP BY g"
        }
        "bpchar[]" => {
            "SELECT unnest(ARRAY['{a}', '{\"a  \"}', '{\"a  \",b}', '{a,b}', '{\"\"}', '{\"  \"}', '{a,NULL}',
                 '{a!}', '{\" a\"}'])::bpchar[] v"
        }
        "bool[]" => {
            "SELECT array_agg((n >> i) & 1 = 1) v
             FROM generate_series(0, 63) n, generate_series(0, 5) i WHERE i <= n % 6 GROUP BY n"
        }
        _ => unreachable!("{name}"),
    }
}

fn record(conn: &str) {
    let mut out = String::new();
    for (name, _) in TYPES {
        let collate = if matches!(name, "text" | "varchar" | "bpchar" | "text[]" | "bpchar[]") {
            " COLLATE \"C\""
        } else {
            ""
        };
        // The text in hex: no separator or line end can be part of it.
        let sql = format!(
            "SELECT setseed(0.42) \\g /dev/null\nSET datestyle = 'ISO, YMD';\n\
             SELECT dense_rank() OVER (ORDER BY v{collate}) || ' ' ||
                    encode(convert_to(v::text, 'UTF8'), 'hex')
             FROM (SELECT v::{name} FROM ({}) a) b ORDER BY v{collate}, 1",
            values(name)
        );
        let file = std::env::temp_dir().join(format!("key-order-{}.sql", std::process::id()));
        std::fs::write(&file, &sql).expect("written");
        let r = Command::new("psql")
            .args([
                "-X",
                "-q",
                "-A",
                "-t",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                conn,
                "-f",
            ])
            .arg(&file)
            .output()
            .expect("psql runs");
        let _ = std::fs::remove_file(&file);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let rows = String::from_utf8(r.stdout).expect("utf-8");
        writeln!(out, "# {name}\n{}", rows.trim_end()).expect("a string");
    }
    std::fs::write(FIXTURE, out).expect("the fixture is written");
}

fn unhex(s: &str) -> String {
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect();
    String::from_utf8(bytes).expect("utf-8")
}

/// The value Postgres printed as `text`.
fn parse(kind: TypeKind, text: &str) -> Datum {
    let e = Expr::Cast {
        arg: Box::new(Expr::lit(Datum::Text(text.into()))),
        to: SqlType::of(kind),
    };
    let env = Env {
        style: &DateStyle::default().into(),
        ..Env::default()
    };
    eval_row(&e, &[], &env).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[test]
fn keys_sort_as_postgres_sorts_the_values() {
    if std::env::var_os("PSCALE_RECORD").is_some() {
        record(&std::env::var("PSCALE_PG17").expect("PSCALE_PG17"));
    }
    let fixture = std::fs::read_to_string(FIXTURE).expect("the recorded fixture");
    let mut seen = 0;
    for section in fixture.split("# ").skip(1) {
        let (name, rows) = section.split_once('\n').expect("a name");
        let kind = TYPES.iter().find(|t| t.0 == name).expect("a type").1;
        let mut keys: Vec<(u32, Vec<u8>, Datum)> = Vec::new();
        for line in rows.lines() {
            let (rank, hex) = line.split_once(' ').expect("rank and text");
            let v = parse(kind, &unhex(hex));
            let mut k = Vec::new();
            key::push(&mut k, &v).unwrap();
            keys.push((rank.parse().expect("a rank"), k, v));
        }
        let mut null = Vec::new();
        key::push(&mut null, &Datum::Null).unwrap();
        keys.push((u32::MAX, null, Datum::Null));
        for (i, (ra, ka, a)) in keys.iter().enumerate() {
            for (rb, kb, b) in &keys[i..] {
                assert_eq!(ka.cmp(kb), ra.cmp(rb), "{name}: {a:?} and {b:?}");
                assert!(
                    ka == kb || !(ka.starts_with(kb) || kb.starts_with(ka)),
                    "{name}: one of {a:?} and {b:?} is a prefix of the other"
                );
            }
            // It decodes to an equal value, whose key is the same, and leaves what follows.
            let mut longer = ka.clone();
            longer.extend_from_slice(b"rest");
            let (d, rest) = key::take(kind, &longer).unwrap();
            assert_eq!(rest, b"rest");
            let mut again = Vec::new();
            key::push(&mut again, &d).unwrap();
            assert_eq!(&again, ka, "{name}: {a:?} came back as {d:?}");
            assert_eq!(d.is_null(), a.is_null());
            if !a.is_null() {
                let same = pscale_exec::scalar::ops::cmp(a, &d).is_eq();
                assert!(same, "{name}: {a:?} came back as {d:?}");
            }
            // Cut short, it is refused, not misread.
            for cut in 0..ka.len() {
                assert!(key::take(kind, &ka[..cut]).is_err(), "{name}: {a:?} cut");
            }
        }
        seen += 1;
    }
    assert_eq!(seen, TYPES.len());
}

/// A damaged key of a document is an error or another document, and never a panic.
#[test]
fn a_damaged_key_of_a_document_is_found_out() {
    let texts = [
        r#"{"a": [1, -2.5, "x"], "b": {"c": null}, "d": true}"#,
        "1e300",
        "[[], {}, -0.001]",
        r#""y""#,
    ];
    for text in texts {
        let mut good = Vec::new();
        key::push(&mut good, &parse(TypeKind::Jsonb, text)).unwrap();
        let state = |b: &[u8]| match key::take(TypeKind::Jsonb, b) {
            Ok(_) => Ok(()),
            Err(e) => Err(e.state),
        };
        for cut in 0..good.len() {
            assert_eq!(
                state(&good[..cut]),
                Err(SqlState::DataCorrupted),
                "{text} {cut}"
            );
        }
        for at in 0..good.len() {
            for bit in 0..8 {
                let mut bad = good.clone();
                bad[at] ^= 1 << bit;
                if let Err(e) = state(&bad) {
                    assert_eq!(e, SqlState::DataCorrupted, "{text} byte {at} bit {bit}");
                }
            }
        }
    }
    let zero = pscale_exec::types::jsonb::Item::string(b"a\0b");
    let mut made = pscale_exec::types::jsonb::Builder::new(None);
    made.copy(zero).unwrap();
    let e = key::push(&mut Vec::new(), &made.build().unwrap()).unwrap_err();
    assert_eq!(e.state, SqlState::DataCorrupted);
}
