use super::*;

fn classes(text: &str) -> Option<Vec<(&str, Class)>> {
    let s = scan(text)?;
    Some(
        s.lits()
            .iter()
            .map(|l| (&text[l.start as usize..l.end as usize], l.class))
            .collect(),
    )
}

#[test]
fn literals_and_their_classes() {
    assert_eq!(
        classes("select a from t where a = 5 and b = 'x''y' and c > 3000000000 and d < 1.5e3")
            .unwrap(),
        [
            ("5", Class::Int4),
            ("'x''y'", Class::Str),
            ("3000000000", Class::Int8),
            ("1.5e3", Class::Numeric)
        ]
    );
    assert_eq!(
        classes("select 99999999999999999999, .5, 5., t1.a, \"a'b\" from t2").unwrap(),
        [
            ("99999999999999999999", Class::Numeric),
            (".5", Class::Numeric),
            ("5.", Class::Numeric)
        ]
    );
    assert_eq!(classes("select 1;  ").unwrap(), [("1", Class::Int4)]);
    assert_eq!(classes("select $12+$3,4").unwrap(), [("4", Class::Int4)]);
}

#[test]
fn forms_it_does_not_model_give_up() {
    for text in [
        "select 1 -- comment",
        "select /* c */ 1",
        "select E'a'",
        "select x'1f'",
        "select U&'a'",
        "select $$a$$",
        "select $a$1$a$",
        "select $",
        "select 0x1f",
        "select 1_000",
        "select 1e",
        "select 'a'\n'b'",
        "select 'open",
        "select \"open",
        "select 1; select 2",
    ] {
        assert!(scan(text).is_none(), "{text}");
    }
    let many = format!("select {}", vec!["1"; MAX_LITERALS + 1].join(", "));
    assert!(scan(&many).is_none());
    assert!(
        scan("select 'a' 'b'").is_some(),
        "no newline: two literals, a syntax error"
    );
}

#[test]
fn any_number_of_literals_up_to_the_most_is_found() {
    let mut s = Scan::EMPTY;
    // In one scan, as a text is scanned after a longer one or a shorter.
    for n in [1, 63, 64, 65, 300, 64, 66, MAX_LITERALS, 2] {
        let list: Vec<String> = (0..n).map(|i| i.to_string()).collect();
        let text = format!("select {}", list.join(","));
        assert!(scan_into(&text, &mut s), "{n}");
        let found: Vec<&str> = s
            .lits()
            .iter()
            .map(|l| &text[l.start as usize..l.end as usize])
            .collect();
        assert_eq!(found, list);
    }
}

#[test]
fn texts_differing_only_in_literals_share_a_template() {
    let a = "select * from t where a = 5 and c = 'x'";
    let b = "select * from t where a = 70 and c = 'other'";
    let (sa, sb) = (scan(a).unwrap(), scan(b).unwrap());
    assert_eq!(sa.hash, sb.hash);
    let t = Template::new(&sa);
    assert!(matches(b, &sb, a, &t));
    assert!(t.bytes() >= 2 * std::mem::size_of::<Lit>());
    for other in [
        "select * from t where a = 5000000000 and c = 'x'",
        "select * from t where b = 5 and c = 'x'",
        "select * from t where a = 5 and c = 'x' ",
        "select * from t where a = 5",
    ] {
        let so = scan(other).unwrap();
        assert!(!matches(other, &so, a, &t), "{other}");
    }
    assert_eq!(unquote("'it''s'"), "it's");
}

#[test]
fn operators_like_the_forms_it_gives_up_on_still_scan() {
    for text in [
        "select a - 1 from t",
        "select 4 / 2 * 3",
        "select 2 */ 3",
        "select a$b from t",
        "select x from t where a = 1 - -1",
        "'a'",
    ] {
        assert!(scan(text).is_some(), "{text}");
    }
    // A string glued to a name in any script is a typed literal: not modelled.
    assert!(scan("select é'a'").is_none());
}

#[test]
fn distinct_texts_hash_apart() {
    let texts = [
        "select a from t",
        "select b from t",
        "select a from u",
        "select a from t where a = 1",
        "select a from t where a = '1'",
        "select a from t where a = 1.5",
        "select a from t where b = 1",
        "select \"a\" from t",
    ];
    let hashes: std::collections::BTreeSet<u64> =
        texts.iter().map(|t| scan(t).expect("scans").hash).collect();
    assert_eq!(hashes.len(), texts.len());
}

#[test]
fn quoted_names_and_dots_scan_whole() {
    // A doubled quote stays inside the name; the literal after it is found where it is.
    for (text, at) in [
        (r#"select "a""b", 1 from t"#, 15),
        (r#"select """", 1 from t"#, 13),
        (r#"select "t".a, 1 from t"#, 14),
        ("select (t).a, 1 from t", 14),
    ] {
        let s = scan(text).unwrap_or_else(|| panic!("{text}"));
        let starts: Vec<u32> = s.lits().iter().map(|l| l.start).collect();
        assert_eq!(starts, vec![at], "{text}");
    }
}

#[test]
fn numbers_end_where_postgres_lexer_ends_them() {
    let spans = |text: &str| -> Vec<(u32, u32, Class)> {
        let s = scan(text).unwrap_or_else(|| panic!("{text}"));
        s.lits().iter().map(|l| (l.start, l.end, l.class)).collect()
    };
    // `1..2` is not modelled, whichever way its dots are read.
    assert!(scan("select 1..2").is_none());
    assert_eq!(spans("select 1e+5"), vec![(7, 11, Class::Numeric)]);
    assert_eq!(spans("select 2E-3"), vec![(7, 11, Class::Numeric)]);
}

#[test]
fn a_doubled_quote_stays_inside_its_string() {
    let s = scan("select 'it''s', 1").expect("scans");
    let spans: Vec<(u32, u32)> = s.lits().iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(spans, vec![(7, 14), (16, 17)]);
}

#[test]
fn a_newline_after_a_string_continues_it_only_into_another_string() {
    let s = scan("select 'a'\n, 1").expect("scans");
    let spans: Vec<(u32, u32)> = s.lits().iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(spans, vec![(7, 10), (13, 14)]);
    assert!(scan("select 'a'\n'b'").is_none());
}
