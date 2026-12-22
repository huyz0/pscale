//! What the recorded tests do not reach: limits, stops and sizes.

use std::cell::Cell;

use crate::dfa::KEPT;
use crate::nfa::{First, Inst};
use crate::parse::DEEPEST;
use crate::{Error, Flags, Regex, Span};

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern, Flags::ADVANCED, &|| false).unwrap_or_else(|e| panic!("{pattern}: {e}"))
}

fn is_match(pattern: &str, text: &str) -> bool {
    regex(pattern).search(text, &|| false).is_match().unwrap()
}

fn find(pattern: &str, text: &str, from: usize) -> Option<(usize, usize)> {
    let mut r = regex(pattern);
    let mut spans = [None];
    r.search(text, &|| false).find(from, &mut spans).unwrap();
    spans[0].map(|s: Span| (s.start, s.end))
}

#[test]
fn groups_nest_so_deep_and_no_deeper() {
    let nested = |n: usize, open: &str| open.repeat(n) + "a" + &")".repeat(n);
    for open in ["(", "(?:", "(?=", "(?<=x|", "(b|", "(a?"] {
        let deep = nested(450, open);
        // It is matched, too, which goes as deep.
        is_match(&deep, "xaaaa");
        let mut r = regex(&deep);
        let mut spans = vec![None; r.groups() + 1];
        r.search("xaaaa", &|| false).find(0, &mut spans).unwrap();
        let deeper = Regex::new(&nested(501, open), Flags::ADVANCED, &|| false);
        assert_eq!(deeper.err(), Some(Error::TooBig), "{open}");
    }
    let row = "(a)".repeat(450);
    assert_eq!(find(&row, &"a".repeat(1000), 0), Some((0, 450)));
}

#[test]
fn a_pattern_that_is_too_much_is_refused() {
    let refused = |p: &str| Regex::new(p, Flags::ADVANCED, &|| false).err();
    assert_eq!(refused("((x{200}){200}){200}"), Some(Error::TooBig));
    assert_eq!(refused(&"x".repeat(600_000)), Some(Error::TooBig));
    assert!(refused("(x{200}){200}").is_none());
    assert!(refused(&"x".repeat(100_000)).is_none());
    // Each group is in the next, and in no other instructions than its.
    let mut nested = "a".to_owned();
    for _ in 0..200 {
        nested = format!("(b{nested}c)");
    }
    assert!(regex(&nested).program_len() < 2000);
}

#[test]
fn a_search_stops_when_it_is_told_to() {
    let left = Cell::new(3);
    let halt = || {
        left.set(left.get() - 1);
        left.get() < 0
    };
    let mut r = regex("(a+b?)+c");
    let text = "ababaababaaab".repeat(9);
    assert_eq!(r.search(&text, &halt).is_match(), Err(Error::Stopped));
    // And the pattern is good for another.
    assert_eq!(r.search("aabc", &|| false).is_match(), Ok(true));
}

#[test]
fn what_is_learnt_is_forgotten_before_it_is_too_much() {
    // As many states as there are texts of twelve characters.
    let mut r = regex("(a|b)*a(a|b){12}$");
    let text: String = (0u32..20_000)
        .map(|i| {
            if (i * i / 7 + i / 3) % 5 < 2 {
                'a'
            } else {
                'b'
            }
        })
        .collect();
    let theirs = text.as_bytes()[text.len() - 13] == b'a';
    assert_eq!(r.search(&text, &|| false).is_match(), Ok(theirs));
    assert!(r.size() < 32 << 10, "{}", r.size());
}

#[test]
fn a_search_begins_where_it_is_told_and_sees_what_is_before() {
    assert_eq!(find("b", "abab", 2), Some((3, 4)));
    assert_eq!(find("^b", "bb", 1), None);
    assert_eq!(find("\\yb", "abb b", 1), Some((4, 5)));
    assert_eq!(find("(?<=a)b", "ab", 1), Some((1, 2)));
    assert_eq!(find("(?<=ab*)c", "abbcabc", 4), Some((6, 7)));
    assert_eq!(find("", "é", 2), Some((2, 2)));
    assert_eq!(find("", "é", 3), None);
}

