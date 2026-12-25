//! What a client gives can be refused before it takes much memory or time.

use pscale_text::dictionary::{Configuration, Room};
use pscale_text::headline::{Headliner, Options};
use pscale_text::parser::{Unwatched, Watch};
use pscale_text::query::{self, Failed, Query};
use pscale_text::vector::{self, Vector, build::Builder};
use pscale_text::{rank, search};

/// Allows so many bytes, and to be asked so many times.
struct Allowed {
    bytes: usize,
    questions: usize,
}

impl Watch for Allowed {
    type Stop = &'static str;

    fn hold(&mut self, bytes: usize) -> Result<(), &'static str> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or("memory")?;
        Ok(())
    }

    fn go_on(&mut self) -> Result<(), &'static str> {
        self.questions = self.questions.checked_sub(1).ok_or("time")?;
        Ok(())
    }
}

fn allowed(bytes: usize, questions: usize) -> Allowed {
    Allowed { bytes, questions }
}

const MANY: usize = usize::MAX;

fn vector(text: &str) -> Vec<u8> {
    let mut out = vec![];
    vector::read(text, &mut out).unwrap();
    out
}

fn query(text: &str) -> Vec<u8> {
    let mut out = vec![];
    query::read(text, &mut out).unwrap();
    out
}

/// `n` lexemes that start with an `a`, each at a place.
fn lexemes(n: usize) -> Vec<u8> {
    vector(&(1..=n).map(|n| format!("a{n}:{n} ")).collect::<String>())
}

#[test]
fn a_search_can_be_stopped() {
    let (v, q) = (lexemes(10_000), query(&vec!["a:*"; 10_000].join("&")));
    let (v, q) = (Vector::new(&v), Query::new(&q));
    // The first lexeme that starts so is enough.
    assert_eq!(search::finds(v, q, allowed(0, 5)), Ok(true));
    assert_eq!(search::finds(v, q, allowed(0, 0)), Err("time"));
    // To find that there is no such weight takes them all.
    let q = query(&vec!["a:*C"; 100].join("|"));
    let q = Query::new(&q);
    assert_eq!(search::finds(v, q, allowed(0, 10)), Err("time"));
    assert_eq!(search::finds(v, q, allowed(0, 200)), Ok(false));
}

#[test]
fn a_phrase_in_phrases_holds_only_what_it_asked_for() {
    let v = lexemes(1_000);
    let v = Vector::new(&v);
    let deep = format!("{}a:*{}", "a:*<0>(".repeat(2_000), ")".repeat(2_000));
    let deep = query(&deep);
    let find = |q: &[u8], watch| search::finds(v, Query::new(q), watch);
    assert_eq!(find(&deep, allowed(1 << 20, MANY)), Err("memory"));
    assert_eq!(find(&deep, allowed(MANY, MANY)), Ok(true));
    assert_eq!(find(&deep, allowed(MANY, 3)), Err("time"));
    // On the right side it grows without being kept.
    let places: Vec<_> = (1..=255).map(|n| n.to_string()).collect();
    let few = vector(&format!("a:{} z:16383 b:16383", places.join(",")));
    let right = format!("{}(a<16382>b){}", "(a|".repeat(200), ")".repeat(200));
    let right = query(&format!("z<0>{right}"));
    let grown = |watch| search::finds(Vector::new(&few), Query::new(&right), watch);
    assert_eq!(grown(allowed(1 << 12, MANY)), Err("memory"));
    assert_eq!(grown(allowed(MANY, 1)), Err("time"));
    assert!(grown(allowed(1 << 20, MANY)).is_ok());
    // One after the other they need no more than two.
    let flat = query(&vec!["a:*"; 10_000].join("<0>"));
    assert_eq!(find(&flat, allowed(1 << 16, MANY)), Ok(true));
}

