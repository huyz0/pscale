// Written by scripts/snowball.py from Snowball 2.2.0's portuguese.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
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
                1 => env.slice_from("a~"),
                2 => env.slice_from("o~"),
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

pub(super) fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.cursor;
            'lab2: {
                if !env.in_grouping(G_V, 97, 250) {
                    break 'lab2;
                }
                'lab3: {
                    let v_3 = env.cursor;
                    'lab4: {
                        if !env.out_grouping(G_V, 97, 250) {
                            break 'lab4;
                        }
                        'golab5: loop {
                            if env.in_grouping(G_V, 97, 250) {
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
                    if !env.in_grouping(G_V, 97, 250) {
                        break 'lab2;
                    }
                    'golab7: loop {
                        if env.out_grouping(G_V, 97, 250) {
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
            if !env.out_grouping(G_V, 97, 250) {
                break 'lab0;
            }
            'lab9: {
                let v_6 = env.cursor;
                'lab10: {
                    if !env.out_grouping(G_V, 97, 250) {
                        break 'lab10;
                    }
                    'golab11: loop {
                        if env.in_grouping(G_V, 97, 250) {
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
                if !env.in_grouping(G_V, 97, 250) {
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
            if env.in_grouping(G_V, 97, 250) {
                break 'golab14;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab16: loop {
            if env.out_grouping(G_V, 97, 250) {
                break 'golab16;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab18: loop {
            if env.in_grouping(G_V, 97, 250) {
                break 'golab18;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab20: loop {
            if env.out_grouping(G_V, 97, 250) {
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

pub(super) fn r_postlude(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            env.bra = env.cursor;
            let among_var = env.find_among(&A_1, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("ã"),
                2 => env.slice_from("õ"),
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

pub(super) fn r_rv(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv <= env.cursor
}

pub(super) fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

pub(super) fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

pub(super) fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_5, context);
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
        2 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("log");
        }
        3 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("u");
        }
        4 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("ente");
        }
        5 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
            let v_1 = env.limit - env.cursor;
            'lab0: {
                env.ket = env.cursor;
                let among_var = env.find_among_b(&A_2, context);
                if among_var == 0 {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.bra = env.cursor;
                if !r_r2(env, context) {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.slice_del();
                if among_var == 1 {
                    env.ket = env.cursor;
                    if !env.eq_s_b("at") {
                        env.cursor = env.limit - v_1;
                        break 'lab0;
                    }
                    env.bra = env.cursor;
                    if !r_r2(env, context) {
                        env.cursor = env.limit - v_1;
                        break 'lab0;
                    }
                    env.slice_del();
                }
            }
        }
        6 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
            let v_2 = env.limit - env.cursor;
            'lab1: {
                env.ket = env.cursor;
                if env.find_among_b(&A_3, context) == 0 {
                    env.cursor = env.limit - v_2;
                    break 'lab1;
                }
                env.bra = env.cursor;
                if !r_r2(env, context) {
                    env.cursor = env.limit - v_2;
                    break 'lab1;
                }
                env.slice_del();
            }
        }
        7 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
            let v_3 = env.limit - env.cursor;
            'lab2: {
                env.ket = env.cursor;
                if env.find_among_b(&A_4, context) == 0 {
                    env.cursor = env.limit - v_3;
                    break 'lab2;
                }
                env.bra = env.cursor;
                if !r_r2(env, context) {
                    env.cursor = env.limit - v_3;
                    break 'lab2;
                }
                env.slice_del();
            }
        }
        8 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
            let v_4 = env.limit - env.cursor;
            'lab3: {
                env.ket = env.cursor;
                if !env.eq_s_b("at") {
                    env.cursor = env.limit - v_4;
                    break 'lab3;
                }
                env.bra = env.cursor;
                if !r_r2(env, context) {
                    env.cursor = env.limit - v_4;
                    break 'lab3;
                }
                env.slice_del();
            }
        }
        _ => {
            if !r_rv(env, context) {
                return false;
            }
            if !env.eq_s_b("e") {
                return false;
            }
            env.slice_from("ir");
        }
    }
    true
}

pub(super) fn r_verb_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_pv {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_pv;
    env.ket = env.cursor;
    if env.find_among_b(&A_6, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    env.limit_backward = v_2;
    true
}

pub(super) fn r_residual_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_7, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_rv(env, context) {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_residual_form(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_8, context);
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
            env.ket = env.cursor;
            'lab0: {
                let v_1 = env.limit - env.cursor;
                'lab1: {
                    if !env.eq_s_b("u") {
                        break 'lab1;
                    }
                    env.bra = env.cursor;
                    let v_2 = env.limit - env.cursor;
                    if !env.eq_s_b("g") {
                        break 'lab1;
                    }
                    env.cursor = env.limit - v_2;
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !env.eq_s_b("i") {
                    return false;
                }
                env.bra = env.cursor;
                let v_3 = env.limit - env.cursor;
                if !env.eq_s_b("c") {
                    return false;
                }
                env.cursor = env.limit - v_3;
            }
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => env.slice_from("c"),
    }
    true
}
