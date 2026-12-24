// Written by scripts/snowball.py from Snowball 2.2.0's irish.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("b'", -1, 1), w("bh", -1, 4), w("bhf", 1, 2), w("bp", -1, 8), w("ch", -1, 5), w("d'", -1, 1), w("d'fh", 5, 2),
    w("dh", -1, 6), w("dt", -1, 9), w("fh", -1, 2), w("gc", -1, 5), w("gh", -1, 7), w("h-", -1, 1), w("m'", -1, 1),
    w("mb", -1, 4), w("mh", -1, 10), w("n-", -1, 1), w("nd", -1, 6), w("ng", -1, 7), w("ph", -1, 8), w("sh", -1, 3),
    w("t-", -1, 1), w("th", -1, 9), w("ts", -1, 3),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("íochta", -1, 1), w("aíochta", 0, 1), w("ire", -1, 2), w("aire", 2, 2), w("abh", -1, 1), w("eabh", 4, 1),
    w("ibh", -1, 1), w("aibh", 6, 1), w("amh", -1, 1), w("eamh", 8, 1), w("imh", -1, 1), w("aimh", 10, 1),
    w("íocht", -1, 1), w("aíocht", 12, 1), w("irí", -1, 2), w("airí", 14, 2),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("óideacha", -1, 6), w("patacha", -1, 5), w("achta", -1, 1), w("arcachta", 2, 2), w("eachta", 2, 1),
    w("grafaíochta", -1, 4), w("paite", -1, 5), w("ach", -1, 1), w("each", 7, 1), w("óideach", 8, 6),
    w("gineach", 8, 3), w("patach", 7, 5), w("grafaíoch", -1, 4), w("pataigh", -1, 5), w("óidigh", -1, 6),
    w("achtúil", -1, 1), w("eachtúil", 15, 1), w("gineas", -1, 3), w("ginis", -1, 3), w("acht", -1, 1),
    w("arcacht", 19, 2), w("eacht", 19, 1), w("grafaíocht", -1, 4), w("arcachtaí", -1, 2), w("grafaíochtaí", -1, 4),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("imid", -1, 1), w("aimid", 0, 1), w("ímid", -1, 1), w("aímid", 2, 1), w("adh", -1, 2), w("eadh", 4, 2),
    w("faidh", -1, 1), w("fidh", -1, 1), w("áil", -1, 2), w("ain", -1, 2), w("tear", -1, 2), w("tar", -1, 2),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 17, 4, 2,
];

struct Context {
    i_p2: i32,
    i_p1: i32,
    i_pv: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'golab1: loop {
            if env.in_grouping(G_V, 97, 250) {
                break 'golab1;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_pv = env.cursor;
        'golab3: loop {
            if env.out_grouping(G_V, 97, 250) {
                break 'golab3;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab5: loop {
            if env.in_grouping(G_V, 97, 250) {
                break 'golab5;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab7: loop {
            if env.out_grouping(G_V, 97, 250) {
                break 'golab7;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_p2 = env.cursor;
    }
    env.cursor = v_1;
    true
}

fn r_initial_morph(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_0, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("f"),
        3 => env.slice_from("s"),
        4 => env.slice_from("b"),
        5 => env.slice_from("c"),
        6 => env.slice_from("d"),
        7 => env.slice_from("g"),
        8 => env.slice_from("p"),
        9 => env.slice_from("t"),
        _ => env.slice_from("m"),
    }
    true
}

fn r_rv(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv <= env.cursor
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_noun_sfx(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_deriv(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
        2 => env.slice_from("arc"),
        3 => env.slice_from("gin"),
        4 => env.slice_from("graf"),
        5 => env.slice_from("paite"),
        _ => env.slice_from("óid"),
    }
    true
}

fn r_verb_sfx(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_p2: 0,
        i_p1: 0,
        i_pv: 0,
    };
    let v_1 = env.cursor;
    r_initial_morph(env, context);
    env.cursor = v_1;
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_3 = env.limit - env.cursor;
    r_noun_sfx(env, context);
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    r_deriv(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    r_verb_sfx(env, context);
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    true
}
