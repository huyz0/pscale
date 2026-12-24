// Written by scripts/snowball.py from Snowball 2.2.0's dutch.sbl.
use crate::stem::env::Env;
mod tables;
use tables::*;

struct Context {
    i_p2: i32,
    i_p1: i32,
    b_e_found: bool,
}

fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab0: while !env.lost {
        let v_2 = env.cursor;
        'lab1: {
            env.bra = env.cursor;
            let among_var = env.find_among(&A_0, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("a"),
                2 => env.slice_from("e"),
                3 => env.slice_from("i"),
                4 => env.slice_from("o"),
                5 => env.slice_from("u"),
                _ => {
                    if env.cursor >= env.limit {
                        break 'lab1;
                    }
                    env.next_char();
                }
            }
            continue 'replab0;
        }
        env.cursor = v_2;
        break 'replab0;
    }
    env.cursor = v_1;
    let v_3 = env.cursor;
    'lab2: {
        env.bra = env.cursor;
        if !env.eq_s("y") {
            env.cursor = v_3;
            break 'lab2;
        }
        env.ket = env.cursor;
        env.slice_from("Y");
    }
    'replab3: while !env.lost {
        let v_4 = env.cursor;
        'lab4: {
            'golab5: while !env.lost {
                let v_5 = env.cursor;
                'lab6: {
                    if !env.in_grouping(G_V, 97, 232) {
                        break 'lab6;
                    }
                    env.bra = env.cursor;
                    'lab7: {
                        let v_6 = env.cursor;
                        'lab8: {
                            if !env.eq_s("i") {
                                break 'lab8;
                            }
                            env.ket = env.cursor;
                            if !env.in_grouping(G_V, 97, 232) {
                                break 'lab8;
                            }
                            env.slice_from("I");
                            break 'lab7;
                        }
                        env.cursor = v_6;
                        if !env.eq_s("y") {
                            break 'lab6;
                        }
                        env.ket = env.cursor;
                        env.slice_from("Y");
                    }
                    env.cursor = v_5;
                    break 'golab5;
                }
                env.cursor = v_5;
                if env.cursor >= env.limit {
                    break 'lab4;
                }
                env.next_char();
            }
            continue 'replab3;
        }
        env.cursor = v_4;
        break 'replab3;
    }
    true
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    'golab0: loop {
        if env.in_grouping(G_V, 97, 232) {
            break 'golab0;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab2: loop {
        if env.out_grouping(G_V, 97, 232) {
            break 'golab2;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    context.i_p1 = env.cursor;
    if context.i_p1 < 3 {
        context.i_p1 = 3;
    }
    'golab5: loop {
        if env.in_grouping(G_V, 97, 232) {
            break 'golab5;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab7: loop {
        if env.out_grouping(G_V, 97, 232) {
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
            let among_var = env.find_among(&A_1, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("y"),
                2 => env.slice_from("i"),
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

fn r_undouble(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    if env.find_among_b(&A_2, context) == 0 {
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

fn r_e_ending(env: &mut Env, context: &mut Context) -> bool {
    context.b_e_found = false;
    env.ket = env.cursor;
    if !env.eq_s_b("e") {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    let v_1 = env.limit - env.cursor;
    if !env.out_grouping_b(G_V, 97, 232) {
        return false;
    }
    env.cursor = env.limit - v_1;
    env.slice_del();
    context.b_e_found = true;
    r_undouble(env, context)
}

fn r_en_ending(env: &mut Env, context: &mut Context) -> bool {
    if !r_r1(env, context) {
        return false;
    }
    let v_1 = env.limit - env.cursor;
    if !env.out_grouping_b(G_V, 97, 232) {
        return false;
    }
    env.cursor = env.limit - v_1;
    let v_2 = env.limit - env.cursor;
    if env.eq_s_b("gem") {
        return false;
    }
    env.cursor = env.limit - v_2;
    env.slice_del();
    r_undouble(env, context)
}

fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_3, context);
        if among_var == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        match among_var {
            1 => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_from("heid");
            }
            2 => {
                if !r_en_ending(env, context) {
                    break 'lab0;
                }
            }
            _ => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                if !env.out_grouping_b(G_V_J, 97, 232) {
                    break 'lab0;
                }
                env.slice_del();
            }
        }
    }
    env.cursor = env.limit - v_1;
    let v_2 = env.limit - env.cursor;
    r_e_ending(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    'lab1: {
        env.ket = env.cursor;
        if !env.eq_s_b("heid") {
            break 'lab1;
        }
        env.bra = env.cursor;
        if !r_r2(env, context) {
            break 'lab1;
        }
        let v_4 = env.limit - env.cursor;
        if env.eq_s_b("c") {
            break 'lab1;
        }
        env.cursor = env.limit - v_4;
        env.slice_del();
        env.ket = env.cursor;
        if !env.eq_s_b("en") {
            break 'lab1;
        }
        env.bra = env.cursor;
        if !r_en_ending(env, context) {
            break 'lab1;
        }
    }
    env.cursor = env.limit - v_3;
    let v_5 = env.limit - env.cursor;
    'lab3: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_4, context);
        if among_var == 0 {
            break 'lab3;
        }
        env.bra = env.cursor;
        match among_var {
            1 => {
                if !r_r2(env, context) {
                    break 'lab3;
                }
                env.slice_del();
                'lab4: {
                    let v_6 = env.limit - env.cursor;
                    'lab5: {
                        env.ket = env.cursor;
                        if !env.eq_s_b("ig") {
                            break 'lab5;
                        }
                        env.bra = env.cursor;
                        if !r_r2(env, context) {
                            break 'lab5;
                        }
                        let v_7 = env.limit - env.cursor;
                        if env.eq_s_b("e") {
                            break 'lab5;
                        }
                        env.cursor = env.limit - v_7;
                        env.slice_del();
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_6;
                    if !r_undouble(env, context) {
                        break 'lab3;
                    }
                }
            }
            2 => {
                if !r_r2(env, context) {
                    break 'lab3;
                }
                let v_8 = env.limit - env.cursor;
                if env.eq_s_b("e") {
                    break 'lab3;
                }
                env.cursor = env.limit - v_8;
                env.slice_del();
            }
            3 => {
                if !r_r2(env, context) {
                    break 'lab3;
                }
                env.slice_del();
                if !r_e_ending(env, context) {
                    break 'lab3;
                }
            }
            4 => {
                if !r_r2(env, context) {
                    break 'lab3;
                }
                env.slice_del();
            }
            _ => {
                if !r_r2(env, context) {
                    break 'lab3;
                }
                if !context.b_e_found {
                    break 'lab3;
                }
                env.slice_del();
            }
        }
    }
    env.cursor = env.limit - v_5;
    let v_9 = env.limit - env.cursor;
    'lab8: {
        if !env.out_grouping_b(G_V_I, 73, 232) {
            break 'lab8;
        }
        let v_10 = env.limit - env.cursor;
        if env.find_among_b(&A_5, context) == 0 {
            break 'lab8;
        }
        if !env.out_grouping_b(G_V, 97, 232) {
            break 'lab8;
        }
        env.cursor = env.limit - v_10;
        env.ket = env.cursor;
        if env.cursor <= env.limit_backward {
            break 'lab8;
        }
        env.previous_char();
        env.bra = env.cursor;
        env.slice_del();
    }
    env.cursor = env.limit - v_9;
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_p2: 0,
        i_p1: 0,
        b_e_found: false,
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
