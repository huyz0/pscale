// Written by scripts/snowball.py from Snowball 2.2.0's finnish.sbl.
use crate::stem::env::{Env, Kept};
mod tables;
use tables::*;

struct Context {
    b_ending_removed: bool,
    s_x: Kept,
    i_p2: i32,
    i_p1: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    'golab0: loop {
        let v_1 = env.cursor;
        if env.in_grouping(G_V1, 97, 246) {
            env.cursor = v_1;
            break 'golab0;
        }
        env.cursor = v_1;
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab2: loop {
        if env.out_grouping(G_V1, 97, 246) {
            break 'golab2;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    context.i_p1 = env.cursor;
    'golab4: loop {
        let v_3 = env.cursor;
        if env.in_grouping(G_V1, 97, 246) {
            env.cursor = v_3;
            break 'golab4;
        }
        env.cursor = v_3;
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'golab6: loop {
        if env.out_grouping(G_V1, 97, 246) {
            break 'golab6;
        }
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    context.i_p2 = env.cursor;
    true
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_particle_etc(env: &mut Env, context: &mut Context) -> bool {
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
        1 => {
            if !env.in_grouping_b(G_PARTICLE_END, 97, 246) {
                return false;
            }
        }
        _ => {
            if !r_r2(env, context) {
                return false;
            }
        }
    }
    env.slice_del();
    true
}

fn r_possessive(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    match among_var {
        1 => {
            let v_3 = env.limit - env.cursor;
            if env.eq_s_b("k") {
                return false;
            }
            env.cursor = env.limit - v_3;
            env.slice_del();
        }
        2 => {
            env.slice_del();
            env.ket = env.cursor;
            if !env.eq_s_b("kse") {
                return false;
            }
            env.bra = env.cursor;
            env.slice_from("ksi");
        }
        3 => env.slice_del(),
        4 => {
            if env.find_among_b(&A_1, context) == 0 {
                return false;
            }
            env.slice_del();
        }
        5 => {
            if env.find_among_b(&A_2, context) == 0 {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if env.find_among_b(&A_3, context) == 0 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_long(env: &mut Env, context: &mut Context) -> bool {
    env.find_among_b(&A_5, context) != 0
}

fn r_vi(env: &mut Env, context: &mut Context) -> bool {
    if !env.eq_s_b("i") {
        return false;
    }
    env.in_grouping_b(G_V2, 97, 246)
}

fn r_case_ending(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_6, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    match among_var {
        1 => {
            if !env.eq_s_b("a") {
                return false;
            }
        }
        2 => {
            if !env.eq_s_b("e") {
                return false;
            }
        }
        3 => {
            if !env.eq_s_b("i") {
                return false;
            }
        }
        4 => {
            if !env.eq_s_b("o") {
                return false;
            }
        }
        5 => {
            if !env.eq_s_b("ä") {
                return false;
            }
        }
        6 => {
            if !env.eq_s_b("ö") {
                return false;
            }
        }
        7 => {
            let v_3 = env.limit - env.cursor;
            'lab0: {
                let v_4 = env.limit - env.cursor;
                'lab1: {
                    let v_5 = env.limit - env.cursor;
                    if r_long(env, context) {
                        break 'lab1;
                    }
                    env.cursor = env.limit - v_5;
                    if !env.eq_s_b("ie") {
                        env.cursor = env.limit - v_3;
                        break 'lab0;
                    }
                }
                env.cursor = env.limit - v_4;
                if env.cursor <= env.limit_backward {
                    env.cursor = env.limit - v_3;
                    break 'lab0;
                }
                env.previous_char();
                env.bra = env.cursor;
            }
        }
        8 => {
            if !env.in_grouping_b(G_V1, 97, 246) {
                return false;
            }
            if !env.in_grouping_b(G_C, 98, 122) {
                return false;
            }
        }
        _ => {}
    }
    env.slice_del();
    context.b_ending_removed = true;
    true
}

fn r_other_endings(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p2 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p2;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_7, context);
    if among_var == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    if among_var == 1 {
        let v_3 = env.limit - env.cursor;
        if env.eq_s_b("po") {
            return false;
        }
        env.cursor = env.limit - v_3;
    }
    env.slice_del();
    true
}

fn r_i_plural(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if env.find_among_b(&A_8, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    env.slice_del();
    true
}

fn r_t_plural(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if !env.eq_s_b("t") {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    let v_3 = env.limit - env.cursor;
    if !env.in_grouping_b(G_V1, 97, 246) {
        env.limit_backward = v_2;
        return false;
    }
    env.cursor = env.limit - v_3;
    env.slice_del();
    env.limit_backward = v_2;
    if env.cursor < context.i_p2 {
        return false;
    }
    let v_5 = env.limit_backward;
    env.limit_backward = context.i_p2;
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_9, context);
    if among_var == 0 {
        env.limit_backward = v_5;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_5;
    if among_var == 1 {
        let v_6 = env.limit - env.cursor;
        if env.eq_s_b("po") {
            return false;
        }
        env.cursor = env.limit - v_6;
    }
    env.slice_del();
    true
}

fn r_tidy(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    let v_3 = env.limit - env.cursor;
    'lab0: {
        let v_4 = env.limit - env.cursor;
        if !r_long(env, context) {
            break 'lab0;
        }
        env.cursor = env.limit - v_4;
        env.ket = env.cursor;
        if env.cursor <= env.limit_backward {
            break 'lab0;
        }
        env.previous_char();
        env.bra = env.cursor;
        env.slice_del();
    }
    env.cursor = env.limit - v_3;
    let v_5 = env.limit - env.cursor;
    'lab1: {
        env.ket = env.cursor;
        if !env.in_grouping_b(G_AEI, 97, 228) {
            break 'lab1;
        }
        env.bra = env.cursor;
        if !env.in_grouping_b(G_C, 98, 122) {
            break 'lab1;
        }
        env.slice_del();
    }
    env.cursor = env.limit - v_5;
    let v_6 = env.limit - env.cursor;
    'lab2: {
        env.ket = env.cursor;
        if !env.eq_s_b("j") {
            break 'lab2;
        }
        env.bra = env.cursor;
        'lab3: {
            let v_7 = env.limit - env.cursor;
            if env.eq_s_b("o") {
                break 'lab3;
            }
            env.cursor = env.limit - v_7;
            if !env.eq_s_b("u") {
                break 'lab2;
            }
        }
        env.slice_del();
    }
    env.cursor = env.limit - v_6;
    let v_8 = env.limit - env.cursor;
    'lab5: {
        env.ket = env.cursor;
        if !env.eq_s_b("o") {
            break 'lab5;
        }
        env.bra = env.cursor;
        if !env.eq_s_b("j") {
            break 'lab5;
        }
        env.slice_del();
    }
    env.cursor = env.limit - v_8;
    env.limit_backward = v_2;
    'golab6: loop {
        let v_9 = env.limit - env.cursor;
        if env.out_grouping_b(G_V1, 97, 246) {
            env.cursor = env.limit - v_9;
            break 'golab6;
        }
        env.cursor = env.limit - v_9;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
    }
    env.ket = env.cursor;
    if !env.in_grouping_b(G_C, 98, 122) {
        return false;
    }
    env.bra = env.cursor;
    context.s_x = env.slice_to();
    if context.s_x.is_empty() {
        return false;
    }
    if !env.eq_s_b(context.s_x) {
        return false;
    }
    env.slice_del();
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_ending_removed: false,
        s_x: Kept::default(),
        i_p2: 0,
        i_p1: 0,
    };
    let v_1 = env.cursor;
    r_mark_regions(env, context);
    env.cursor = v_1;
    context.b_ending_removed = false;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_2 = env.limit - env.cursor;
    r_particle_etc(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    r_possessive(env, context);
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    r_case_ending(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    r_other_endings(env, context);
    env.cursor = env.limit - v_5;
    'lab0: {
        if context.b_ending_removed {
            let v_7 = env.limit - env.cursor;
            r_i_plural(env, context);
            env.cursor = env.limit - v_7;
            break 'lab0;
        }
        let v_8 = env.limit - env.cursor;
        r_t_plural(env, context);
        env.cursor = env.limit - v_8;
    }
    let v_9 = env.limit - env.cursor;
    r_tidy(env, context);
    env.cursor = env.limit - v_9;
    env.cursor = env.limit_backward;
    true
}
