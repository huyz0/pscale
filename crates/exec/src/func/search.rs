//! The functions of `tsvector_op.c`, `to_tsany.c`, `tsquery_op.c` and `tsrank.c`: a text as its
//! lexemes, what a search looks for, whether one finds the other and how well.

use std::cell::RefCell;

use pscale_text::query::{self, Query};
use pscale_text::rank::{self, WEIGHTS};
use pscale_text::vector::{Vector, Weight, change};

use super::kernel::{
    Arg, Bool, Float4, Int4, Json, Jsonb, Out, Reader, Ret, Strings, Text, Tsquery, Tsvector,
    bytes, fixed, one,
};
use super::name::Char;
use super::objects::{Regconfig, Regdictionary};
use super::vector::{Float4s, array_kind};
use super::{Entry, Run, table};
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::memory::Reservation;
use crate::scalar::json::parts::Parts;
use crate::scalar::search::{compare, config, config_oid, dictionary, equal, error};
use crate::types::array::{ArrayRef, ArrayWriter, Dim};
use crate::types::jsonb::JsonbRef;
use crate::types::{Datum, TypeKind};

mod kit;
mod ranked;

pub(crate) use kit::vector_of;

pub(crate) use kit::Guard;
use kit::{Form, Kit};

array_kind!(Texts, Text);
array_kind!(Chars, Char);

