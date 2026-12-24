// Written by scripts/snowball.py from Snowball 2.2.0's english.sbl.
use crate::stem::env::Env;
mod first;
mod tables;
use first::*;
use tables::*;

struct Context {
    b_y_found: bool,
    i_p2: i32,
    i_p1: i32,
}

fn r_postlude(env: &mut Env, context: &mut Context) -> bool {
    if !context.b_y_found {
        return false;
    }
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            'golab2: loop {
                let v_2 = env.cursor;
                'lab3: {
                    env.bra = env.cursor;
                    if !env.eq_s("Y") {
                        break 'lab3;
                    }
                    env.ket = env.cursor;
                    env.cursor = v_2;
                    break 'golab2;
                }
                env.cursor = v_2;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            env.slice_from("y");
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_y_found: false,
        i_p2: 0,
        i_p1: 0,
    };
    'lab0: {
        let v_1 = env.cursor;
        if r_exception1(env, context) {
            break 'lab0;
        }
        env.cursor = v_1;
        'lab2: {
            let v_2 = env.cursor;
            if env.hop(3) {
                break 'lab2;
            }
            env.cursor = v_2;
            break 'lab0;
        }
        env.cursor = v_1;
        r_prelude(env, context);
        r_mark_regions(env, context);
        env.limit_backward = env.cursor;
        env.cursor = env.limit;
        let v_5 = env.limit - env.cursor;
        r_step_1a(env, context);
        env.cursor = env.limit - v_5;
        'lab4: {
            let v_6 = env.limit - env.cursor;
            if r_exception2(env, context) {
                break 'lab4;
            }
            env.cursor = env.limit - v_6;
            let v_7 = env.limit - env.cursor;
            r_step_1b(env, context);
            env.cursor = env.limit - v_7;
            let v_8 = env.limit - env.cursor;
            r_step_1c(env, context);
            env.cursor = env.limit - v_8;
            let v_9 = env.limit - env.cursor;
            r_step_2(env, context);
            env.cursor = env.limit - v_9;
            let v_10 = env.limit - env.cursor;
            r_step_3(env, context);
            env.cursor = env.limit - v_10;
            let v_11 = env.limit - env.cursor;
            r_step_4(env, context);
            env.cursor = env.limit - v_11;
            let v_12 = env.limit - env.cursor;
            r_step_5(env, context);
            env.cursor = env.limit - v_12;
        }
        env.cursor = env.limit_backward;
        let v_13 = env.cursor;
        r_postlude(env, context);
        env.cursor = v_13;
    }
    true
}