#[test]
fn ranking_can_be_stopped() {
    let v = lexemes(10_000);
    let v = Vector::new(&v);
    let same = query(&vec!["a:*"; 2_000].join("|"));
    let other = query("a:* | a1:* | a2:* | a3:*A");
    let covers = |q: &[u8], watch| rank::rank_covers(rank::WEIGHTS, v, Query::new(q), 0, watch);
    // A word that is there again is looked for once.
    assert!(covers(&same, allowed(1 << 20, MANY)).is_ok());
    assert_eq!(covers(&same, allowed(1 << 16, MANY)), Err("memory"));
    assert_eq!(covers(&other, allowed(1 << 16, MANY)), Err("memory"));
    assert_eq!(covers(&other, allowed(MANY, 0)), Err("time"));

    let ranked = |q: &[u8], watch| rank::rank(rank::WEIGHTS, v, Query::new(q), 0, watch);
    let near = query("a:* & a1:* & a2:*");
    assert!(ranked(&near, allowed(0, MANY)).is_ok());
    assert_eq!(ranked(&near, allowed(0, 0)), Err("time"));
    let prefixes = query("a:* | a1:* | a2:* | a3:* | a4:*");
    assert!(ranked(&prefixes, allowed(0, 1)).is_ok());
    let many: Vec<_> = (0..5_000).map(|n| format!("a{n}:*")).collect();
    let many = query(&many.join("|"));
    assert_eq!(ranked(&many, allowed(MANY, 0)), Err("time"));
    assert_eq!(ranked(&many, allowed(1 << 10, MANY)), Err("memory"));
}

#[test]
fn a_vector_is_built_within_what_it_asked_for() {
    let text: String = (0..20_000).map(|n| format!("word{n} ")).collect();
    let mut builder = Builder::default();
    let simple = Configuration::Simple;
    assert_eq!(
        builder.read(simple, &text, allowed(1 << 20, MANY)),
        Err("memory")
    );
    // What it has goes on only if it is not told to forget it.
    builder.clear();
    let mut watch = allowed(MANY, MANY);
    let before = builder.size();
    builder.read(simple, &text, &mut watch).unwrap();
    assert!(builder.size() > 1 << 20);
    assert!(MANY - watch.bytes + before >= builder.size());
    let mut out = vec![];
    builder.finish(&mut out).unwrap();
    assert_eq!(Vector::new(&out).len(), 20_000);
    // And it is as after a new one.
    let (mut one, mut two) = (vec![], vec![]);
    for (builder, out) in [
        (&mut builder, &mut one),
        (&mut Builder::default(), &mut two),
    ] {
        let Ok(()) = builder.read(simple, "a b", Unwatched);
        builder.finish(out).unwrap();
    }
    assert_eq!(one, two);
}

#[test]
fn queries_of_many_words_can_be_stopped() {
    let english = Configuration::named("english").unwrap();
    let room = &mut Room::default();
    let text = vec!["cat"; 5_000].join("&");
    let time = Err(Failed::Stopped("time"));
    let out = &mut vec![];
    let read = query::read_with(english, &text, room, allowed(MANY, 3), out);
    assert_eq!(read.map(drop), time);
    let read = query::read_with(english, &text, room, allowed(MANY, 9), out);
    assert_eq!(read.map(drop), Ok(()));
    let read = query::read_web(english, &text, room, allowed(MANY, 3), out);
    assert_eq!(read.map(drop), time);
    let words = vec!["a".repeat(60_000); 100].join("&");
    let read = query::read_with(english, &words, room, allowed(MANY, 9), out);
    assert_eq!(read.map(drop), time);
    let long = "a".repeat(200_000);
    let read = query::read_plain(english, &long, false, room, allowed(MANY, 0), out);
    assert_eq!(read.map(drop), time);
}

#[test]
fn phrases_wider_than_any_number() {
    let room = &mut Room::default();
    let v = vector("a:1");
    let not = query(&vec!["!z"; 140_000].join("<16384>"));
    let found = search::finds(Vector::new(&v), Query::new(&not), Unwatched);
    assert_eq!(found, Ok(true));
    let stops = vec!["the"; 140_000].join("<16384>");
    let english = Configuration::named("english").unwrap();
    let out = &mut vec![];
    let read = query::read_with(english, &stops, room, Unwatched, out);
    assert!(read.unwrap().only_stops);
}

