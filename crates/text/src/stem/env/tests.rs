use super::*;

/// Runs `f` on a word with the cursor at its end, and gives the word after it.
fn on(word: &str, f: impl FnOnce(&mut Env)) -> String {
    let mut word = word.as_bytes().to_vec();
    let mut env = Env::new(&mut word);
    env.cursor = env.limit;
    f(&mut env);
    String::from_utf8(word).unwrap()
}

fn short(env: &mut Env, most: &mut i32) -> bool {
    env.chars() <= *most
}

#[test]
fn the_longest_entry_whose_test_holds_is_found() {
    // Sorted from their last letter on, as Snowball does it.
    static ENTRIES: [Among<i32>; 5] = [
        w("d", -1, 1),
        w("ed", 0, 2),
        tested("eed", 1, 3, short),
        w("s", -1, 5),
        w("ß", -1, 4),
    ];
    let table = &Table::new(&ENTRIES);
    let find = |word: &str, mut most: i32| {
        let mut found = (0, 0);
        on(word, |env| {
            found = (env.find_among_b(table, &mut most), env.cursor)
        });
        found
    };
    assert_eq!(find("agreed", 6), (3, 3));
    assert_eq!(find("agreed", 5), (2, 4));
    assert_eq!(find("bald", 9), (1, 3));
    assert_eq!(find("spaß", 9), (4, 3));
    assert_eq!(find("eel", 9), (0, 3));
    // Its last byte is one that an entry ends with.
    assert_eq!(find("ğ", 9), (0, 2));
    assert_eq!(find("", 9), (0, 0));

    static BEGINS: [Among<i32>; 3] = [w("", -1, 1), w("un", 0, 2), tested("under", 1, 3, short)];
    let table = &Table::new(&BEGINS);
    for (word, most, found) in [
        ("undergo", 7, (3, 5)),
        ("undergo", 1, (2, 2)),
        ("go", 1, (1, 0)),
        ("", 1, (1, 0)),
    ] {
        on(word, |env| {
            env.cursor = 0;
            assert_eq!(
                (env.find_among(table, &mut { most }), env.cursor),
                found,
                "{word}"
            );
        });
    }
}

#[test]
fn a_change_moves_what_comes_after_it() {
    let word = on("maße", |env| {
        (env.bra, env.ket) = (2, 4);
        env.slice_from("ss");
        assert_eq!((env.cursor, env.limit), (5, 5));
        env.cursor = 3;
        env.slice_from("chts");
        // It was inside of what went.
        assert_eq!((env.cursor, env.limit, env.lost), (2, 7, false));
        env.insert(0, 0, "ge");
        assert_eq!((env.bra, env.ket, env.cursor, env.limit), (4, 6, 4, 9));
        env.slice_del();
    });
    assert_eq!(word, "gematse");
}

#[test]
fn one_that_lost_its_place_changes_nothing_more() {
    let word = on("abcdef", |env| {
        (env.bra, env.ket) = (2, 6);
        env.slice_del();
        assert!(!env.lost);
        env.slice_del();
        assert!(env.lost);
        env.ket = 2;
        env.slice_from("x");
        env.insert(0, 0, "x");
    });
    assert_eq!(word, "ab");
}

#[test]
fn nothing_is_read_outside_of_the_word() {
    const ALL: &[u8] = &[!0; 16];
    static ENTRIES: [Among<()>; 1] = [w("b", -1, 1)];
    for (cursor, back) in [(-3, 0), (-3, -9), (9, 0), (2, 5)] {
        on("ab", |env| {
            (env.cursor, env.limit_backward) = (cursor, back);
            env.eq_s("a");
            env.eq_s_b("b");
            env.in_grouping(ALL, 0, 127);
            env.in_grouping_b(ALL, 0, 127);
            env.hop(2);
            env.hop_back(2);
            let table = &Table::new(&ENTRIES);
            env.find_among(table, &mut ());
            env.find_among_b(table, &mut ());
            assert!(env.slice_to().is_empty() || env.ket == 2);
        });
    }
}

#[test]
fn steps_are_characters() {
    // The letters from é to ü.
    const SET: &[u8] = &[1, 0, 0b1000];
    on("aéü日", |env| {
        assert_eq!(env.chars(), 4);
        assert!(!env.in_grouping_b(SET, 233, 252) && env.out_grouping_b(SET, 233, 252));
        assert!(!env.out_grouping_b(SET, 233, 252) && env.in_grouping_b(SET, 233, 252));
        assert!(env.hop_back(2) && !env.hop_back(1) && env.cursor == 0);
        assert!(!env.in_grouping(SET, 233, 252) && env.out_grouping(SET, 233, 252));
        assert!(env.in_grouping(SET, 233, 252) && !env.out_grouping(SET, 233, 252));
        assert!(!env.hop(3) && env.hop(2) && env.cursor == env.limit);
        env.previous_char();
        assert_eq!(env.cursor, 5);
        env.next_char();
        assert_eq!(env.cursor, 8);
    });
}
