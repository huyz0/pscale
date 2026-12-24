// Written by scripts/snowball.py from Snowball 2.2.0's french.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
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
            env.slice_del();
            let v_1 = env.limit - env.cursor;
            'lab0: {
                env.ket = env.cursor;
                if !env.eq_s_b("ic") {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.bra = env.cursor;
                'lab1: {
                    let v_2 = env.limit - env.cursor;
                    if r_r2(env, context) {
                        env.slice_del();
                        break 'lab1;
                    }
                    env.cursor = env.limit - v_2;
                    env.slice_from("iqU");
                }
            }
        }
        3 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("log");
        }
        4 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("u");
        }
        5 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("ent");
        }
        6 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
            let v_3 = env.limit - env.cursor;
            'lab3: {
                env.ket = env.cursor;
                let among_var = env.find_among_b(&A_2, context);
                if among_var == 0 {
                    env.cursor = env.limit - v_3;
                    break 'lab3;
                }
                env.bra = env.cursor;
                match among_var {
                    1 => {
                        if !r_r2(env, context) {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.slice_del();
                        env.ket = env.cursor;
                        if !env.eq_s_b("at") {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.bra = env.cursor;
                        if !r_r2(env, context) {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.slice_del();
                    }
                    2 => 'lab4: {
                        let v_4 = env.limit - env.cursor;
                        if r_r2(env, context) {
                            env.slice_del();
                            break 'lab4;
                        }
                        env.cursor = env.limit - v_4;
                        if !r_r1(env, context) {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.slice_from("eux");
                    }
                    3 => {
                        if !r_r2(env, context) {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.slice_del();
                    }
                    _ => {
                        if !r_rv(env, context) {
                            env.cursor = env.limit - v_3;
                            break 'lab3;
                        }
                        env.slice_from("i");
                    }
                }
            }
        }
        7 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
            let v_5 = env.limit - env.cursor;
            'lab6: {
                env.ket = env.cursor;
                let among_var = env.find_among_b(&A_3, context);
                if among_var == 0 {
                    env.cursor = env.limit - v_5;
                    break 'lab6;
                }
                env.bra = env.cursor;
                match among_var {
                    1 => 'lab7: {
                        let v_6 = env.limit - env.cursor;
                        if r_r2(env, context) {
                            env.slice_del();
                            break 'lab7;
                        }
                        env.cursor = env.limit - v_6;
                        env.slice_from("abl");
                    }
                    2 => 'lab9: {
                        let v_7 = env.limit - env.cursor;
                        if r_r2(env, context) {
                            env.slice_del();
                            break 'lab9;
                        }
                        env.cursor = env.limit - v_7;
                        env.slice_from("iqU");
                    }
                    _ => {
                        if !r_r2(env, context) {
                            env.cursor = env.limit - v_5;
                            break 'lab6;
                        }
                        env.slice_del();
                    }
                }
            }
        }
        8 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
            let v_8 = env.limit - env.cursor;
            'lab11: {
                env.ket = env.cursor;
                if !env.eq_s_b("at") {
                    env.cursor = env.limit - v_8;
                    break 'lab11;
                }
                env.bra = env.cursor;
                if !r_r2(env, context) {
                    env.cursor = env.limit - v_8;
                    break 'lab11;
                }
                env.slice_del();
                env.ket = env.cursor;
                if !env.eq_s_b("ic") {
                    env.cursor = env.limit - v_8;
                    break 'lab11;
                }
                env.bra = env.cursor;
                'lab12: {
                    let v_9 = env.limit - env.cursor;
                    if r_r2(env, context) {
                        env.slice_del();
                        break 'lab12;
                    }
                    env.cursor = env.limit - v_9;
                    env.slice_from("iqU");
                }
            }
        }
        9 => env.slice_from("eau"),
        10 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_from("al");
        }
        11 => 'lab14: {
            let v_10 = env.limit - env.cursor;
            if r_r2(env, context) {
                env.slice_del();
                break 'lab14;
            }
            env.cursor = env.limit - v_10;
            if !r_r1(env, context) {
                return false;
            }
            env.slice_from("eux");
        }
        12 => {
            if !r_r1(env, context) {
                return false;
            }
            if !env.out_grouping_b(G_V, 97, 251) {
                return false;
            }
            env.slice_del();
        }
        13 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_from("ant");
            return false;
        }
        14 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_from("ent");
            return false;
        }
        _ => {
            let v_11 = env.limit - env.cursor;
            if !env.in_grouping_b(G_V, 97, 251) {
                return false;
            }
            if !r_rv(env, context) {
                return false;
            }
            env.cursor = env.limit - v_11;
            env.slice_del();
            return false;
        }
    }
    true
}

