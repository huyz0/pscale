// Written by scripts/snowball.py from Snowball 2.2.0's nepali.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("\u{0915}\u{0940}", -1, 2), w("\u{0932}\u{093E}\u{0907}", -1, 1), w("\u{0932}\u{0947}", -1, 1),
    w("\u{0932}\u{093E}\u{0908}", -1, 1), w("\u{0915}\u{0948}", -1, 2), w("\u{0938}\u{0901}\u{0917}\u{0948}", -1, 1),
    w("\u{092E}\u{0948}", -1, 1), w("\u{0915}\u{094B}", -1, 2), w("\u{0938}\u{0901}\u{0917}", -1, 1),
    w("\u{0938}\u{0902}\u{0917}", -1, 1), w("\u{092E}\u{093E}\u{0930}\u{094D}\u{092B}\u{0924}", -1, 1),
    w("\u{0930}\u{0924}", -1, 1), w("\u{0915}\u{093E}", -1, 2), w("\u{092E}\u{093E}", -1, 1),
    w("\u{0926}\u{094D}\u{0935}\u{093E}\u{0930}\u{093E}", -1, 1), w("\u{0915}\u{093F}", -1, 2),
    w("\u{092A}\u{091B}\u{093F}", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("\u{0901}", -1, -1), w("\u{0902}", -1, -1), w("\u{0948}", -1, -1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("\u{0901}", -1, 1), w("\u{0902}", -1, 1), w("\u{0948}", -1, 2),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("\u{0947}\u{0915}\u{0940}", -1, 1), w("\u{090F}\u{0915}\u{0940}", -1, 1),
    w("\u{0907}\u{090F}\u{0915}\u{0940}", 1, 1), w("\u{093F}\u{090F}\u{0915}\u{0940}", 1, 1),
    w("\u{0926}\u{0947}\u{0916}\u{0940}", -1, 1), w("\u{0925}\u{0940}", -1, 1), w("\u{0926}\u{0940}", -1, 1),
    w("\u{091B}\u{0941}", -1, 1), w("\u{0947}\u{091B}\u{0941}", 7, 1), w("\u{0928}\u{0947}\u{091B}\u{0941}", 8, 1),
    w("\u{090F}\u{091B}\u{0941}", 7, 1), w("\u{0928}\u{0941}", -1, 1), w("\u{0939}\u{0930}\u{0941}", -1, 1),
    w("\u{0939}\u{0930}\u{0942}", -1, 1), w("\u{091B}\u{0947}", -1, 1), w("\u{0925}\u{0947}", -1, 1),
    w("\u{0928}\u{0947}", -1, 1), w("\u{0947}\u{0915}\u{0948}", -1, 1), w("\u{0928}\u{0947}\u{0915}\u{0948}", 17, 1),
    w("\u{090F}\u{0915}\u{0948}", -1, 1), w("\u{0926}\u{0948}", -1, 1), w("\u{0907}\u{0926}\u{0948}", 20, 1),
    w("\u{093F}\u{0926}\u{0948}", 20, 1), w("\u{0947}\u{0915}\u{094B}", -1, 1),
    w("\u{0928}\u{0947}\u{0915}\u{094B}", 23, 1), w("\u{090F}\u{0915}\u{094B}", -1, 1),
    w("\u{0907}\u{090F}\u{0915}\u{094B}", 25, 1), w("\u{093F}\u{090F}\u{0915}\u{094B}", 25, 1),
    w("\u{0926}\u{094B}", -1, 1), w("\u{0907}\u{0926}\u{094B}", 28, 1), w("\u{093F}\u{0926}\u{094B}", 28, 1),
    w("\u{092F}\u{094B}", -1, 1), w("\u{0907}\u{092F}\u{094B}", 31, 1), w("\u{0925}\u{094D}\u{092F}\u{094B}", 31, 1),
    w("\u{092D}\u{092F}\u{094B}", 31, 1), w("\u{093F}\u{092F}\u{094B}", 31, 1),
    w("\u{0925}\u{093F}\u{092F}\u{094B}", 35, 1), w("\u{0926}\u{093F}\u{092F}\u{094B}", 35, 1),
    w("\u{091B}\u{094C}", -1, 1), w("\u{0907}\u{091B}\u{094C}", 38, 1), w("\u{0947}\u{091B}\u{094C}", 38, 1),
    w("\u{0928}\u{0947}\u{091B}\u{094C}", 40, 1), w("\u{090F}\u{091B}\u{094C}", 38, 1),
    w("\u{093F}\u{091B}\u{094C}", 38, 1), w("\u{092F}\u{094C}", -1, 1), w("\u{091B}\u{094D}\u{092F}\u{094C}", 44, 1),
    w("\u{0925}\u{094D}\u{092F}\u{094C}", 44, 1), w("\u{0925}\u{093F}\u{092F}\u{094C}", 44, 1),
    w("\u{091B}\u{0928}\u{094D}", -1, 1), w("\u{0907}\u{091B}\u{0928}\u{094D}", 48, 1),
    w("\u{0947}\u{091B}\u{0928}\u{094D}", 48, 1), w("\u{0928}\u{0947}\u{091B}\u{0928}\u{094D}", 50, 1),
    w("\u{090F}\u{091B}\u{0928}\u{094D}", 48, 1), w("\u{093F}\u{091B}\u{0928}\u{094D}", 48, 1),
    w("\u{0932}\u{093E}\u{0928}\u{094D}", -1, 1), w("\u{091B}\u{093F}\u{0928}\u{094D}", -1, 1),
    w("\u{0925}\u{093F}\u{0928}\u{094D}", -1, 1), w("\u{092A}\u{0930}\u{094D}", -1, 1),
    w("\u{0907}\u{0938}\u{094D}", -1, 1), w("\u{0925}\u{093F}\u{0907}\u{0938}\u{094D}", 58, 1),
    w("\u{091B}\u{0947}\u{0938}\u{094D}", -1, 1), w("\u{0939}\u{094B}\u{0938}\u{094D}", -1, 1),
    w("\u{091B}\u{0938}\u{094D}", -1, 1), w("\u{0907}\u{091B}\u{0938}\u{094D}", 62, 1),
    w("\u{0947}\u{091B}\u{0938}\u{094D}", 62, 1), w("\u{0928}\u{0947}\u{091B}\u{0938}\u{094D}", 64, 1),
    w("\u{090F}\u{091B}\u{0938}\u{094D}", 62, 1), w("\u{093F}\u{091B}\u{0938}\u{094D}", 62, 1),
    w("\u{093F}\u{0938}\u{094D}", -1, 1), w("\u{0925}\u{093F}\u{0938}\u{094D}", 68, 1),
    w("\u{0925}\u{093F}\u{090F}", -1, 1), w("\u{091B}", -1, 1), w("\u{0907}\u{091B}", 71, 1),
    w("\u{0947}\u{091B}", 71, 1), w("\u{0928}\u{0947}\u{091B}", 73, 1),
    w("\u{0939}\u{0941}\u{0928}\u{0947}\u{091B}", 74, 1), w("\u{0939}\u{0941}\u{0928}\u{094D}\u{091B}", 71, 1),
    w("\u{0907}\u{0928}\u{094D}\u{091B}", 71, 1), w("\u{093F}\u{0928}\u{094D}\u{091B}", 71, 1),
    w("\u{090F}\u{091B}", 71, 1), w("\u{093F}\u{091B}", 71, 1), w("\u{0947}\u{0915}\u{093E}", -1, 1),
    w("\u{0928}\u{0947}\u{0915}\u{093E}", 81, 1), w("\u{090F}\u{0915}\u{093E}", -1, 1),
    w("\u{0907}\u{090F}\u{0915}\u{093E}", 83, 1), w("\u{093F}\u{090F}\u{0915}\u{093E}", 83, 1),
    w("\u{0926}\u{093E}", -1, 1), w("\u{0907}\u{0926}\u{093E}", 86, 1), w("\u{093F}\u{0926}\u{093E}", 86, 1),
    w("\u{0926}\u{0947}\u{0916}\u{093F}", -1, 1), w("\u{092E}\u{093E}\u{0925}\u{093F}", -1, 1),
]);

