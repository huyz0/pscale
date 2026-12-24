// Written by scripts/snowball.py from Snowball 2.2.0's yiddish.sbl.
use crate::stem::env::Env;
mod first;
mod tables;
use first::*;
use tables::*;

struct Context {
    i_x: i32,
    i_p1: i32,
}

fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_4, context);
        if among_var == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        match among_var {
            1 => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_del();
            }
            2 => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_from("\u{05D9}\u{05E2}");
            }
            3 => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_del();
                env.ket = env.cursor;
                let among_var = env.find_among_b(&A_3, context);
                if among_var == 0 {
                    break 'lab0;
                }
                env.bra = env.cursor;
                match among_var {
                    1 => env.slice_from("\u{05D2}\u{05F2}"),
                    2 => env.slice_from("\u{05E0}\u{05E2}\u{05DE}"),
                    3 => env.slice_from("\u{05DE}\u{05F2}\u{05D3}"),
                    4 => env.slice_from("\u{05D1}\u{05F2}\u{05D8}"),
                    5 => env.slice_from("\u{05D1}\u{05F2}\u{05E1}"),
                    6 => env.slice_from("\u{05F0}\u{05F2}\u{05D6}"),
                    7 => env.slice_from("\u{05D8}\u{05E8}\u{05F2}\u{05D1}"),
                    8 => env.slice_from("\u{05DC}\u{05F2}\u{05D8}"),
                    9 => env.slice_from("\u{05E7}\u{05DC}\u{05F2}\u{05D1}"),
                    10 => env.slice_from("\u{05E8}\u{05F2}\u{05D1}"),
                    11 => env.slice_from("\u{05E8}\u{05F2}\u{05E1}"),
                    12 => env.slice_from("\u{05E9}\u{05F0}\u{05F2}\u{05D2}"),
                    13 => env.slice_from("\u{05E9}\u{05DE}\u{05F2}\u{05E1}"),
                    14 => env.slice_from("\u{05E9}\u{05E0}\u{05F2}\u{05D3}"),
                    15 => env.slice_from("\u{05E9}\u{05E8}\u{05F2}\u{05D1}"),
                    16 => env.slice_from("\u{05D1}\u{05D9}\u{05E0}\u{05D3}"),
                    17 => env.slice_from("\u{05F0}\u{05D9}\u{05D8}\u{05E9}"),
                    18 => env.slice_from("\u{05D6}\u{05D9}\u{05E0}\u{05D2}"),
                    19 => env.slice_from("\u{05D8}\u{05E8}\u{05D9}\u{05E0}\u{05E7}"),
                    20 => env.slice_from("\u{05E6}\u{05F0}\u{05D9}\u{05E0}\u{05D2}"),
                    21 => env.slice_from("\u{05E9}\u{05DC}\u{05D9}\u{05E0}\u{05D2}"),
                    22 => env.slice_from("\u{05D1}\u{05F2}\u{05D2}"),
                    23 => env.slice_from("\u{05D4}\u{05F2}\u{05D1}"),
                    24 => env.slice_from("\u{05E4}\u{05D0}\u{05E8}\u{05DC}\u{05D9}\u{05E8}"),
                    25 => env.slice_from("\u{05E9}\u{05D8}\u{05F2}"),
                    _ => env.slice_from("\u{05E9}\u{05F0}\u{05E2}\u{05E8}"),
                }
            }
            4 => {
                'lab1: {
                    let v_2 = env.limit - env.cursor;
                    if r_r1(env, context) {
                        env.slice_del();
                        break 'lab1;
                    }
                    env.cursor = env.limit - v_2;
                    env.slice_from("\u{05D8}");
                }
                env.ket = env.cursor;
                if !env.eq_s_b("\u{05D1}\u{05E8}\u{05D0}\u{05DB}") {
                    break 'lab0;
                }
                let v_3 = env.limit - env.cursor;
                'lab3: {
                    if !env.eq_s_b("\u{05D2}\u{05E2}") {
                        env.cursor = env.limit - v_3;
                        break 'lab3;
                    }
                }
                env.bra = env.cursor;
                env.slice_from("\u{05D1}\u{05E8}\u{05E2}\u{05E0}\u{05D2}");
            }
            5 => env.slice_from("\u{05D2}\u{05F2}"),
            6 => env.slice_from("\u{05E0}\u{05E2}\u{05DE}"),
            7 => env.slice_from("\u{05E9}\u{05E8}\u{05F2}\u{05D1}"),
            8 => env.slice_from("\u{05DE}\u{05F2}\u{05D3}"),
            9 => env.slice_from("\u{05D1}\u{05F2}\u{05D8}"),
            10 => env.slice_from("\u{05D1}\u{05F2}\u{05E1}"),
            11 => env.slice_from("\u{05F0}\u{05F2}\u{05D6}"),
            12 => env.slice_from("\u{05D8}\u{05E8}\u{05F2}\u{05D1}"),
            13 => env.slice_from("\u{05DC}\u{05F2}\u{05D8}"),
            14 => env.slice_from("\u{05E7}\u{05DC}\u{05F2}\u{05D1}"),
            15 => env.slice_from("\u{05E8}\u{05F2}\u{05D1}"),
            16 => env.slice_from("\u{05E8}\u{05F2}\u{05E1}"),
            17 => env.slice_from("\u{05E9}\u{05F0}\u{05F2}\u{05D2}"),
            18 => env.slice_from("\u{05E9}\u{05DE}\u{05F2}\u{05E1}"),
            19 => env.slice_from("\u{05E9}\u{05E0}\u{05F2}\u{05D3}"),
            20 => env.slice_from("\u{05D1}\u{05D9}\u{05E0}\u{05D3}"),
            21 => env.slice_from("\u{05F0}\u{05D9}\u{05D8}\u{05E9}"),
            22 => env.slice_from("\u{05D6}\u{05D9}\u{05E0}\u{05D2}"),
            23 => env.slice_from("\u{05D8}\u{05E8}\u{05D9}\u{05E0}\u{05E7}"),
            24 => env.slice_from("\u{05E6}\u{05F0}\u{05D9}\u{05E0}\u{05D2}"),
            25 => env.slice_from("\u{05E9}\u{05DC}\u{05D9}\u{05E0}\u{05D2}"),
            26 => env.slice_from("\u{05D1}\u{05F2}\u{05D2}"),
            27 => env.slice_from("\u{05D4}\u{05F2}\u{05D1}"),
            28 => env.slice_from("\u{05E4}\u{05D0}\u{05E8}\u{05DC}\u{05D9}\u{05E8}"),
            29 => env.slice_from("\u{05E9}\u{05D8}\u{05F2}"),
            30 => env.slice_from("\u{05E9}\u{05F0}\u{05E2}\u{05E8}"),
            31 => env.slice_from("\u{05D1}\u{05E8}\u{05E2}\u{05E0}\u{05D2}"),
            32 => {
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_from("\u{05D4}");
            }
            33 => 'lab4: {
                let v_4 = env.limit - env.cursor;
                'lab5: {
                    'lab6: {
                        let v_5 = env.limit - env.cursor;
                        if env.eq_s_b("\u{05D2}") {
                            break 'lab6;
                        }
                        env.cursor = env.limit - v_5;
                        if !env.eq_s_b("\u{05E9}") {
                            break 'lab5;
                        }
                    }
                    let v_6 = env.limit - env.cursor;
                    'lab8: {
                        if !r_r1plus3(env, context) {
                            env.cursor = env.limit - v_6;
                            break 'lab8;
                        }
                        env.slice_from("\u{05D9}\u{05E1}");
                    }
                    break 'lab4;
                }
                env.cursor = env.limit - v_4;
                if !r_r1(env, context) {
                    break 'lab0;
                }
                env.slice_del();
            }
            _ => {}
        }
    }
    env.cursor = env.limit - v_1;
    let v_7 = env.limit - env.cursor;
    'lab9: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_5, context);
        if among_var == 0 {
            break 'lab9;
        }
        env.bra = env.cursor;
        match among_var {
            1 => {
                if !r_r1(env, context) {
                    break 'lab9;
                }
                env.slice_del();
            }
            _ => {
                if !r_r1(env, context) {
                    break 'lab9;
                }
                if !env.in_grouping_b(G_CONSONANT, 1489, 1520) {
                    break 'lab9;
                }
                env.slice_del();
            }
        }
    }
    env.cursor = env.limit - v_7;
    let v_8 = env.limit - env.cursor;
    'lab10: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_6, context);
        if among_var == 0 {
            break 'lab10;
        }
        env.bra = env.cursor;
        if among_var == 1 {
            if !r_r1(env, context) {
                break 'lab10;
            }
            env.slice_del();
        }
    }
    env.cursor = env.limit - v_8;
    let v_9 = env.limit - env.cursor;
    'replab12: while !env.lost {
        let v_10 = env.limit - env.cursor;
        'lab13: {
            'golab14: while !env.lost {
                let v_11 = env.limit - env.cursor;
                'lab15: {
                    env.ket = env.cursor;
                    'lab16: {
                        let v_12 = env.limit - env.cursor;
                        if env.eq_s_b("GE") {
                            break 'lab16;
                        }
                        env.cursor = env.limit - v_12;
                        if !env.eq_s_b("TSU") {
                            break 'lab15;
                        }
                    }
                    env.bra = env.cursor;
                    env.slice_del();
                    env.cursor = env.limit - v_11;
                    break 'golab14;
                }
                env.cursor = env.limit - v_11;
                if env.cursor <= env.limit_backward {
                    break 'lab13;
                }
                env.previous_char();
            }
            continue 'replab12;
        }
        env.cursor = env.limit - v_10;
        break 'replab12;
    }
    env.cursor = env.limit - v_9;
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_x: 0, i_p1: 0 };
    r_prelude(env, context);
    let v_2 = env.cursor;
    r_mark_regions(env, context);
    env.cursor = v_2;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    r_standard_suffix(env, context);
    env.cursor = env.limit_backward;
    true
}