table! {
    3616 "tsvector_lt" (a: Tsvector, b: Tsvector) -> Bool = Ok(order(a, b).is_lt().into());
    3617 "tsvector_le" (a: Tsvector, b: Tsvector) -> Bool = Ok(order(a, b).is_le().into());
    3618 "tsvector_eq" (a: Tsvector, b: Tsvector) -> Bool = Ok((a == b).into());
    3619 "tsvector_ne" (a: Tsvector, b: Tsvector) -> Bool = Ok((a != b).into());
    3620 "tsvector_ge" (a: Tsvector, b: Tsvector) -> Bool = Ok(order(a, b).is_ge().into());
    3621 "tsvector_gt" (a: Tsvector, b: Tsvector) -> Bool = Ok(order(a, b).is_gt().into());
    3622 "tsvector_cmp" (a: Tsvector, b: Tsvector) -> Int4 = Ok(order(a, b) as i32);
    3711 "length" (a: Tsvector) -> Int4 = Ok(Vector::new(a).len() as i32);
    3623 "strip" (a: Tsvector) -> Tsvector |out| = {
        change::strip(Vector::new(a), out.spare(a.len())?);
        Ok(())
    };
    3624 "setweight" (a: Tsvector, weight: Char) -> Tsvector |out| = {
        change::weigh(Vector::new(a), named(weight)?, None, out.spare(a.len())?);
        Ok(())
    };
    3320 "setweight" (a: Tsvector, weight: Char, of: Texts) -> Tsvector |out| = {
        let (weight, to) = (named(weight)?, out.spare(a.len())?);
        let a = Vector::new(a);
        change::weigh(a, weight, Some(&choose(a, of)), to);
        Ok(())
    };
    3321 "ts_delete" (a: Tsvector, lexeme: Text) -> Tsvector |out| = {
        let (to, a) = (out.spare(a.len())?, Vector::new(a));
        change::delete(a, &change::choose(a, [lexeme]), to).map_err(error)
    };
    3323 "ts_delete" (a: Tsvector, of: Texts) -> Tsvector |out| = {
        let (to, a) = (out.spare(a.len())?, Vector::new(a));
        change::delete(a, &choose(a, of), to).map_err(error)
    };
    3319 "ts_filter" (a: Tsvector, weights: Chars) -> Tsvector |out| = {
        let weights = (0..weights.len()).map(|i| match weights.item(i) {
            Some(b) => named(b[0].into()),
            None => Err(null("weight array may not contain nulls")),
        });
        let mut kept = [false; 4];
        for weight in weights {
            kept[weight? as usize] = true;
        }
        let all = [Weight::D, Weight::C, Weight::B, Weight::A];
        let kept: Vec<_> = all.into_iter().filter(|w| kept[*w as usize]).collect();
        change::filter(Vector::new(a), &kept, out.spare(a.len())?);
        Ok(())
    };
    3327 "array_to_tsvector" (a: Texts) -> Tsvector |out| = {
        let _beside = out.beside(32 * a.len())?;
        let lexemes: Vec<_> = (0..a.len()).map(|i| a.item(i)).collect();
        change::of_lexemes(&lexemes, out.buffer()).map_err(error)
    };
    3723 "ts_lexize" (dictionary: Regdictionary, word: Text) -> Texts |out| = {
        let dictionary = self::dictionary(dictionary)?;
        // A lexeme is no longer than its word, but for a little.
        let _beside = out.beside(word.len())?;
        out.spare(word.len())?;
        let mut room = Vec::new();
        let lexeme = dictionary.lexeme(utf8(word)?, &mut room);
        texts(lexeme.into_iter(), out)
    };
    3326 "tsvector_to_array" (a: Tsvector) -> Texts |out| = lexemes(a, out);
    3625 "tsvector_concat" (a: Tsvector, b: Tsvector) -> Tsvector |out| = {
        let to = out.spare(a.len() + b.len())?;
        change::join(Vector::new(a), Vector::new(b), to).map_err(error)
    };
    3662 "tsquery_lt" (a: Tsquery, b: Tsquery) -> Bool = Ok(order_queries(a, b).is_lt().into());
    3663 "tsquery_le" (a: Tsquery, b: Tsquery) -> Bool = Ok(order_queries(a, b).is_le().into());
    3664 "tsquery_eq" (a: Tsquery, b: Tsquery) -> Bool = Ok(equal(TypeKind::Tsquery, a, b).into());
    3665 "tsquery_ne" (a: Tsquery, b: Tsquery) -> Bool = {
        Ok((!equal(TypeKind::Tsquery, a, b)).into())
    };
    3666 "tsquery_ge" (a: Tsquery, b: Tsquery) -> Bool = Ok(order_queries(a, b).is_ge().into());
    3667 "tsquery_gt" (a: Tsquery, b: Tsquery) -> Bool = Ok(order_queries(a, b).is_gt().into());
    3668 "tsquery_cmp" (a: Tsquery, b: Tsquery) -> Int4 = Ok(order_queries(a, b) as i32);
    3669 "tsquery_and" (a: Tsquery, b: Tsquery) -> Tsquery |out| = {
        let (_beside, to) = both(a, b, out)?;
        query::both(Query::new(a), Query::new(b), to);
        Ok(())
    };
    3670 "tsquery_or" (a: Tsquery, b: Tsquery) -> Tsquery |out| = {
        let (_beside, to) = both(a, b, out)?;
        query::either(Query::new(a), Query::new(b), to);
        Ok(())
    };
    5003 "tsquery_phrase" (a: Tsquery, b: Tsquery) -> Tsquery |out| = {
        let (_beside, to) = both(a, b, out)?;
        query::follows(Query::new(a), Query::new(b), 1, to).map_err(error)
    };
    5004 "tsquery_phrase" (a: Tsquery, b: Tsquery, apart: Int4) -> Tsquery |out| = {
        let (_beside, to) = both(a, b, out)?;
        query::follows(Query::new(a), Query::new(b), apart, to).map_err(error)
    };
    3671 "tsquery_not" (a: Tsquery) -> Tsquery |out| = {
        let (_beside, to) = both(a, a, out)?;
        query::negate(Query::new(a), to);
        Ok(())
    };
    3672 "numnode" (a: Tsquery) -> Int4 = Ok(Query::new(a).len() as i32);
    3673 "querytree" (a: Tsquery) -> Text |out| = {
        let _beside = out.beside(NODE * a.len())?;
        let to = out.spare(crate::scalar::search::TEXT * a.len() + 4)?;
        query::print_tree(Query::new(a), to);
        Ok(())
    };
    3691 "tsq_mcontains" (a: Tsquery, b: Tsquery) -> Bool = {
        Ok(query::contains(Query::new(a), Query::new(b)).into())
    };
    3692 "tsq_mcontained" (a: Tsquery, b: Tsquery) -> Bool = {
        Ok(query::contains(Query::new(b), Query::new(a)).into())
    };
}