pub(super) fn r_i_verb_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_pv {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_pv;
    env.ket = env.cursor;
    if env.find_among_b(&A_5, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    let v_3 = env.limit - env.cursor;
    if env.eq_s_b("H") {
        env.limit_backward = v_2;
        return false;
    }
    env.cursor = env.limit - v_3;
    if !env.out_grouping_b(G_V, 97, 251) {
        env.limit_backward = v_2;
        return false;
    }
    env.slice_del();
    env.limit_backward = v_2;
    true
}

pub(super) fn r_verb_suffix(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_pv {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_pv;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_6, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r2(env, context) {
                env.limit_backward = v_2;
                return false;
            }
            env.slice_del();
        }
        2 => env.slice_del(),
        _ => {
            env.slice_del();
            let v_3 = env.limit - env.cursor;
            'lab0: {
                env.ket = env.cursor;
                if !env.eq_s_b("e") {
                    env.cursor = env.limit - v_3;
                    break 'lab0;
                }
                env.bra = env.cursor;
                env.slice_del();
            }
        }
    }
    env.limit_backward = v_2;
    true
}

pub(super) fn r_residual_suffix(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if !env.eq_s_b("s") {
            env.cursor = env.limit - v_1;
            break 'lab0;
        }
        env.bra = env.cursor;
        let v_2 = env.limit - env.cursor;
        'lab1: {
            let v_3 = env.limit - env.cursor;
            if env.eq_s_b("Hi") {
                break 'lab1;
            }
            env.cursor = env.limit - v_3;
            if !env.out_grouping_b(G_KEEP_WITH_S, 97, 232) {
                env.cursor = env.limit - v_1;
                break 'lab0;
            }
        }
        env.cursor = env.limit - v_2;
        env.slice_del();
    }
    if env.cursor < context.i_pv {
        return false;
    }
    let v_5 = env.limit_backward;
    env.limit_backward = context.i_pv;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_7, context);
    if among_var == 0 {
        env.limit_backward = v_5;
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r2(env, context) {
                env.limit_backward = v_5;
                return false;
            }
            'lab3: {
                let v_6 = env.limit - env.cursor;
                if env.eq_s_b("s") {
                    break 'lab3;
                }
                env.cursor = env.limit - v_6;
                if !env.eq_s_b("t") {
                    env.limit_backward = v_5;
                    return false;
                }
            }
            env.slice_del();
        }
        2 => env.slice_from("i"),
        _ => env.slice_del(),
    }
    env.limit_backward = v_5;
    true
}

pub(super) fn r_un_double(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    if env.find_among_b(&A_8, context) == 0 {
        return false;
    }
    env.cursor = env.limit - v_1;
    env.ket = env.cursor;
    if env.cursor <= env.limit_backward {
        return false;
    }
    env.previous_char();
    env.bra = env.cursor;
    env.slice_del();
    true
}

pub(super) fn r_un_accent(env: &mut Env, context: &mut Context) -> bool {
    let mut v_1 = 1;
    'replab0: loop {
        if env.out_grouping_b(G_V, 97, 251) {
            v_1 -= 1;
            continue 'replab0;
        }
        break 'replab0;
    }
    if v_1 > 0 {
        return false;
    }
    env.ket = env.cursor;
    'lab2: {
        let v_3 = env.limit - env.cursor;
        if env.eq_s_b("é") {
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        if !env.eq_s_b("è") {
            return false;
        }
    }
    env.bra = env.cursor;
    env.slice_from("e");
    true
}
