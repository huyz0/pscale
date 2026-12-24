// Written by scripts/snowball.py from Snowball 2.2.0's swedish.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("a", -1, 1), w("arna", 0, 1), w("erna", 0, 1), w("heterna", 2, 1), w("orna", 0, 1), w("ad", -1, 1), w("e", -1, 1),
    w("ade", 6, 1), w("ande", 6, 1), w("arne", 6, 1), w("are", 6, 1), w("aste", 6, 1), w("en", -1, 1),
    w("anden", 12, 1), w("aren", 12, 1), w("heten", 12, 1), w("ern", -1, 1), w("ar", -1, 1), w("er", -1, 1),
    w("heter", 18, 1), w("or", -1, 1), w("s", -1, 2), w("as", 21, 1), w("arnas", 22, 1), w("ernas", 22, 1),
    w("ornas", 22, 1), w("es", 21, 1), w("ades", 26, 1), w("andes", 26, 1), w("ens", 21, 1), w("arens", 29, 1),
    w("hetens", 29, 1), w("erns", 21, 1), w("at", -1, 1), w("andet", -1, 1), w("het", -1, 1), w("ast", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("dd", -1, -1), w("gd", -1, -1), w("nn", -1, -1), w("dt", -1, -1), w("gt", -1, -1), w("kt", -1, -1),
    w("tt", -1, -1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("ig", -1, 1), w("lig", 0, 1), w("els", -1, 1), w("fullt", -1, 3), w("löst", -1, 2),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 24, 0, 32,
];

#[rustfmt::skip]
static G_S_ENDING: &[u8] = &[
    119, 127, 149,
];

struct Context {
    i_x: i32,
    i_p1: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    let v_1 = env.cursor;
    if !env.hop(3) {
        return false;
    }
    context.i_x = env.cursor;
    env.cursor = v_1;
    'golab0: loop {
        let v_2 = env.cursor;
        if env.in_grouping(G_V, 97, 246) {
            env.cursor = v_2;
            break 'golab0;
        }
        env.cursor = v_2;
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab2: loop {
        if env.out_grouping(G_V, 97, 246) {
            break 'golab2;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    context.i_p1 = env.cursor;
    if context.i_p1 < context.i_x {
        context.i_p1 = context.i_x;
    }
    true
}

fn r_main_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_0, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    match among_var {
        1 => env.slice_del(),
        _ => {
            if !env.in_grouping_b(G_S_ENDING, 98, 121) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_consonant_pair(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    let v_3 = env.limit - env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.cursor = env.limit - v_3;
    env.ket = env.cursor;
    if env.cursor <= env.limit_backward {
        env.limit_backward = v_2;
        return false;
    }
    env.previous_char();
    env.bra = env.cursor;
    env.slice_del();
    env.limit_backward = v_2;
    true
}

fn r_other_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("lös"),
        _ => env.slice_from("full"),
    }
    env.limit_backward = v_2;
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_x: 0, i_p1: 0 };
    let v_1 = env.cursor;
    r_mark_regions(env, context);
    env.cursor = v_1;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_2 = env.limit - env.cursor;
    r_main_suffix(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    r_consonant_pair(env, context);
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    r_other_suffix(env, context);
    env.cursor = env.limit - v_4;
    env.cursor = env.limit_backward;
    true
}
