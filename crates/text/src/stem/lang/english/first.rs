// Written by scripts/snowball.py from Snowball 2.2.0's english.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    context.b_y_found = false;
    let v_1 = env.cursor;
    'lab0: {
        env.bra = env.cursor;
        if !env.eq_s("'") {
            break 'lab0;
        }
        env.ket = env.cursor;
        env.slice_del();
    }
    env.cursor = v_1;
    let v_2 = env.cursor;
    'lab1: {
        env.bra = env.cursor;
        if !env.eq_s("y") {
            break 'lab1;
        }
        env.ket = env.cursor;
        env.slice_from("Y");
        context.b_y_found = true;
    }
    env.cursor = v_2;
    let v_3 = env.cursor;
    'replab3: while !env.lost {
        let v_4 = env.cursor;
        'lab4: {
            'golab5: loop {
                let v_5 = env.cursor;
                'lab6: {
                    if !env.in_grouping(G_V, 97, 121) {
                        break 'lab6;
                    }
                    env.bra = env.cursor;
                    if !env.eq_s("y") {
                        break 'lab6;
                    }
                    env.ket = env.cursor;
                    env.cursor = v_5;
                    break 'golab5;
                }
                env.cursor = v_5;
                if env.cursor >= env.limit {
                    break 'lab4;
                }
                env.next_char();
            }
            env.slice_from("Y");
            context.b_y_found = true;
            continue 'replab3;
        }
        env.cursor = v_4;
        break 'replab3;
    }
    env.cursor = v_3;
    true
}

pub(super) fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.cursor;
            if env.find_among(&A_0, context) != 0 {
                break 'lab1;
            }
            env.cursor = v_2;
            'golab3: loop {
                if env.in_grouping(G_V, 97, 121) {
                    break 'golab3;
                }
                if env.cursor >= env.limit {
                    break 'lab0;
                }
                env.next_char();
            }
            'golab5: loop {
                if env.out_grouping(G_V, 97, 121) {
                    break 'golab5;
                }
                if env.cursor >= env.limit {
                    break 'lab0;
                }
                env.next_char();
            }
        }
        context.i_p1 = env.cursor;
        'golab7: loop {
            if env.in_grouping(G_V, 97, 121) {
                break 'golab7;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab9: loop {
            if env.out_grouping(G_V, 97, 121) {
                break 'golab9;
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

pub(super) fn r_shortv(env: &mut Env, context: &mut Context) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        if env.out_grouping_b(G_V_WXY, 89, 121)
            && env.in_grouping_b(G_V, 97, 121)
            && env.out_grouping_b(G_V, 97, 121)
        {
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if !env.out_grouping_b(G_V, 97, 121) {
            return false;
        }
        if !env.in_grouping_b(G_V, 97, 121) {
            return false;
        }
        if env.cursor > env.limit_backward {
            return false;
        }
    }
    true
}

pub(super) fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

pub(super) fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

pub(super) fn r_step_1a(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if env.find_among_b(&A_1, context) == 0 {
            env.cursor = env.limit - v_1;
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_del();
    }
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("ss"),
        2 => 'lab1: {
            let v_2 = env.limit - env.cursor;
            if env.hop_back(2) {
                env.slice_from("i");
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            env.slice_from("ie");
        }
        3 => {
            if env.cursor <= env.limit_backward {
                return false;
            }
            env.previous_char();
            'golab3: loop {
                if env.in_grouping_b(G_V, 97, 121) {
                    break 'golab3;
                }
                if env.cursor <= env.limit_backward {
                    return false;
                }
                env.previous_char();
            }
            env.slice_del();
        }
        _ => {}
    }
    true
}

