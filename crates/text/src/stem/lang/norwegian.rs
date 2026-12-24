// Written by scripts/snowball.py from Snowball 2.2.0's norwegian.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("a", -1, 1), w("e", -1, 1), w("ede", 1, 1), w("ande", 1, 1), w("ende", 1, 1), w("ane", 1, 1), w("ene", 1, 1),
    w("hetene", 6, 1), w("erte", 1, 3), w("en", -1, 1), w("heten", 9, 1), w("ar", -1, 1), w("er", -1, 1),
    w("heter", 12, 1), w("s", -1, 2), w("as", 14, 1), w("es", 14, 1), w("edes", 16, 1), w("endes", 16, 1),
    w("enes", 16, 1), w("hetenes", 19, 1), w("ens", 14, 1), w("hetens", 21, 1), w("ers", 14, 1), w("ets", 14, 1),
    w("et", -1, 1), w("het", 25, 1), w("ert", -1, 3), w("ast", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("dt", -1, -1), w("vt", -1, -1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("leg", -1, 1), w("eleg", 0, 1), w("ig", -1, 1), w("eig", 2, 1), w("lig", 2, 1), w("elig", 4, 1), w("els", -1, 1),
    w("lov", -1, 1), w("elov", 7, 1), w("slov", 7, 1), w("hetslov", 9, 1),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 48, 0, 128,
];

#[rustfmt::skip]
static G_S_ENDING: &[u8] = &[
    119, 125, 149, 1,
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
        if env.in_grouping(G_V, 97, 248) {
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
        if env.out_grouping(G_V, 97, 248) {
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
        2 => {
            'lab0: {
                let v_3 = env.limit - env.cursor;
                if env.in_grouping_b(G_S_ENDING, 98, 122) {
                    break 'lab0;
                }
                env.cursor = env.limit - v_3;
                if !env.eq_s_b("k") {
                    return false;
                }
                if !env.out_grouping_b(G_V, 97, 248) {
                    return false;
                }
            }
            env.slice_del();
        }
        _ => env.slice_from("er"),
    }
    true
}

fn r_consonant_pair(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_3 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        env.limit_backward = v_3;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_3;
    env.cursor = env.limit - v_1;
    if env.cursor <= env.limit_backward {
        return false;
    }
    env.previous_char();
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_other_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if env.find_among_b(&A_2, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    env.slice_del();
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
