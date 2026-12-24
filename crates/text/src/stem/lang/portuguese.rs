// Written by scripts/snowball.py from Snowball 2.2.0's portuguese.sbl.
use crate::stem::env::Env;
mod first;
mod tables;
use first::*;
use tables::*;

struct Context {
    i_p2: i32,
    i_p1: i32,
    i_pv: i32,
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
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
    'lab0: {
        'lab1: {
            let v_4 = env.limit - env.cursor;
            'lab2: {
                let v_5 = env.limit - env.cursor;
                'lab3: {
                    let v_6 = env.limit - env.cursor;
                    if r_standard_suffix(env, context) {
                        break 'lab3;
                    }
                    env.cursor = env.limit - v_6;
                    if !r_verb_suffix(env, context) {
                        break 'lab2;
                    }
                }
                env.cursor = env.limit - v_5;
                let v_7 = env.limit - env.cursor;
                'lab5: {
                    env.ket = env.cursor;
                    if !env.eq_s_b("i") {
                        break 'lab5;
                    }
                    env.bra = env.cursor;
                    let v_8 = env.limit - env.cursor;
                    if !env.eq_s_b("c") {
                        break 'lab5;
                    }
                    env.cursor = env.limit - v_8;
                    if !r_rv(env, context) {
                        break 'lab5;
                    }
                    env.slice_del();
                }
                env.cursor = env.limit - v_7;
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            if !r_residual_suffix(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_3;
    let v_9 = env.limit - env.cursor;
    r_residual_form(env, context);
    env.cursor = env.limit - v_9;
    env.cursor = env.limit_backward;
    let v_10 = env.cursor;
    r_postlude(env, context);
    env.cursor = v_10;
    true
}