struct Context {}

fn r_remove_category_1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_0, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_del(),
        _ => 'lab0: {
            let v_1 = env.limit - env.cursor;
            'lab1: {
                'lab2: {
                    let v_2 = env.limit - env.cursor;
                    if env.eq_s_b("\u{090F}") {
                        break 'lab2;
                    }
                    env.cursor = env.limit - v_2;
                    if !env.eq_s_b("\u{0947}") {
                        break 'lab1;
                    }
                }
                break 'lab0;
            }
            env.cursor = env.limit - v_1;
            env.slice_del();
        }
    }
    true
}

fn r_check_category_2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    true
}

fn r_remove_category_2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            'lab0: {
                let v_1 = env.limit - env.cursor;
                if env.eq_s_b("\u{092F}\u{094C}") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if env.eq_s_b("\u{091B}\u{094C}") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if env.eq_s_b("\u{0928}\u{094C}") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !env.eq_s_b("\u{0925}\u{0947}") {
                    return false;
                }
            }
            env.slice_del();
        }
        _ => {
            if !env.eq_s_b("\u{0924}\u{094D}\u{0930}") {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_remove_category_3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {};
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_1 = env.limit - env.cursor;
    r_remove_category_1(env, context);
    env.cursor = env.limit - v_1;
    let v_2 = env.limit - env.cursor;
    'replab1: while !env.lost {
        let v_3 = env.limit - env.cursor;
        'lab2: {
            let v_4 = env.limit - env.cursor;
            'lab3: {
                let v_5 = env.limit - env.cursor;
                if !r_check_category_2(env, context) {
                    break 'lab3;
                }
                env.cursor = env.limit - v_5;
                if !r_remove_category_2(env, context) {
                    break 'lab3;
                }
            }
            env.cursor = env.limit - v_4;
            if !r_remove_category_3(env, context) {
                break 'lab2;
            }
            continue 'replab1;
        }
        env.cursor = env.limit - v_3;
        break 'replab1;
    }
    env.cursor = env.limit - v_2;
    env.cursor = env.limit_backward;
    true
}
