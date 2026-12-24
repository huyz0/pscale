// Written by scripts/snowball.py from Snowball 2.2.0's tamil.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_has_min_length(env: &mut Env, context: &mut Context) -> bool {
    env.chars() > 4
}

pub(super) fn r_fix_va_start(env: &mut Env, context: &mut Context) -> bool {
    'lab0: {
        let v_1 = env.cursor;
        'lab1: {
            let v_2 = env.cursor;
            let v_3 = env.cursor;
            'lab2: {
                if !env.eq_s("\u{0BB5}\u{0BCB}") {
                    env.cursor = v_3;
                    break 'lab2;
                }
            }
            env.cursor = v_2;
            env.bra = env.cursor;
            if !env.eq_s("\u{0BB5}\u{0BCB}") {
                break 'lab1;
            }
            env.ket = env.cursor;
            env.slice_from("\u{0B93}");
            break 'lab0;
        }
        env.cursor = v_1;
        'lab3: {
            let v_4 = env.cursor;
            let v_5 = env.cursor;
            'lab4: {
                if !env.eq_s("\u{0BB5}\u{0BCA}") {
                    env.cursor = v_5;
                    break 'lab4;
                }
            }
            env.cursor = v_4;
            env.bra = env.cursor;
            if !env.eq_s("\u{0BB5}\u{0BCA}") {
                break 'lab3;
            }
            env.ket = env.cursor;
            env.slice_from("\u{0B92}");
            break 'lab0;
        }
        env.cursor = v_1;
        'lab5: {
            let v_6 = env.cursor;
            let v_7 = env.cursor;
            'lab6: {
                if !env.eq_s("\u{0BB5}\u{0BC1}") {
                    env.cursor = v_7;
                    break 'lab6;
                }
            }
            env.cursor = v_6;
            env.bra = env.cursor;
            if !env.eq_s("\u{0BB5}\u{0BC1}") {
                break 'lab5;
            }
            env.ket = env.cursor;
            env.slice_from("\u{0B89}");
            break 'lab0;
        }
        env.cursor = v_1;
        let v_8 = env.cursor;
        let v_9 = env.cursor;
        'lab7: {
            if !env.eq_s("\u{0BB5}\u{0BC2}") {
                env.cursor = v_9;
                break 'lab7;
            }
        }
        env.cursor = v_8;
        env.bra = env.cursor;
        if !env.eq_s("\u{0BB5}\u{0BC2}") {
            return false;
        }
        env.ket = env.cursor;
        env.slice_from("\u{0B8A}");
    }
    true
}

pub(super) fn r_fix_endings(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        if r_fix_ending(env, context) {
            continue 'replab1;
        }
        env.cursor = v_2;
        break 'replab1;
    }
    env.cursor = v_1;
    true
}

pub(super) fn r_remove_question_prefixes(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    if !env.eq_s("\u{0B8E}") {
        return false;
    }
    if env.find_among(&A_0, context) == 0 {
        return false;
    }
    if !env.eq_s("\u{0BCD}") {
        return false;
    }
    env.ket = env.cursor;
    env.slice_del();
    let v_1 = env.cursor;
    r_fix_va_start(env, context);
    env.cursor = v_1;
    true
}

