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
}

#[test]
fn forms_it_does_not_model_give_up() {
    for text in [
        "select 1 -- comment",
        "select /* c */ 1",
        "select E'a'",
        "select x'1f'",
        "select U&'a'",
        "select $1",
        "select $$a$$",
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