#[test]
fn parentheses_go_only_so_deep() {
    let deep = |n| {
        let text = format!("{}a{}", "(".repeat(n), ")".repeat(n));
        query::read(&text, &mut vec![]).map(drop)
    };
    assert_eq!(deep(1 << 16), Ok(()));
    let refused = deep((1 << 16) + 1).unwrap_err();
    assert_eq!(refused.state, "54001");
}

#[test]
fn a_list_of_options_can_be_stopped() {
    let read = |watch| {
        let text = "a=b,".repeat(50_000);
        Options::read(&text, |_| Err("a number"), |_| "an option", watch).map(drop)
    };
    let stopped = |why| Err(Failed::Stopped(why));
    assert_eq!(read(allowed(1 << 19, MANY)), stopped("memory"));
    assert_eq!(read(allowed(MANY, 10)), stopped("time"));
}

#[test]
fn a_headline_can_be_stopped() {
    let choose = |text: &str, q: &str, options: &str, watch| {
        let q = query(q);
        let number = |text: &str| text.parse().map_err(drop);
        let options = Options::read(options, number, drop, Unwatched);
        let options = options.ok().unwrap().unwrap();
        let simple = Configuration::Simple;
        Headliner::default().choose(simple, text, Query::new(&q), &options, watch)
    };
    let text = "a b ".repeat(5_000);
    assert_eq!(
        choose(&text, "c", "", allowed(1 << 16, MANY)),
        Err("memory")
    );
    assert_eq!(choose(&text, "c", "", allowed(1 << 20, MANY)), Ok(()));
    let every = "MaxFragments=100000, MaxWords=2, MinWords=1";
    assert_eq!(choose(&text, "a", every, allowed(MANY, 100)), Err("time"));
    let wide = "MaxWords=5000, MinWords=4999";
    assert_eq!(choose(&text, "a", wide, allowed(MANY, 100)), Err("time"));
    let words = vec!["a"; 10_000].join("|");
    // None of these is there, but each word is compared with each.
    let others = vec!["a1"; 10_000].join("|");
    assert_eq!(choose(&text, &others, "", allowed(MANY, 100)), Err("time"));
    assert_eq!(choose(&text, &words, "", allowed(MANY, 100)), Err("time"));
    // Every word of one side goes with every one of the other.
    let both = |n| vec!["(a&b)"; n].join("|");
    let few = allowed(1 << 24, MANY);
    assert_eq!(choose("a b", &both(10), "", few), Ok(()));
    let few = allowed(1 << 24, MANY);
    assert_eq!(choose("a b", &both(40), "", few), Err("memory"));
}

#[test]
fn a_query_rewritten_can_be_stopped() {
    let rewrite = |q: &str, old: &str, new: &str, watch| {
        let [q, old, new] = [q, old, new].map(query);
        let [q, old, new] = [&q, &old, &new].map(|q| Query::new(q));
        let mut out = vec![];
        query::rewrite(q, old, new, watch, &mut out).map(|()| out)
    };
    let all: Vec<_> = (0..5_000).map(|n| format!("(a & b{n})")).collect();
    let all = all.join("|");
    let time = Err(Failed::Stopped("time"));
    let memory = Err(Failed::Stopped("memory"));
    assert_eq!(rewrite(&all, "a", "z", allowed(MANY, 3)), time);
    assert_eq!(rewrite(&all, "a", "z", allowed(1 << 16, MANY)), memory);
    let done = rewrite(&all, "a", "z", allowed(1 << 23, MANY)).unwrap();
    let want: Vec<_> = Query::new(&done).words().map(|w| w.lexeme[0]).collect();
    assert_eq!(want.iter().filter(|b| **b == b'z').count(), 5_000);
    // Without a change it is copied all the same.
    assert_eq!(rewrite(&all, "", "z", allowed(1 << 16, MANY)), memory);
    // What is put in many times is larger than what was given.
    let long = vec!["x"; 5_000].join("&");
    assert_eq!(rewrite(&all, "a", &long, allowed(1 << 23, MANY)), memory);
    // A chain as deep as it is long.
    let deep = "a <-> (".repeat(60_000) + "b" + &")".repeat(60_000);
    let done = rewrite(&deep, "b", "", allowed(MANY, MANY)).unwrap();
    assert_eq!(Query::new(&done).len(), 60_000 * 2 - 1);
}
