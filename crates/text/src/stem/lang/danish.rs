// Written by scripts/snowball.py from Snowball 2.2.0's danish.sbl.
use crate::stem::env::{Env, Kept, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("hed", -1, 1), w("ethed", 0, 1), w("ered", -1, 1), w("e", -1, 1), w("erede", 3, 1), w("ende", 3, 1),
    w("erende", 5, 1), w("ene", 3, 1), w("erne", 3, 1), w("ere", 3, 1), w("en", -1, 1), w("heden", 10, 1),
    w("eren", 10, 1), w("er", -1, 1), w("heder", 13, 1), w("erer", 13, 1), w("s", -1, 2), w("heds", 16, 1),
    w("es", 16, 1), w("endes", 18, 1), w("erendes", 19, 1), w("enes", 18, 1), w("ernes", 18, 1), w("eres", 18, 1),
    w("ens", 16, 1), w("hedens", 24, 1), w("erens", 24, 1), w("ers", 16, 1), w("ets", 16, 1), w("erets", 28, 1),
    w("et", -1, 1), w("eret", 30, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("gd", -1, -1), w("dt", -1, -1), w("gt", -1, -1), w("kt", -1, -1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("ig", -1, 1), w("lig", 0, 1), w("elig", 1, 1), w("els", -1, 1), w("løst", -1, 2),
]);

#[rustfmt::skip]
static G_C: &[u8] = &[
    119, 223, 119, 1,
];

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 48, 0, 128,
];

#[rustfmt::skip]
static G_S_ENDING: &[u8] = &[
    239, 254, 42, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16,
];

struct Context {
    i_x: i32,
    i_p1: i32,
    s_ch: Kept,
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
        _ => {
            if !env.in_grouping_b(G_S_ENDING, 97, 229) {
                return false;
            }
            env.slice_del();
        }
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
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if !env.eq_s_b("st") {
            break 'lab0;
        }
        env.bra = env.cursor;
        if !env.eq_s_b("ig") {
            break 'lab0;
        }
        env.slice_del();
    }
    env.cursor = env.limit - v_1;
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_3 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        env.limit_backward = v_3;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_3;
    match among_var {
        1 => {
            env.slice_del();
            let v_4 = env.limit - env.cursor;
            r_consonant_pair(env, context);
            env.cursor = env.limit - v_4;
        }
        _ => env.slice_from("løs"),
    }
    true
}

fn r_undouble(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if !env.in_grouping_b(G_C, 98, 122) {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    context.s_ch = env.slice_to();
    if context.s_ch.is_empty() {
        return false;
    }
    env.limit_backward = v_2;
    if !env.eq_s_b(context.s_ch) {
        return false;
    }
    env.slice_del();
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_x: 0,
        i_p1: 0,
        s_ch: Kept::default(),
    };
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
    let v_5 = env.limit - env.cursor;
    r_undouble(env, context);
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    true
}