#[test]
fn fewer_spans_are_told_if_fewer_are_asked_for() {
    let mut r = regex("(a)(b)?");
    let span = |start, end| Some(Span { start, end });
    let mut two = [None; 2];
    let mut more = [span(7, 7); 5];
    let mut s = r.search("xa", &|| false);
    assert_eq!(s.find(0, &mut two), Ok(true));
    assert_eq!(two, [span(1, 2), span(1, 2)]);
    assert_eq!(s.find(0, &mut more), Ok(true));
    assert_eq!(more, [span(1, 2), span(1, 2), None, None, None]);
    assert_eq!(s.find(2, &mut more), Ok(false));
    assert_eq!(more, [None; 5]);
    let mut r = Regex::new("(a)\\1", Flags::ADVANCED | Flags::NOSUB, &|| false).unwrap();
    assert_eq!(r.search("aa", &|| false).find(0, &mut two), Ok(true));
    assert_eq!(two, [span(0, 2), None]);
}

#[test]
fn a_look_behind_starts_over_on_another_text() {
    let mut r = regex("(?<=^ab*)c");
    for (text, found) in [("abbbc", true), ("bbbbc", false), ("abbbc", true)] {
        assert_eq!(r.search(text, &|| false).is_match(), Ok(found), "{text}");
    }
}

#[test]
fn options_that_exclude_each_other_are_refused() {
    let of = |f| Regex::new("a", f, &|| false).err();
    assert_eq!(of(Flags::ADVF), Some(Error::Argument));
    assert_eq!(of(Flags::QUOTE | Flags::EXPANDED), Some(Error::Argument));
    assert_eq!(of(Flags::QUOTE | Flags::ICASE), None);
}

#[test]
fn errors_say_what_postgres_says() {
    let of = |p: &str| {
        Regex::new(p, Flags::ADVANCED, &|| false)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(of("***?a"), "invalid regexp (reg version 0.8)");
    assert_eq!(of("[[.nope.]]"), "invalid collating element");
    assert_eq!(of("[[:nope:]]"), "invalid character class");
    assert_eq!(of("(?j)a"), "invalid embedded option");
    assert_eq!(Error::Stopped.to_string(), "stopped");
    assert_eq!(Error::Colors.to_string(), "too many colors");
}

/// How often a search of `text` asks whether to stop: once for each new
/// step and each try, so it is a measure of its work.
fn work(pattern: &str, text: &str) -> usize {
    let asked = Cell::new(0);
    let halt = || {
        asked.set(asked.get() + 1);
        false
    };
    regex(pattern).search(text, &halt).is_match().unwrap();
    asked.get()
}

fn random_ab(len: usize) -> String {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        if x & 1 == 0 { 'a' } else { 'b' }
    };
    (0..len).map(|_| next()).collect()
}

#[test]
fn looks_behind_go_on_where_they_were_when_others_push_them_out() {
    // Each has more states than all automata may keep.
    let pattern = "(?<=a[ab]{12}c|qq)[ab]Z|(?<=b[ab]{12}c|qz)[ab]Y";
    let [once, twice] = [1000, 2000].map(|n| work(pattern, &random_ab(n)));
    assert!(twice < once * 5 / 2, "{once}, then {twice}");
    // And they still see all of what is behind.
    let text = random_ab(500) + "abbbbbbbbbbbbcaZ";
    assert!(is_match(pattern, &text));
    assert!(!is_match(pattern, &(random_ab(500) + "bbbbbbbbbbbbbcaZ")));
}

#[test]
fn a_search_stops_though_it_learns_nothing_new() {
    let steps = Cell::new(0);
    // Ways to divide the text without end, which no new state shows.
    for (pattern, text) in [
        ("^(c|ca|aa|aaaa)*$", "c".to_owned() + &"a".repeat(100)),
        ("^(?:(a|aa)\\1)*?$", "a".repeat(101)),
        ("(a*)(a*)(a*)(a*)(b|c)\\5", "a".repeat(100) + "bc"),
    ] {
        steps.set(0);
        let halt = || {
            steps.set(steps.get() + 1);
            steps.get() > 200_000
        };
        let mut r = regex(pattern);
        let mut spans = vec![None; r.groups() + 1];
        let found = r.search(&text, &halt).find(0, &mut spans);
        assert_eq!(
            (found, steps.get()),
            (Err(Error::Stopped), 200_001),
            "{pattern}"
        );
    }
}

