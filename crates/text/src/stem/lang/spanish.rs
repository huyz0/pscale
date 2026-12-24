// Written by scripts/snowball.py from Snowball 2.2.0's spanish.sbl.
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

fn r_residual_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_9, context);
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
        }
        _ => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
            let v_1 = env.limit - env.cursor;
            'lab0: {
                env.ket = env.cursor;
                if !env.eq_s_b("u") {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.bra = env.cursor;
                let v_2 = env.limit - env.cursor;
                if !env.eq_s_b("g") {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.cursor = env.limit - v_2;
                if !r_rv(env, context) {
                    env.cursor = env.limit - v_1;
                    break 'lab0;
                }
                env.slice_del();
            }
        }
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_p2: 0,
        i_p1: 0,
        i_pv: 0,
    };
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_2 = env.limit - env.cursor;
    r_attached_pronoun(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_4 = env.limit - env.cursor;
            if r_standard_suffix(env, context) {
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            if r_y_verb_suffix(env, context) {
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            if !r_verb_suffix(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_3;
    let v_5 = env.limit - env.cursor;
    r_residual_suffix(env, context);
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    let v_6 = env.cursor;
    r_postlude(env, context);
    env.cursor = v_6;
    true
}