/// Entries as those of [`table`], whose bodies have a [`Kit`] too, the same for all rows of a
/// batch. `$stable` is whether the result depends on the session.
macro_rules! searches {
    ($($oid:literal $name:literal ($($a:ident: $k:ident),*) -> $kind:ident $r:ident $stable:literal
        |$kit:ident $(, $out:ident)?| = $body:expr;)*) => {
        &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[$(<$k as Arg>::KIND),*],
            ret: <$r as Arg>::KIND,
            stable: $stable,
            run: searches!(@$kind ($($a: $k),*) $r |$kit $(, $out)?| $body),
        },)*]
    };
    (@fixed ($($a:ident: $k:ident),*) $r:ident |$kit:ident| $body:expr) => {
        Run::Strict(
            |args, n, sel, env| {
                let mut each = args.iter();
                $(let $a = Reader::<$k>::new(each.next().expect("an argument"));)*
                let _ = &mut each;
                let kit = RefCell::new(Kit::new(env));
                fixed::<$r>(args, n, sel, |_i| {
                    let $kit = &mut *kit.borrow_mut();
                    $(let $a = $a.get(_i);)*
                    let v = $body;
                    $kit.tidy();
                    v
                })
            },
            |args, env| {
                let mut each = args.iter();
                $(let $a = <$k as Arg>::of(each.next().expect("an argument"));)*
                let _ = &mut each;
                let $kit = &mut Kit::new(env);
                let v: Result<<$r as Ret>::Item> = $body;
                v.map(<$r as Ret>::datum)
            },
        )
    };
    (@made ($($a:ident: $k:ident),*) $r:ident |$kit:ident, $out:ident| $body:expr) => {
        Run::Strict(
            |args, n, sel, env| {
                let mut each = args.iter();
                $(let $a = Reader::<$k>::new(each.next().expect("an argument"));)*
                let kit = RefCell::new(Kit::new(env));
                bytes(<$r as Arg>::KIND, args, n, sel, env.budget, |i, $out| {
                    let $kit = &mut *kit.borrow_mut();
                    $(let $a = $a.get(i);)*
                    let made = $body;
                    $kit.tidy();
                    made
                })
            },
            |args, env| {
                let mut each = args.iter();
                $(let $a = <$k as Arg>::of(each.next().expect("an argument"));)*
                let $kit = &mut Kit::new(env);
                one(<$r as Arg>::KIND, env.budget, |$out| $body)
            },
        )
    };
}

use searches;

pub(super) static RANKED: [&[Entry]; 2] = [ranked::TABLE, ranked::READ];