#[test]
fn a_pattern_is_given_up_when_it_is_told_to() {
    let of = |p: &str, n: usize| {
        let left = Cell::new(n);
        let halt = || {
            left.set(left.get().saturating_sub(1));
            left.get() == 0
        };
        Regex::new(p, Flags::ADVANCED, &halt).err()
    };
    // Four sets are gone through twice, then two looks behind.
    let pattern = "(?<=a)[^b](?<=c)d";
    for n in 1..=10 {
        assert_eq!(of(pattern, n), Some(Error::Stopped), "{n}");
    }
    assert_eq!(of(pattern, 11), None);
}

#[test]
fn a_pattern_takes_room_as_it_is_long() {
    let of = |n: u32, set: &dyn Fn(char) -> String| {
        let chars = (0x4E00..0x4E00 + n).filter_map(char::from_u32);
        let pattern = chars.map(set).collect::<Vec<_>>().join("|");
        regex(&pattern).size()
    };
    for set in [
        &(|c| format!("(?<={c})")) as &dyn Fn(char) -> String,
        &|c| format!("[^{c}]"),
    ] {
        let [once, twice] = [1000, 2000].map(|n| of(n, set));
        assert!(twice < once * 5 / 2, "{once}, then {twice}");
    }
}

#[test]
fn the_size_is_of_all_that_is_kept() {
    // Looks in looks at a long part, which each need room to be followed.
    let pattern = "(?=".repeat(100) + "(?:a{100}){100}|a" + &"|bb)".repeat(100);
    let mut r = regex(&pattern);
    let fresh = r.size();
    assert_eq!(r.search("aaaa", &|| false).is_match(), Ok(true));
    assert!(
        r.size() > fresh + 40_000 && r.size() < 2 * fresh,
        "{}",
        r.size()
    );
}

#[test]
fn groups_go_as_deep_as_is_told_and_branches_are_not_in_each_other() {
    let of = |p: &str| Regex::new(p, Flags::ADVANCED, &|| false).map(|_| ());
    let nested = |n: usize| "(?:".repeat(n) + "a" + &")".repeat(n);
    assert_eq!(of(&nested(DEEPEST - 1)), Ok(()));
    assert_eq!(of(&nested(DEEPEST)), Err(Error::TooBig));
    // What follows a group is deeper than it, but not than the next branch.
    assert_eq!(of(&"(a)b|".repeat(2 * DEEPEST)), Ok(()));
    assert_eq!(of("a{255}"), Ok(()));
    assert_eq!(of("a{256}"), Err(Error::Count));
}

#[test]
fn how_a_pattern_begins_is_known() {
    let of = |p: &str| {
        let r = regex(p);
        let first = match &r.program.first {
            None => "any".to_owned(),
            Some(First::Text(f)) => format!("text {}", str::from_utf8(f.needle()).unwrap()),
            Some(First::One(a)) => format!("{a:x}"),
            Some(First::Two(a, b)) => format!("{a:x} {b:x}"),
            Some(First::Three(a, b, c)) => format!("{a:x} {b:x} {c:x}"),
            Some(First::Any(b)) => format!("{} bytes", b.iter().filter(|b| **b).count()),
        };
        (first, r.program.literal, r.program.anchored)
    };
    let is = |s: &str, literal, anchored| (s.to_owned(), literal, anchored);
    assert_eq!(of("abc"), is("text abc", Some(3), false));
    assert_eq!(of("a"), is("61", Some(1), false));
    assert_eq!(of("é"), is("text é", Some(2), false));
    assert_eq!(of("(ab)c"), is("text abc", Some(3), false));
    assert_eq!(of("abc+"), is("text abc", None, false));
    assert_eq!(of("ab(c|d)"), is("text ab", None, false));
    assert_eq!(of("ab$"), is("text ab", None, false));
    assert_eq!(of("\\mab"), is("text ab", None, false));
    assert_eq!(of("a|b"), is("61 62", None, false));
    assert_eq!(of("[abc]x"), is("61 62 63", None, false));
    assert_eq!(of("[a-d]x"), is("4 bytes", None, false));
    // The first bytes of two, three and four.
    assert_eq!(of("[é߀-ऀ€]"), is("4 bytes", None, false));
    assert_eq!(of("[\u{1F600}\u{10FFFF}]"), is("f0 f4", None, false));
    assert_eq!(of("[\u{1}-\u{7F}]"), is("127 bytes", None, false));
    assert_eq!(of("[\u{1}-\u{7F}é]"), is("128 bytes", None, false));
    assert_eq!(of("[\u{1}-\u{7F}é€]"), is("any", None, false));
    assert_eq!(of("[^a]"), is("any", None, false));
    assert_eq!(of("a?"), is("any", None, false));
    assert_eq!(of("(?=a)"), is("any", None, false));
    assert_eq!(of("^ab"), is("any", None, true));
    assert_eq!(of("^a|^b"), is("any", None, true));
    assert_eq!(of("^a|b"), is("61 62", None, false));
    assert_eq!(of("(?n)^ab"), is("text ab", None, false));
    assert_eq!(of("$"), is("any", None, false));
    let long = "x".repeat(5000);
    let (first, literal, _) = of(&long);
    assert_eq!((first.len(), literal), ("text ".len() + 4096, None));
}

