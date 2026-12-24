// Written by scripts/snowball.py from Snowball 2.2.0's romanian.sbl.
use crate::stem::env::Env;
mod tables;
use tables::*;

struct Context {
    b_standard_suffix_removed: bool,
    i_p2: i32,
    i_p1: i32,
    i_pv: i32,
}

fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            'golab2: while !env.lost {
                let v_2 = env.cursor;
                'lab3: {
                    if !env.in_grouping(G_V, 97, 259) {
                        break 'lab3;
                    }
                    env.bra = env.cursor;
                    'lab4: {
                        let v_3 = env.cursor;
                        'lab5: {
                            if !env.eq_s("u") {
                                break 'lab5;
                            }
                            env.ket = env.cursor;
                            if !env.in_grouping(G_V, 97, 259) {
                                break 'lab5;
                            }
                            env.slice_from("U");
                            break 'lab4;
                        }
                        env.cursor = v_3;
                        if !env.eq_s("i") {
                            break 'lab3;
                        }
                        env.ket = env.cursor;
                        if !env.in_grouping(G_V, 97, 259) {
                            break 'lab3;
                        }
                        env.slice_from("I");
                    }
                    env.cursor = v_2;
                    break 'golab2;
                }
                env.cursor = v_2;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.cursor;
            'lab2: {
                if !env.in_grouping(G_V, 97, 259) {
                    break 'lab2;
                }
                'lab3: {
                    let v_3 = env.cursor;
                    'lab4: {
                        if !env.out_grouping(G_V, 97, 259) {
                            break 'lab4;
                        }
                        'golab5: loop {
                            if env.in_grouping(G_V, 97, 259) {
                                break 'golab5;
                            }
                            if env.cursor >= env.limit {
                                break 'lab4;
                            }
                            env.next_char();
                        }
                        break 'lab3;
                    }
                    env.cursor = v_3;
                    if !env.in_grouping(G_V, 97, 259) {
                        break 'lab2;
                    }
                    'golab7: loop {
                        if env.out_grouping(G_V, 97, 259) {
                            break 'golab7;
                        }
                        if env.cursor >= env.limit {
                            break 'lab2;
                        }
                        env.next_char();
                    }
                }
                break 'lab1;
            }
            env.cursor = v_2;
            if !env.out_grouping(G_V, 97, 259) {
                break 'lab0;
            }
            'lab9: {
                let v_6 = env.cursor;
                'lab10: {
                    if !env.out_grouping(G_V, 97, 259) {
                        break 'lab10;
                    }
                    'golab11: loop {
                        if env.in_grouping(G_V, 97, 259) {
                            break 'golab11;
                        }
                        if env.cursor >= env.limit {
                            break 'lab10;
                        }
                        env.next_char();
                    }
                    break 'lab9;
                }
                env.cursor = v_6;
                if !env.in_grouping(G_V, 97, 259) {
                    break 'lab0;
                }
                if env.cursor >= env.limit {
                    break 'lab0;
                }
                env.next_char();
            }
        }
        context.i_pv = env.cursor;
    }
    env.cursor = v_1;
    let v_8 = env.cursor;
    'lab13: {
        'golab14: loop {
            if env.in_grouping(G_V, 97, 259) {
                break 'golab14;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab16: loop {
            if env.out_grouping(G_V, 97, 259) {
                break 'golab16;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab18: loop {
            if env.in_grouping(G_V, 97, 259) {
                break 'golab18;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab20: loop {
            if env.out_grouping(G_V, 97, 259) {
                break 'golab20;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        context.i_p2 = env.cursor;
    }
    env.cursor = v_8;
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
                1 => env.slice_from("i"),
                2 => env.slice_from("u"),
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

fn r_rv(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv <= env.cursor
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_step_0(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("a"),
        3 => env.slice_from("e"),
        4 => env.slice_from("i"),
        5 => {
            let v_1 = env.limit - env.cursor;
            if env.eq_s_b("ab") {
                return false;
            }
            env.cursor = env.limit - v_1;
            env.slice_from("i");
        }
        6 => env.slice_from("at"),
        _ => env.slice_from("aţi"),
    }
    true
}

fn r_combo_suffix(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("abil"),
        2 => env.slice_from("ibil"),
        3 => env.slice_from("iv"),
        4 => env.slice_from("ic"),
        5 => env.slice_from("at"),
        _ => env.slice_from("it"),
    }
    context.b_standard_suffix_removed = true;
    env.cursor = env.limit - v_1;
    true
}

fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    context.b_standard_suffix_removed = false;
    'replab0: while !env.lost {
        let v_1 = env.limit - env.cursor;
        if r_combo_suffix(env, context) {
            continue 'replab0;
        }
        env.cursor = env.limit - v_1;
        break 'replab0;
    }
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r2(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => {
            if !env.eq_s_b("ţ") {
                return false;
            }
            env.bra = env.cursor;
            env.slice_from("t");
        }
        _ => env.slice_from("ist"),
    }
    context.b_standard_suffix_removed = true;
    true
}

fn r_verb_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_pv {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_pv;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            'lab0: {
                let v_3 = env.limit - env.cursor;
                if env.out_grouping_b(G_V, 97, 259) {
                    break 'lab0;
                }
                env.cursor = env.limit - v_3;
                if !env.eq_s_b("u") {
                    env.limit_backward = v_2;
                    return false;
                }
            }
            env.slice_del();
        }
        _ => env.slice_del(),
    }
    env.limit_backward = v_2;
    true
}

fn r_vowel_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_5, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_rv(env, context) {
        return false;
    }
    env.slice_del();
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_standard_suffix_removed: false,
        i_p2: 0,
        i_p1: 0,
        i_pv: 0,
    };
    let v_1 = env.cursor;
    r_prelude(env, context);
    env.cursor = v_1;
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_3 = env.limit - env.cursor;
    r_step_0(env, context);
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    r_standard_suffix(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_6 = env.limit - env.cursor;
            if context.b_standard_suffix_removed {
                break 'lab1;
            }
            env.cursor = env.limit - v_6;
            if !r_verb_suffix(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_5;
    let v_7 = env.limit - env.cursor;
    r_vowel_suffix(env, context);
    env.cursor = env.limit - v_7;
    env.cursor = env.limit_backward;
    let v_8 = env.cursor;
    r_postlude(env, context);
    env.cursor = v_8;
    true
}