pub(super) static READ: &[Entry] = searches! {
    3759 "get_current_ts_config" () -> fixed Regconfig true |kit| = Ok(config_oid(kit.current).into());
    3745 "to_tsvector" (config: Regconfig, text: Text) -> made Tsvector false |kit, out| =
        kit.vector(self::config(config)?, text, out);
    3749 "to_tsvector" (text: Text) -> made Tsvector true |kit, out| =
        kit.vector(kit.current, text, out);
    4209 "to_tsvector" (j: Jsonb) -> made Tsvector true |kit, out| =
        kit.jsonb(Ok(kit.current), j, Parts::STRINGS, out);
    4210 "to_tsvector" (j: Json) -> made Tsvector true |kit, out| =
        kit.json(Ok(kit.current), j, Parts::STRINGS, out);
    4211 "to_tsvector" (config: Regconfig, j: Jsonb) -> made Tsvector false |kit, out| =
        kit.jsonb(self::config(config), j, Parts::STRINGS, out);
    4212 "to_tsvector" (config: Regconfig, j: Json) -> made Tsvector false |kit, out| =
        kit.json(self::config(config), j, Parts::STRINGS, out);
    4213 "jsonb_to_tsvector" (j: Jsonb, parts: Jsonb) -> made Tsvector true |kit, out| =
        kit.jsonb(Ok(kit.current), j, Parts::named(JsonbRef::of(parts))?, out);
    4214 "jsonb_to_tsvector" (config: Regconfig, j: Jsonb, parts: Jsonb) -> made Tsvector false |kit, out| =
        kit.jsonb(self::config(config), j, Parts::named(JsonbRef::of(parts))?, out);
    4215 "json_to_tsvector" (j: Json, parts: Jsonb) -> made Tsvector true |kit, out| =
        kit.json(Ok(kit.current), j, Parts::named(JsonbRef::of(parts))?, out);
    4216 "json_to_tsvector" (config: Regconfig, j: Json, parts: Jsonb) -> made Tsvector false |kit, out| =
        kit.json(self::config(config), j, Parts::named(JsonbRef::of(parts))?, out);
    3746 "to_tsquery" (config: Regconfig, text: Text) -> made Tsquery false |kit, out| =
        kit.query(Form::Operators, self::config(config), text, out);
    3750 "to_tsquery" (text: Text) -> made Tsquery true |kit, out| =
        kit.query(Form::Operators, Ok(kit.current), text, out);
    3747 "plainto_tsquery" (config: Regconfig, text: Text) -> made Tsquery false |kit, out| =
        kit.query(Form::Words, self::config(config), text, out);
    3751 "plainto_tsquery" (text: Text) -> made Tsquery true |kit, out| =
        kit.query(Form::Words, Ok(kit.current), text, out);
    5006 "phraseto_tsquery" (config: Regconfig, text: Text) -> made Tsquery false |kit, out| =
        kit.query(Form::Phrase, self::config(config), text, out);
    5001 "phraseto_tsquery" (text: Text) -> made Tsquery true |kit, out| =
        kit.query(Form::Phrase, Ok(kit.current), text, out);
    5007 "websearch_to_tsquery" (config: Regconfig, text: Text) -> made Tsquery false |kit, out| =
        kit.query(Form::Web, self::config(config), text, out);
    5009 "websearch_to_tsquery" (text: Text) -> made Tsquery true |kit, out| =
        kit.query(Form::Web, Ok(kit.current), text, out);
    3743 "ts_headline" (config: Regconfig, text: Text, q: Tsquery, by: Text) -> made Text false |kit, out| =
        kit.headline(self::config(config)?, text, q, Some(by), out);
    3744 "ts_headline" (config: Regconfig, text: Text, q: Tsquery) -> made Text false |kit, out| =
        kit.headline(self::config(config)?, text, q, None, out);
    3754 "ts_headline" (text: Text, q: Tsquery, by: Text) -> made Text true |kit, out| =
        kit.headline(kit.current, text, q, Some(by), out);
    3755 "ts_headline" (text: Text, q: Tsquery) -> made Text true |kit, out| =
        kit.headline(kit.current, text, q, None, out);
    4201 "ts_headline" (config: Regconfig, j: Jsonb, q: Tsquery, by: Text) -> made Jsonb false |kit, out| =
        kit.headline_jsonb(self::config(config)?, j, q, Some(by), out);
    4202 "ts_headline" (config: Regconfig, j: Jsonb, q: Tsquery) -> made Jsonb false |kit, out| =
        kit.headline_jsonb(self::config(config)?, j, q, None, out);
    4203 "ts_headline" (j: Jsonb, q: Tsquery, by: Text) -> made Jsonb true |kit, out| =
        kit.headline_jsonb(kit.current, j, q, Some(by), out);
    4204 "ts_headline" (j: Jsonb, q: Tsquery) -> made Jsonb true |kit, out| =
        kit.headline_jsonb(kit.current, j, q, None, out);
    4205 "ts_headline" (config: Regconfig, j: Json, q: Tsquery, by: Text) -> made Json false |kit, out| =
        kit.headline_json(self::config(config)?, j, q, Some(by), out);
    4206 "ts_headline" (config: Regconfig, j: Json, q: Tsquery) -> made Json false |kit, out| =
        kit.headline_json(self::config(config)?, j, q, None, out);
    4207 "ts_headline" (j: Json, q: Tsquery, by: Text) -> made Json true |kit, out| =
        kit.headline_json(kit.current, j, q, Some(by), out);
    4208 "ts_headline" (j: Json, q: Tsquery) -> made Json true |kit, out| =
        kit.headline_json(kit.current, j, q, None, out);
    3684 "ts_rewrite" (q: Tsquery, old: Tsquery, new: Tsquery) -> made Tsquery false |kit, out| =
        kit.rewrite(q, old, new, out);
    3634 "ts_match_vq" (v: Tsvector, q: Tsquery) -> fixed Bool false |kit| = kit.finds(v, q);
    3635 "ts_match_qv" (q: Tsquery, v: Tsvector) -> fixed Bool false |kit| = kit.finds(v, q);
    3760 "ts_match_tt" (text: Text, words: Text) -> fixed Bool true |kit| = {
        let q = kit.apart(TypeKind::Tsquery, |kit, out| {
            kit.query(Form::Words, Ok(kit.current), words, out)
        })?;
        kit.text_finds(text, Tsquery::of(&q))
    };
    3761 "ts_match_tq" (text: Text, q: Tsquery) -> fixed Bool true |kit| = kit.text_finds(text, q);
    3703 "ts_rank" (weights: Float4s, v: Tsvector, q: Tsquery, by: Int4) -> fixed Float4 false |kit| =
        kit.rank(self::weights(weights)?, v, q, by);
    3704 "ts_rank" (weights: Float4s, v: Tsvector, q: Tsquery) -> fixed Float4 false |kit| =
        kit.rank(self::weights(weights)?, v, q, 0);
    3705 "ts_rank" (v: Tsvector, q: Tsquery, by: Int4) -> fixed Float4 false |kit| =
        kit.rank(WEIGHTS, v, q, by);
    3706 "ts_rank" (v: Tsvector, q: Tsquery) -> fixed Float4 false |kit| =
        kit.rank(WEIGHTS, v, q, 0);
    3707 "ts_rank_cd" (weights: Float4s, v: Tsvector, q: Tsquery, by: Int4) -> fixed Float4 false |kit| =
        kit.rank_covers(self::weights(weights)?, v, q, by);
    3708 "ts_rank_cd" (weights: Float4s, v: Tsvector, q: Tsquery) -> fixed Float4 false |kit| =
        kit.rank_covers(self::weights(weights)?, v, q, 0);
    3709 "ts_rank_cd" (v: Tsvector, q: Tsquery, by: Int4) -> fixed Float4 false |kit| =
        kit.rank_covers(WEIGHTS, v, q, by);
    3710 "ts_rank_cd" (v: Tsvector, q: Tsquery) -> fixed Float4 false |kit| =
        kit.rank_covers(WEIGHTS, v, q, 0);
};

