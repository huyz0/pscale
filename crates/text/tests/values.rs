//! What Postgres 17 makes of values of `tsvector` and `tsquery`, recorded by
//! `scripts/text-values.py`. `PSCALE_TEXT_CASES` names a directory with a file
//! of the same name and more cases.

mod common;

use common::compare;
use pscale_text::dictionary::{Configuration, Room};
use pscale_text::headline::{Headliner, Options};
use pscale_text::parser::Unwatched;
use pscale_text::query::{self, Failed, Notice, Query};
use pscale_text::vector::{self, Vector, Weight, build::Builder, change};
use pscale_text::{Message, Refused, rank, search};
use std::cmp::Ordering;
use std::convert::Infallible;
use std::fmt::Write;

type Answer = Result<String, Refused>;
type Out<'a> = &'a mut Vec<u8>;

/// The bytes that something appends.
fn made<E>(make: impl FnOnce(Out<'_>) -> Result<(), E>) -> Result<Vec<u8>, E> {
    // What was there before stays, and does not matter.
    let mut out = b"abc".to_vec();
    make(&mut out)?;
    assert_eq!(&out[..3], b"abc");
    Ok(out.split_off(3))
}

fn sure(make: impl FnOnce(Out<'_>)) -> Vec<u8> {
    let made = made::<Infallible>(|out| {
        make(out);
        Ok(())
    });
    made.unwrap()
}

fn text(make: impl FnOnce(Out<'_>)) -> String {
    String::from_utf8(sure(make)).unwrap()
}

fn vector(text: &str) -> Result<Vec<u8>, Refused> {
    made(|out| vector::read(text, out))
}

fn query(text: &str) -> Result<Vec<u8>, Refused> {
    made(|out| query::read(text, out).map(drop))
}

fn shown(bytes: &[u8]) -> String {
    // Each value goes out in binary and comes back.
    let sent = sure(|out| vector::send(Vector::new(bytes), out));
    let mut message = Message::new(&sent);
    let back = made(|out| vector::receive(&mut message, out)).unwrap();
    assert!(message.rest().is_empty());
    assert_eq!(back, bytes);
    text(|out| vector::print(Vector::new(bytes), out))
}

fn asked(bytes: &[u8]) -> String {
    let sent = sure(|out| query::send(Query::new(bytes), out));
    let mut message = Message::new(&sent);
    match made(|out| query::receive(&mut message, out)) {
        Ok(back) => {
            assert!(message.rest().is_empty());
            assert_eq!(back, bytes);
        }
        // Stop words can put a phrase further apart than Postgres reads back.
        Err(e) => assert!(e.message.contains("invalid phrase distance")),
    }
    text(|out| query::print(Query::new(bytes), out))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").unwrap();
        hex
    })
}

fn sign(order: Ordering) -> String {
    (order as i8).to_string()
}

fn truth(is: bool) -> String {
    if is { "true" } else { "false" }.to_owned()
}

/// As `string_to_array` has it.
fn array(text: &str) -> Vec<Option<&[u8]>> {
    let parts = text.split(' ').filter(|_| !text.is_empty());
    parts
        .map(|part| (part != "NULL").then_some(part.as_bytes()))
        .collect()
}

fn read<S: std::fmt::Debug>(make: impl FnOnce(Out<'_>) -> Result<Notice, Failed<S>>) -> Answer {
    match made(|out| make(out).map(drop)) {
        Ok(bytes) => Ok(asked(&bytes)),
        Err(Failed::Refused(refused)) => Err(refused),
        Err(Failed::Stopped(stop)) => panic!("{stop:?}"),
    }
}

fn received(
    hex: &str,
    receive: fn(&mut Message<'_>, Out<'_>) -> Result<(), Refused>,
) -> Result<Vec<u8>, Refused> {
    let digits = hex.as_bytes().chunks(2);
    let bytes: Vec<_> = digits
        .map(|two| u8::from_str_radix(str::from_utf8(two).unwrap(), 16).unwrap())
        .collect();
    let mut message = Message::new(&bytes);
    let made = made(|out| receive(&mut message, out))?;
    if message.rest().is_empty() {
        return Ok(made);
    }
    // What COPY says of more bytes than a value takes.
    Err(Refused {
        state: "22P03",
        message: "incorrect binary data format".to_owned(),
    })
}

fn weights(text: &str) -> Result<Vec<Weight>, Refused> {
    let null = || Refused {
        state: "22004",
        message: "weight array may not contain nulls".to_owned(),
    };
    let weights = array(text).into_iter();
    weights
        .map(|name| Weight::named(name.ok_or_else(null)?.first().copied().unwrap_or(0)))
        .collect()
}

fn rank(
    v: &str,
    q: &str,
    given: Option<&str>,
    normal: &str,
    by: impl FnOnce([f32; 4], Vector<'_>, Query<'_>, i32, Unwatched) -> Result<f32, Infallible>,
) -> Answer {
    let (v, q) = (vector(v)?, query(q)?);
    let weights = given.map_or(Ok(rank::WEIGHTS), |given| {
        let mut each = given.trim_matches(['{', '}']).split(',');
        rank::weights(std::array::from_fn(|_| {
            each.next().unwrap().parse().unwrap()
        }))
    })?;
    let normal = normal.parse().unwrap_or(0);
    let Ok(rank) = by(weights, Vector::new(&v), Query::new(&q), normal, Unwatched);
    Ok(hex(&rank.to_be_bytes()))
}

fn both(a: &str, b: &str, by: impl FnOnce(Query<'_>, Query<'_>, Out<'_>)) -> Answer {
    let (a, b) = (query(a)?, query(b)?);
    let made = sure(|out| by(Query::new(&a), Query::new(&b), out));
    Ok(asked(&made))
}

fn headline(text: &str, query: &[u8], options: &str) -> Answer {
    let options = match Options::read(options, int, |refused| refused, Unwatched) {
        Ok(options) => options?,
        Err(Failed::Refused(refused)) => return Err(refused),
    };
    let mut headliner = Headliner::default();
    let english = Configuration::named("english").unwrap();
    // Nothing is left of one text in the next.
    for text in ["a cat", text] {
        headliner.start();
        let Ok(()) = headliner.choose(english, text, Query::new(query), &options, Unwatched);
    }
    let out = sure(|out| headliner.write(text, &options, out));
    assert_eq!(headliner.size(&options), out.len());
    Ok(String::from_utf8(out).unwrap())
}

/// As `int4in` reads most of what is no number.
fn int(text: &str) -> Result<i32, Refused> {
    let number = text.trim().replace('_', "");
    let number = match number.strip_prefix("0x") {
        Some(digits) => i64::from_str_radix(digits, 16),
        None => number.parse(),
    };
    let refused = |state, message| Refused { state, message };
    // It says so of the first digit too many, whatever comes after it.
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let number = if digits >= 10 { Ok(i64::MAX) } else { number };
    let number = number.map_err(|_| {
        let message = format!("invalid input syntax for type integer: \"{text}\"");
        refused("22P02", message)
    })?;
    i32::try_from(number).map_err(|_| {
        let message = format!("value \"{text}\" is out of range for type integer");
        refused("22003", message)
    })
}

fn answer(name: &str, [a, b, c]: [&str; 3]) -> Answer {
    let configuration = || Configuration::named(b).unwrap();
    let room = &mut Room::default();
    let changed = |change: &dyn Fn(Vector<'_>, Out<'_>) -> Result<(), Refused>| {
        let v = vector(a)?;
        made(|out| change(Vector::new(&v), out)).map(|v| shown(&v))
    };
    match name {
        "vector" => vector(a).map(|v| shown(&v)),
        "vector_send" => {
            let v = vector(a)?;
            Ok(hex(&sure(|out| vector::send(Vector::new(&v), out))))
        }
        "vector_cmp" => {
            let (a, b) = (vector(a)?, vector(b)?);
            Ok(sign(Vector::new(&a).compare(Vector::new(&b))))
        }
        "strip" => changed(&|v, out| {
            change::strip(v, out);
            Ok(())
        }),
        "setweight" => changed(&|v, out| {
            change::weigh(v, Weight::named(b.as_bytes()[0])?, None, out);
            Ok(())
        }),
        "setweight_of" => changed(&|v, out| {
            let weight = Weight::named(c.as_bytes()[0])?;
            let chosen = change::choose(v, array(b).into_iter().flatten());
            change::weigh(v, weight, Some(&chosen), out);
            Ok(())
        }),
        "ts_delete" => changed(&|v, out| {
            let chosen = change::choose(v, array(b).into_iter().flatten());
            change::delete(v, &chosen, out)
        }),
        "ts_filter" => changed(&|v, out| {
            change::filter(v, &weights(b)?, out);
            Ok(())
        }),
        "concat" => changed(&|a, out| {
            let b = vector(b)?;
            change::join(a, Vector::new(&b), out)
        }),
        "array_to_tsvector" => made(|out| change::of_lexemes(&array(a), out)).map(|v| shown(&v)),
        "query" => query(a).map(|q| asked(&q)),
        "query_send" => {
            let q = query(a)?;
            Ok(hex(&sure(|out| query::send(Query::new(&q), out))))
        }
        "query_cmp" => {
            let (a, b) = (query(a)?, query(b)?);
            let order = query::compare(Query::new(&a), Query::new(&b));
            let key = |q| sure(|out| query::key(Query::new(q), out));
            assert_eq!(order.is_eq(), key(&a) == key(&b));
            Ok(sign(order))
        }
        "and" => both(a, b, query::both),
        "or" => both(a, b, query::either),
        "not" => both(a, "", |a, _, out| query::negate(a, out)),
        "phrase" => {
            let (a, b) = (query(a)?, query(b)?);
            let (a, b) = (Query::new(&a), Query::new(&b));
            made(|out| query::follows(a, b, c.parse().unwrap(), out)).map(|q| asked(&q))
        }
        "querytree" => {
            let q = query(a)?;
            let tree = text(|out| query::print_tree(Query::new(&q), out));
            // Something to look for is not always needed: `!a | b` is `T`.
            assert_eq!(
                query::needed(Query::new(&q)),
                tree != "T" && !q[..4].eq(&[0; 4])
            );
            Ok(tree)
        }
        "contains" => {
            let (a, b) = (query(a)?, query(b)?);
            Ok(truth(query::contains(Query::new(&a), Query::new(&b))))
        }
        "match" => {
            let (v, q) = (vector(a)?, query(b)?);
            let Ok(found) = search::finds(Vector::new(&v), Query::new(&q), Unwatched);
            Ok(truth(found))
        }
        "vector_asked" => {
            let q = query(b)?;
            let v = received(a, vector::receive)?;
            let (v, q) = (Vector::new(&v), Query::new(&q));
            let Ok(found) = search::finds(v, q, Unwatched);
            let Ok(rank) = rank::rank(rank::WEIGHTS, v, q, 0, Unwatched);
            let Ok(covers) = rank::rank_covers(rank::WEIGHTS, v, q, 0, Unwatched);
            let [rank, covers] = [rank, covers].map(|rank| hex(&rank.to_be_bytes()));
            Ok(format!("{} {rank} {covers}", truth(found)))
        }
        "ts_rank" => rank(a, b, None, c, rank::rank),
        "ts_rank_cd" => rank(a, b, None, c, rank::rank_covers),
        "ts_rank_of" => rank(a, b, Some(c), "", rank::rank),
        "ts_rank_cd_of" => rank(a, b, Some(c), "", rank::rank_covers),
        "vector_receive" => received(a, vector::receive).map(|v| shown(&v)),
        "query_receive" => received(a, query::receive).map(|q| asked(&q)),
        "to_tsvector" => {
            let mut builder = Builder::default();
            let Ok(()) = builder.read(configuration(), a, Unwatched);
            made(|out| builder.finish(out).map(drop)).map(|v| shown(&v))
        }
        "to_tsquery" => read(|out| query::read_with(configuration(), a, room, Unwatched, out)),
        "plainto" => read(|out| query::read_plain(configuration(), a, false, room, Unwatched, out)),
        "phraseto" => read(|out| query::read_plain(configuration(), a, true, room, Unwatched, out)),
        "websearch" => read(|out| query::read_web(configuration(), a, room, Unwatched, out)),
        "ts_rewrite" => {
            let [q, old, new] = [query(a)?, query(b)?, query(c)?];
            let [q, old, new] = [&q, &old, &new].map(|q| Query::new(q));
            read(|out| {
                query::rewrite(q, old, new, Unwatched, out)?;
                Ok(Notice::default())
            })
        }
        "ts_headline" => headline(a, &query(b)?, c),
        other => panic!("{other}"),
    }
}

#[test]
fn values() {
    compare("values", include_str!("oracle/values.tsv"), |case| {
        let [name, a, b, c] = case else {
            panic!("{case:?}")
        };
        Some(answer(name, [a, b, c]).unwrap_or_else(|e| format!("ERROR {} {}", e.state, e.message)))
    });
}