pub(super) fn r_fix_ending(env: &mut Env, context: &mut Context) -> bool {
    if env.chars() <= 3 {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            if env.find_among_b(&A_1, context) == 0 {
                break 'lab1;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab2: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BAF}\u{0BCD}") {
                break 'lab2;
            }
            let v_2 = env.limit - env.cursor;
            if env.find_among_b(&A_2, context) == 0 {
                break 'lab2;
            }
            env.cursor = env.limit - v_2;
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab3: {
            env.ket = env.cursor;
            'lab4: {
                let v_3 = env.limit - env.cursor;
                if env.eq_s_b("\u{0B9F}\u{0BCD}\u{0BAA}\u{0BCD}") {
                    break 'lab4;
                }
                env.cursor = env.limit - v_3;
                if !env.eq_s_b("\u{0B9F}\u{0BCD}\u{0B95}\u{0BCD}") {
                    break 'lab3;
                }
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BB3}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab6: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BA9}\u{0BCD}\u{0BB1}\u{0BCD}") {
                break 'lab6;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BB2}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab7: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BB1}\u{0BCD}\u{0B95}\u{0BCD}") {
                break 'lab7;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BB2}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab8: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0B9F}\u{0BCD}\u{0B9F}\u{0BCD}") {
                break 'lab8;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0B9F}\u{0BC1}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab9: {
            if !context.b_found_vetrumai_urupu {
                break 'lab9;
            }
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BA4}\u{0BCD}\u{0BA4}\u{0BCD}") {
                break 'lab9;
            }
            let v_4 = env.limit - env.cursor;
            let v_5 = env.limit - env.cursor;
            if env.eq_s_b("\u{0BC8}") {
                break 'lab9;
            }
            env.cursor = env.limit - v_5;
            env.cursor = env.limit - v_4;
            env.bra = env.cursor;
            env.slice_from("\u{0BAE}\u{0BCD}");
            env.bra = env.cursor;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab11: {
            env.ket = env.cursor;
            'lab12: {
                let v_6 = env.limit - env.cursor;
                if env.eq_s_b("\u{0BC1}\u{0B95}\u{0BCD}") {
                    break 'lab12;
                }
                env.cursor = env.limit - v_6;
                if !env.eq_s_b("\u{0BC1}\u{0B95}\u{0BCD}\u{0B95}\u{0BCD}") {
                    break 'lab11;
                }
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab14: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab14;
            }
            if env.find_among_b(&A_3, context) == 0 {
                break 'lab14;
            }
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab14;
            }
            if env.find_among_b(&A_4, context) == 0 {
                break 'lab14;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab15: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BC1}\u{0B95}\u{0BCD}") {
                break 'lab15;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab16: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab16;
            }
            if env.find_among_b(&A_5, context) == 0 {
                break 'lab16;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab17: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab17;
            }
            'lab18: {
                let v_7 = env.limit - env.cursor;
                if env.find_among_b(&A_6, context) != 0 {
                    break 'lab18;
                }
                env.cursor = env.limit - v_7;
                if env.find_among_b(&A_7, context) == 0 {
                    break 'lab17;
                }
            }
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab17;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab20: {
            env.ket = env.cursor;
            if env.find_among_b(&A_8, context) == 0 {
                break 'lab20;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab21: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BA9}\u{0BC1}") {
                break 'lab21;
            }
            let v_8 = env.limit - env.cursor;
            let v_9 = env.limit - env.cursor;
            if env.find_among_b(&A_9, context) != 0 {
                break 'lab21;
            }
            env.cursor = env.limit - v_9;
            env.cursor = env.limit - v_8;
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab23: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0B99}\u{0BCD}") {
                break 'lab23;
            }
            let v_10 = env.limit - env.cursor;
            let v_11 = env.limit - env.cursor;
            if env.eq_s_b("\u{0BC8}") {
                break 'lab23;
            }
            env.cursor = env.limit - v_11;
            env.cursor = env.limit - v_10;
            env.bra = env.cursor;
            env.slice_from("\u{0BAE}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab25: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0B99}\u{0BCD}") {
                break 'lab25;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        if !env.eq_s_b("\u{0BCD}") {
            return false;
        }
        let v_12 = env.limit - env.cursor;
        'lab26: {
            let v_13 = env.limit - env.cursor;
            if env.find_among_b(&A_10, context) != 0 {
                break 'lab26;
            }
            env.cursor = env.limit - v_13;
            if !env.eq_s_b("\u{0BCD}") {
                return false;
            }
        }
        env.cursor = env.limit - v_12;
        env.bra = env.cursor;
        env.slice_del();
    }
    env.cursor = env.limit_backward;
    true
}

pub(super) fn r_remove_pronoun_prefixes(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    env.bra = env.cursor;
    if env.find_among(&A_11, context) == 0 {
        return false;
    }
    if env.find_among(&A_12, context) == 0 {
        return false;
    }
    if !env.eq_s("\u{0BCD}") {
        return false;
    }
    env.ket = env.cursor;
    env.slice_del();
    context.b_found_a_match = true;
    let v_1 = env.cursor;
    r_fix_va_start(env, context);
    env.cursor = v_1;
    true
}

pub(super) fn r_remove_plural_suffix(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BC1}\u{0B99}\u{0BCD}\u{0B95}\u{0BB3}\u{0BCD}") {
                break 'lab1;
            }
            let v_2 = env.limit - env.cursor;
            let v_3 = env.limit - env.cursor;
            if env.find_among_b(&A_13, context) != 0 {
                break 'lab1;
            }
            env.cursor = env.limit - v_3;
            env.cursor = env.limit - v_2;
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab3: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BB1}\u{0BCD}\u{0B95}\u{0BB3}\u{0BCD}") {
                break 'lab3;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BB2}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab4: {
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0B9F}\u{0BCD}\u{0B95}\u{0BB3}\u{0BCD}") {
                break 'lab4;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BB3}\u{0BCD}");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        if !env.eq_s_b("\u{0B95}\u{0BB3}\u{0BCD}") {
            return false;
        }
        env.bra = env.cursor;
        env.slice_del();
    }
    context.b_found_a_match = true;
    env.cursor = env.limit_backward;
    true
}