/// The memory that work on a query takes for each byte of it.
const NODE: usize = 8;

fn order(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    compare(TypeKind::Tsvector, a, b)
}

fn order_queries(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    compare(TypeKind::Tsquery, a, b)
}

/// The weight that a `"char"` names.
fn named(weight: i64) -> Result<Weight> {
    Weight::named(weight as u8).map_err(error)
}

#[cold]
fn null(message: &str) -> ExecError {
    ExecError::new(SqlState::NullValueNotAllowed, message)
}

/// A `text` is UTF-8; this says so to the compiler.
pub(crate) fn utf8(b: &[u8]) -> Result<&str> {
    std::str::from_utf8(b)
        .map_err(|_| ExecError::new(SqlState::DataCorrupted, "a text that is not UTF-8"))
}

/// The memory to make a query of these two, and where to.
fn both<'o>(
    a: &[u8],
    b: &[u8],
    out: &'o mut Out<'_>,
) -> Result<(Option<Reservation>, &'o mut Vec<u8>)> {
    let bytes = a.len() + b.len();
    Ok((out.beside(NODE * bytes)?, out.spare(bytes + 8)?))
}

/// Which lexemes of `a` are in the array.
fn choose(a: Vector<'_>, of: ArrayRef<'_>) -> Vec<bool> {
    change::choose(a, (0..of.len()).filter_map(|i| of.item(i)))
}

/// The weights of a rank (`getWeights`).
fn weights(given: ArrayRef<'_>) -> Result<[f32; 4]> {
    let wrong = |message: &str| Err(ExecError::new(SqlState::ArraySubscriptError, message));
    if given.ndim() != 1 {
        return wrong("array of weight must be one-dimensional");
    }
    if given.len() < 4 {
        return wrong("array of weight is too short");
    }
    if given.has_nulls() {
        return Err(null("array of weight must not contain nulls"));
    }
    let weight = |i| f32::from_le_bytes(crate::types::packed::le(given.raw(i)));
    rank::weights([0, 1, 2, 3].map(weight)).map_err(error)
}

/// `tsvector_to_array`.
fn lexemes(a: &[u8], out: &mut Out<'_>) -> Result<()> {
    let a = Vector::new(a);
    let mut each = a.iter().map(|(lexeme, _)| utf8(lexeme));
    // The array ends at the first that is damaged.
    let mut damaged = None;
    texts(
        each.by_ref()
            .map_while(|text| text.map_err(|e| damaged = Some(e)).ok()),
        out,
    )?;
    damaged.map_or(Ok(()), Err)
}

/// An array of texts.
pub(crate) fn texts<'t>(all: impl Iterator<Item = &'t str>, out: &mut Out<'_>) -> Result<()> {
    let mut writer = ArrayWriter::new(TypeKind::Text, out.budget());
    let to = out.buffer();
    writer.start(to);
    let mut len = 0;
    for text in all {
        to.extend_from_slice(text.as_bytes());
        writer.item(to)?;
        len += 1;
    }
    let dims = (len > 0).then_some(Dim { len, lower: 1 });
    writer.finish(dims.as_slice(), to);
    Ok(())
}
