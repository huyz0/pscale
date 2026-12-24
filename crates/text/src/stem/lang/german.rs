// Written by scripts/snowball.py from Snowball 2.2.0's german.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("", -1, 5), w("U", 0, 2), w("Y", 0, 1), w("ä", 0, 3), w("ö", 0, 4), w("ü", 0, 2),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("e", -1, 2), w("em", -1, 1), w("en", -1, 2), w("ern", -1, 1), w("er", -1, 1), w("s", -1, 3), w("es", 5, 2),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("en", -1, 1), w("er", -1, 1), w("st", -1, 2), w("est", 2, 1),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("ig", -1, 1), w("lich", -1, 1),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    w("end", -1, 1), w("ig", -1, 2), w("ung", -1, 1), w("lich", -1, 3), w("isch", -1, 2), w("ik", -1, 2),
    w("heit", -1, 3), w("keit", -1, 4),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 32, 8,
];

#[rustfmt::skip]
static G_S_ENDING: &[u8] = &[
    117, 30, 5,
];

#[rustfmt::skip]
static G_ST_ENDING: &[u8] = &[
    117, 30, 4,
];

struct Context {
    i_x: i32,
    i_p2: i32,
    i_p1: i32,
}

fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab0: while !env.lost {
        let v_2 = env.cursor;
        'lab1: {
            'lab2: {
                let v_3 = env.cursor;
                'lab3: {
                    env.bra = env.cursor;
                    if !env.eq_s("ß") {
                        break 'lab3;
                    }
                    env.ket = env.cursor;
                    env.slice_from("ss");
                    break 'lab2;
                }
                env.cursor = v_3;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            continue 'replab0;
        }
        env.cursor = v_2;
        break 'replab0;
    }
    env.cursor = v_1;
    'replab4: while !env.lost {
        let v_4 = env.cursor;
        'lab5: {
            'golab6: while !env.lost {
                let v_5 = env.cursor;
                'lab7: {
                    if !env.in_grouping(G_V, 97, 252) {
                        break 'lab7;
                    }
                    env.bra = env.cursor;
                    'lab8: {
                        let v_6 = env.cursor;
                        'lab9: {
                            if !env.eq_s("u") {
                                break 'lab9;
                            }
                            env.ket = env.cursor;
                            if !env.in_grouping(G_V, 97, 252) {
                                break 'lab9;
                            }
                            env.slice_from("U");
                            break 'lab8;
                        }
                        env.cursor = v_6;
                        if !env.eq_s("y") {
                            break 'lab7;
                        }
                        env.ket = env.cursor;
                        if !env.in_grouping(G_V, 97, 252) {
                            break 'lab7;
                        }
                        env.slice_from("Y");
                    }
                    env.cursor = v_5;
                    break 'golab6;
                }
                env.cursor = v_5;
                if env.cursor >= env.limit {
                    break 'lab5;
                }
                env.next_char();
            }
            continue 'replab4;
        }
        env.cursor = v_4;
        break 'replab4;
    }
    true
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    if !env.hop(3) {
        return false;
    }
    context.i_x = env.cursor;
    env.cursor = v_1;
    'golab0: loop {
        if env.in_grouping(G_V, 97, 252) {
            break 'golab0;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab2: loop {
        if env.out_grouping(G_V, 97, 252) {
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
    'golab5: loop {
        if env.in_grouping(G_V, 97, 252) {
            break 'golab5;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab7: loop {
        if env.out_grouping(G_V, 97, 252) {
            break 'golab7;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    context.i_p2 = env.cursor;
    true
}

fn r_postlude(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            env.bra = env.cursor;
            let among_var = env.find_among(&A_0, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("y"),
                2 => env.slice_from("u"),
                3 => env.slice_from("a"),
                4 => env.slice_from("o"),
                _ => {
                    if env.cursor >= env.limit {
                        break 'lab1;
                    }
                    env.next_char();
                }
            }
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_1, context);
        if among_var == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        if !r_r1(env, context) {
            break 'lab0;
        }
        match among_var {
            1 => env.slice_del(),
            2 => {
                env.slice_del();
                let v_2 = env.limit - env.cursor;
                'lab1: {
                    env.ket = env.cursor;
                    if !env.eq_s_b("s") {
                        env.cursor = env.limit - v_2;
                        break 'lab1;
                    }
                    env.bra = env.cursor;
                    if !env.eq_s_b("nis") {
                        env.cursor = env.limit - v_2;
                        break 'lab1;
                    }
                    env.slice_del();
                }
            }
            _ => {
                if !env.in_grouping_b(G_S_ENDING, 98, 116) {
                    break 'lab0;
                }
                env.slice_del();
            }
        }
    }
    env.cursor = env.limit - v_1;
    let v_3 = env.limit - env.cursor;
    'lab2: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_2, context);
        if among_var == 0 {
            break 'lab2;
        }
        env.bra = env.cursor;
        if !r_r1(env, context) {
            break 'lab2;
        }
        match among_var {
            1 => env.slice_del(),
            _ => {
                if !env.in_grouping_b(G_ST_ENDING, 98, 116) {
                    break 'lab2;
                }
                if !env.hop_back(3) {
                    break 'lab2;
                }
                env.slice_del();
            }
        }
    }
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    'lab3: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_4, context);
        if among_var == 0 {
            break 'lab3;
        }
        env.bra = env.cursor;
        if !r_r2(env, context) {
            break 'lab3;
        }
        match among_var {
            1 => {
                env.slice_del();
                let v_5 = env.limit - env.cursor;
                'lab4: {
                    env.ket = env.cursor;
                    if !env.eq_s_b("ig") {
                        env.cursor = env.limit - v_5;
                        break 'lab4;
                    }
                    env.bra = env.cursor;
                    let v_6 = env.limit - env.cursor;
                    if env.eq_s_b("e") {
                        env.cursor = env.limit - v_5;
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_6;
                    if !r_r2(env, context) {
                        env.cursor = env.limit - v_5;
                        break 'lab4;
                    }
                    env.slice_del();
                }
            }
            2 => {
                let v_7 = env.limit - env.cursor;
                if env.eq_s_b("e") {
                    break 'lab3;
                }
                env.cursor = env.limit - v_7;
                env.slice_del();
            }
            3 => {
                env.slice_del();
                let v_8 = env.limit - env.cursor;
                'lab7: {
                    env.ket = env.cursor;
                    'lab8: {
                        let v_9 = env.limit - env.cursor;
                        if env.eq_s_b("er") {
                            break 'lab8;
                        }
                        env.cursor = env.limit - v_9;
                        if !env.eq_s_b("en") {
                            env.cursor = env.limit - v_8;
                            break 'lab7;
                        }
                    }
                    env.bra = env.cursor;
                    if !r_r1(env, context) {
                        env.cursor = env.limit - v_8;
                        break 'lab7;
                    }
                    env.slice_del();
                }
            }
            _ => {
                env.slice_del();
                let v_10 = env.limit - env.cursor;
                'lab10: {
                    env.ket = env.cursor;
                    if env.find_among_b(&A_3, context) == 0 {
                        env.cursor = env.limit - v_10;
                        break 'lab10;
                    }
                    env.bra = env.cursor;
                    if !r_r2(env, context) {
                        env.cursor = env.limit - v_10;
                        break 'lab10;
                    }
                    env.slice_del();
                }
            }
        }
    }
    env.cursor = env.limit - v_4;
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_x: 0,
        i_p2: 0,
        i_p1: 0,
    };
    let v_1 = env.cursor;
    r_prelude(env, context);
    env.cursor = v_1;
    let v_2 = env.cursor;
    r_mark_regions(env, context);
    env.cursor = v_2;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    r_standard_suffix(env, context);
    env.cursor = env.limit_backward;
    let v_4 = env.cursor;
    r_postlude(env, context);
    env.cursor = v_4;
    true
}