#[test]
fn only_what_has_a_tree_is_taken_apart() {
    let tree = |p: &str, f| Regex::new(p, f, &|| false).unwrap().program.has_tree();
    for (pattern, has) in [
        ("a", false),
        ("(a)", true),
        ("(a)b", true),
        ("a*b*", false),
        ("(?:a*b*?)c*?|d", true),
    ] {
        assert_eq!(tree(pattern, Flags::ADVANCED), has, "{pattern}");
    }
    // Nobody asks for these groups, but the last is referred to.
    let nosub = Flags::ADVANCED | Flags::NOSUB;
    assert!(!tree("(a)", nosub));
    assert!(!tree("((a)|b)c", nosub));
    assert!(tree("(a)\\1", nosub));
}

#[test]
fn each_part_of_a_pattern_counts_as_it_grows() {
    let of = |p: &str| regex(p).size();
    // How much more 200 of it are than 100, and what one takes at least.
    let sets = |n: u32, f: fn(char) -> String| -> String {
        (0x4E00..0x4E00 + n)
            .filter_map(char::from_u32)
            .map(f)
            .collect()
    };
    let instructions = of(&"a".repeat(200)) - of(&"a".repeat(100));
    assert_eq!(instructions, 100 * (size_of::<Inst>() + 1));
    // An instruction, its end, a set, its classes and a node or two each.
    let groups = of(&"(a)".repeat(200)) - of(&"(a)".repeat(100));
    let each = groups / 100;
    assert!((100..1000).contains(&each), "{each}");
    let classes = of(&sets(200, |c| c.into())) - of(&sets(100, |c| c.into()));
    let each = classes / 100;
    assert!((60..300).contains(&each), "{each}");
    let looks = of(&sets(200, |c| format!("(?<={c})"))) - of(&sets(100, |c| format!("(?<={c})")));
    assert!((60..400).contains(&(looks / 100)), "{looks}");
}

#[test]
fn what_is_learnt_counts_and_is_kept_or_not() {
    let halt = || panic!("a step is not known");
    let mut few = regex("ab+c");
    let fresh = few.size();
    assert_eq!(few.search("xabbc", &|| false).is_match(), Ok(true));
    assert!(few.size() > fresh + 100, "{}", few.size() - fresh);
    assert_eq!(few.search("xabbc", &halt).is_match(), Ok(true));
    // Nor is it if it depends on what follows, which is asked again.
    let mut ahead = regex("a(?=bc|cb)b?");
    let mut asked = || {
        let n = Cell::new(0);
        let count = || {
            n.set(n.get() + 1);
            false
        };
        assert_eq!(ahead.search("abbacabc", &count).is_match(), Ok(true));
        n.get()
    };
    let (first, second) = (asked(), asked());
    assert!(second < first / 2, "{first}, then {second}");
    // Each group has an automaton, and all together more than may be kept.
    let mut many = regex(&"([ab]*b)".repeat(40));
    let fresh = many.size();
    let mut spans = [None; 41];
    let text = random_ab(400);
    let mut s = many.search(&text, &|| false);
    assert_eq!(s.find(0, &mut spans), Ok(true));
    let learnt = s.on.automata.size();
    assert!(learnt > 3 * KEPT, "{learnt}");
    assert!(learnt < 7 * KEPT, "{learnt}");
    drop(s);
    let kept = many.size() - fresh;
    assert!(kept < learnt - 2 * KEPT, "{kept} of {learnt}");
}