pub(super) fn r_step_1b(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_from("ee");
        }
        _ => {
            let v_1 = env.limit - env.cursor;
            'golab0: loop {
                if env.in_grouping_b(G_V, 97, 121) {
                    break 'golab0;
                }
                if env.cursor <= env.limit_backward {
                    return false;
                }
                env.previous_char();
            }
            env.cursor = env.limit - v_1;
            env.slice_del();
            let v_3 = env.limit - env.cursor;
            let among_var = env.find_among_b(&A_3, context);
            if among_var == 0 {
                return false;
            }
            env.cursor = env.limit - v_3;
            match among_var {
                1 => {
                    let c = env.cursor;
                    let (bra, ket) = (env.cursor, env.cursor);
                    env.insert(bra, ket, "e");
                    env.cursor = c;
                }
                2 => {
                    env.ket = env.cursor;
                    if env.cursor <= env.limit_backward {
                        return false;
                    }
                    env.previous_char();
                    env.bra = env.cursor;
                    env.slice_del();
                }
                _ => {
                    if env.cursor != context.i_p1 {
                        return false;
                    }
                    let v_4 = env.limit - env.cursor;
                    if !r_shortv(env, context) {
                        return false;
                    }
                    env.cursor = env.limit - v_4;
                    let c = env.cursor;
                    let (bra, ket) = (env.cursor, env.cursor);
                    env.insert(bra, ket, "e");
                    env.cursor = c;
                }
            }
        }
    }
    true
}

pub(super) fn r_step_1c(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        if env.eq_s_b("y") {
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if !env.eq_s_b("Y") {
            return false;
        }
    }
    env.bra = env.cursor;
    if !env.out_grouping_b(G_V, 97, 121) {
        return false;
    }
    if env.cursor <= env.limit_backward {
        return false;
    }
    env.slice_from("i");
    true
}

pub(super) fn r_step_2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_5, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("tion"),
        2 => env.slice_from("ence"),
        3 => env.slice_from("ance"),
        4 => env.slice_from("able"),
        5 => env.slice_from("ent"),
        6 => env.slice_from("ize"),
        7 => env.slice_from("ate"),
        8 => env.slice_from("al"),
        9 => env.slice_from("ful"),
        10 => env.slice_from("ous"),
        11 => env.slice_from("ive"),
        12 => env.slice_from("ble"),
        13 => {
            if !env.eq_s_b("l") {
                return false;
            }
            env.slice_from("og");
        }
        14 => env.slice_from("less"),
        _ => {
            if !env.in_grouping_b(G_VALID_LI, 99, 116) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_step_3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_6, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("tion"),
        2 => env.slice_from("ate"),
        3 => env.slice_from("al"),
        4 => env.slice_from("ic"),
        5 => env.slice_del(),
        _ => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_step_4(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_7, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r2(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        _ => {
            'lab0: {
                let v_1 = env.limit - env.cursor;
                if env.eq_s_b("s") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !env.eq_s_b("t") {
                    return false;
                }
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_step_5(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_8, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            'lab0: {
                let v_1 = env.limit - env.cursor;
                if r_r2(env, context) {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !r_r1(env, context) {
                    return false;
                }
                let v_2 = env.limit - env.cursor;
                if r_shortv(env, context) {
                    return false;
                }
                env.cursor = env.limit - v_2;
            }
            env.slice_del();
        }
        _ => {
            if !r_r2(env, context) {
                return false;
            }
            if !env.eq_s_b("l") {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_exception2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_9, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.cursor <= env.limit_backward
}

pub(super) fn r_exception1(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_10, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    if env.cursor < env.limit {
        return false;
    }
    match among_var {
        1 => env.slice_from("ski"),
        2 => env.slice_from("sky"),
        3 => env.slice_from("die"),
        4 => env.slice_from("lie"),
        5 => env.slice_from("tie"),
        6 => env.slice_from("idl"),
        7 => env.slice_from("gentl"),
        8 => env.slice_from("ugli"),
        9 => env.slice_from("earli"),
        10 => env.slice_from("onli"),
        11 => env.slice_from("singl"),
        _ => {}
    }
    true
}
