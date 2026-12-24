// Written by scripts/snowball.py from Snowball 2.2.0's yiddish.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        'lab2: {
            'golab3: while !env.lost {
                let v_3 = env.cursor;
                'lab4: {
                    env.bra = env.cursor;
                    let among_var = env.find_among(&A_0, context);
                    if among_var == 0 {
                        break 'lab4;
                    }
                    env.ket = env.cursor;
                    match among_var {
                        1 => {
                            let v_4 = env.cursor;
                            if env.eq_s("\u{05BC}") {
                                break 'lab4;
                            }
                            env.cursor = v_4;
                            env.slice_from("\u{05F0}");
                        }
                        2 => {
                            let v_5 = env.cursor;
                            if env.eq_s("\u{05B4}") {
                                break 'lab4;
                            }
                            env.cursor = v_5;
                            env.slice_from("\u{05F1}");
                        }
                        3 => {
                            let v_6 = env.cursor;
                            if env.eq_s("\u{05B4}") {
                                break 'lab4;
                            }
                            env.cursor = v_6;
                            env.slice_from("\u{05F2}");
                        }
                        4 => env.slice_from("\u{05DB}"),
                        5 => env.slice_from("\u{05DE}"),
                        6 => env.slice_from("\u{05E0}"),
                        7 => env.slice_from("\u{05E4}"),
                        _ => env.slice_from("\u{05E6}"),
                    }
                    env.cursor = v_3;
                    break 'golab3;
                }
                env.cursor = v_3;
                if env.cursor >= env.limit {
                    break 'lab2;
                }
                env.next_char();
            }
            continue 'replab1;
        }
        env.cursor = v_2;
        break 'replab1;
    }
    env.cursor = v_1;
    let v_7 = env.cursor;
    'replab9: while !env.lost {
        let v_8 = env.cursor;
        'lab10: {
            'golab11: while !env.lost {
                let v_9 = env.cursor;
                'lab12: {
                    env.bra = env.cursor;
                    if !env.in_grouping(G_NIKED, 1456, 1474) {
                        break 'lab12;
                    }
                    env.ket = env.cursor;
                    env.slice_del();
                    env.cursor = v_9;
                    break 'golab11;
                }
                env.cursor = v_9;
                if env.cursor >= env.limit {
                    break 'lab10;
                }
                env.next_char();
            }
            continue 'replab9;
        }
        env.cursor = v_8;
        break 'replab9;
    }
    env.cursor = v_7;
    true
}

pub(super) fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        env.bra = env.cursor;
        if !env.eq_s("\u{05D2}\u{05E2}") {
            env.cursor = v_1;
            break 'lab0;
        }
        env.ket = env.cursor;
        let v_2 = env.cursor;
        'lab1: {
            'lab2: {
                let v_3 = env.cursor;
                if env.eq_s("\u{05DC}\u{05D8}") {
                    break 'lab2;
                }
                env.cursor = v_3;
                if !env.eq_s("\u{05D1}\u{05E0}") {
                    break 'lab1;
                }
            }
            env.cursor = v_1;
            break 'lab0;
        }
        env.cursor = v_2;
        env.slice_from("GE");
    }
    let v_4 = env.cursor;
    'lab4: {
        if env.find_among(&A_1, context) == 0 {
            env.cursor = v_4;
            break 'lab4;
        }
        'lab5: {
            let v_5 = env.cursor;
            'lab6: {
                let v_6 = env.cursor;
                'lab7: {
                    let v_7 = env.cursor;
                    if env.eq_s("\u{05E6}\u{05D5}\u{05D2}\u{05E0}") {
                        break 'lab7;
                    }
                    env.cursor = v_7;
                    if env.eq_s("\u{05E6}\u{05D5}\u{05E7}\u{05D8}") {
                        break 'lab7;
                    }
                    env.cursor = v_7;
                    if !env.eq_s("\u{05E6}\u{05D5}\u{05E7}\u{05E0}") {
                        break 'lab6;
                    }
                }
                if env.cursor < env.limit {
                    break 'lab6;
                }
                env.cursor = v_6;
                break 'lab5;
            }
            env.cursor = v_5;
            'lab10: {
                let v_8 = env.cursor;
                if !env.eq_s("\u{05D2}\u{05E2}\u{05D1}\u{05E0}") {
                    break 'lab10;
                }
                env.cursor = v_8;
                break 'lab5;
            }
            env.cursor = v_5;
            'lab11: {
                env.bra = env.cursor;
                if !env.eq_s("\u{05D2}\u{05E2}") {
                    break 'lab11;
                }
                env.ket = env.cursor;
                env.slice_from("GE");
                break 'lab5;
            }
            env.cursor = v_5;
            env.bra = env.cursor;
            if !env.eq_s("\u{05E6}\u{05D5}") {
                env.cursor = v_4;
                break 'lab4;
            }
            env.ket = env.cursor;
            env.slice_from("TSU");
        }
    }
    let v_9 = env.cursor;
    if !env.hop(3) {
        return false;
    }
    context.i_x = env.cursor;
    env.cursor = v_9;
    let v_10 = env.cursor;
    'lab12: {
        if env.find_among(&A_2, context) == 0 {
            env.cursor = v_10;
            break 'lab12;
        }
    }
    let v_11 = env.cursor;
    if env.in_grouping(G_CONSONANT, 1489, 1520)
        && env.in_grouping(G_CONSONANT, 1489, 1520)
        && env.in_grouping(G_CONSONANT, 1489, 1520)
    {
        context.i_p1 = env.cursor;
        return false;
    }
    env.cursor = v_11;
    'golab14: loop {
        let v_12 = env.cursor;
        if env.in_grouping(G_VOWEL, 1488, 1522) {
            env.cursor = v_12;
            break 'golab14;
        }
        env.cursor = v_12;
        if env.cursor >= env.limit {
            return false;
        }
        env.next_char();
    }
    'replab16: loop {
        if env.in_grouping(G_VOWEL, 1488, 1522) {
            continue 'replab16;
        }
        break 'replab16;
    }
    context.i_p1 = env.cursor;
    if context.i_p1 < context.i_x {
        context.i_p1 = context.i_x;
    }
    true
}

pub(super) fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

pub(super) fn r_r1plus3(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= (env.cursor + 6)
}
