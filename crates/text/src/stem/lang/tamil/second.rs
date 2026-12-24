// Written by scripts/snowball.py from Snowball 2.2.0's tamil.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_remove_question_suffixes(env: &mut Env, context: &mut Context) -> bool {
    if !r_has_min_length(env, context) {
        return false;
    }
    context.b_found_a_match = false;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if env.find_among_b(&A_14, context) == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_from("\u{0BCD}");
        context.b_found_a_match = true;
    }
    env.cursor = env.limit - v_1;
    env.cursor = env.limit_backward;
    r_fix_endings(env, context);
    true
}

pub(super) fn r_remove_command_suffixes(env: &mut Env, context: &mut Context) -> bool {
    if !r_has_min_length(env, context) {
        return false;
    }
    context.b_found_a_match = false;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    env.ket = env.cursor;
    if env.find_among_b(&A_15, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_found_a_match = true;
    env.cursor = env.limit_backward;
    true
}

pub(super) fn r_remove_um(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    if !r_has_min_length(env, context) {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    env.ket = env.cursor;
    if !env.eq_s_b("\u{0BC1}\u{0BAE}\u{0BCD}") {
        return false;
    }
    env.bra = env.cursor;
    env.slice_from("\u{0BCD}");
    context.b_found_a_match = true;
    env.cursor = env.limit_backward;
    let v_1 = env.cursor;
    r_fix_ending(env, context);
    env.cursor = v_1;
    true
}

pub(super) fn r_remove_common_word_endings(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    if !r_has_min_length(env, context) {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            let v_2 = env.limit - env.cursor;
            env.ket = env.cursor;
            'lab2: {
                let v_3 = env.limit - env.cursor;
                if env.eq_s_b("\u{0BC1}\u{0B9F}\u{0BA9}\u{0BCD}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BBF}\u{0BB2}\u{0BCD}\u{0BB2}\u{0BC8}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BBF}\u{0B9F}\u{0BAE}\u{0BCD}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}\u{0BBF}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BBE}\u{0B95}\u{0BBF}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BBE}\u{0B95}\u{0BBF}\u{0BAF}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC6}\u{0BA9}\u{0BCD}\u{0BB1}\u{0BC1}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC1}\u{0BB3}\u{0BCD}\u{0BB3}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC1}\u{0B9F}\u{0BC8}\u{0BAF}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC1}\u{0B9F}\u{0BC8}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC6}\u{0BA9}\u{0BC1}\u{0BAE}\u{0BCD}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                'lab14: {
                    if !env.eq_s_b("\u{0BB2}\u{0BCD}\u{0BB2}") {
                        break 'lab14;
                    }
                    let v_4 = env.limit - env.cursor;
                    let v_5 = env.limit - env.cursor;
                    if env.find_among_b(&A_16, context) != 0 {
                        break 'lab14;
                    }
                    env.cursor = env.limit - v_5;
                    env.cursor = env.limit - v_4;
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if env.eq_s_b("\u{0BC6}\u{0BA9}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_3;
                if !env.eq_s_b("\u{0BBE}\u{0B95}\u{0BBF}") {
                    break 'lab1;
                }
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            context.b_found_a_match = true;
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_6 = env.limit - env.cursor;
        env.ket = env.cursor;
        if env.find_among_b(&A_17, context) == 0 {
            return false;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_found_a_match = true;
        env.cursor = env.limit - v_6;
    }
    env.cursor = env.limit_backward;
    r_fix_endings(env, context);
    true
}

pub(super) fn r_remove_vetrumai_urupukal(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    context.b_found_vetrumai_urupu = false;
    if !r_has_min_length(env, context) {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            let v_2 = env.limit - env.cursor;
            env.ket = env.cursor;
            if !env.eq_s_b("\u{0BA9}\u{0BC8}") {
                break 'lab1;
            }
            env.bra = env.cursor;
            env.slice_del();
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab2: {
            let v_3 = env.limit - env.cursor;
            env.ket = env.cursor;
            'lab3: {
                let v_4 = env.limit - env.cursor;
                'lab4: {
                    'lab5: {
                        let v_5 = env.limit - env.cursor;
                        if env.eq_s_b("\u{0BBF}\u{0BA9}\u{0BC8}") {
                            break 'lab5;
                        }
                        env.cursor = env.limit - v_5;
                        if !env.eq_s_b("\u{0BC8}") {
                            break 'lab4;
                        }
                    }
                    let v_6 = env.limit - env.cursor;
                    let v_7 = env.limit - env.cursor;
                    if env.find_among_b(&A_18, context) != 0 {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_7;
                    env.cursor = env.limit - v_6;
                    break 'lab3;
                }
                env.cursor = env.limit - v_4;
                if !env.eq_s_b("\u{0BC8}") {
                    break 'lab2;
                }
                let v_8 = env.limit - env.cursor;
                if env.find_among_b(&A_19, context) == 0 {
                    break 'lab2;
                }
                if !env.eq_s_b("\u{0BCD}") {
                    break 'lab2;
                }
                env.cursor = env.limit - v_8;
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            env.cursor = env.limit - v_3;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab8: {
            let v_9 = env.limit - env.cursor;
            env.ket = env.cursor;
            'lab9: {
                let v_10 = env.limit - env.cursor;
                if env.eq_s_b("\u{0BCA}\u{0B9F}\u{0BC1}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BCB}\u{0B9F}\u{0BC1}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBF}\u{0BB2}\u{0BCD}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBF}\u{0BB1}\u{0BCD}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                'lab14: {
                    if !env.eq_s_b("\u{0BBF}\u{0BA9}\u{0BCD}") {
                        break 'lab14;
                    }
                    let v_11 = env.limit - env.cursor;
                    let v_12 = env.limit - env.cursor;
                    if env.eq_s_b("\u{0BAE}") {
                        break 'lab14;
                    }
                    env.cursor = env.limit - v_12;
                    env.cursor = env.limit - v_11;
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}\u{0BC1}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBF}\u{0BB0}\u{0BC1}\u{0BA8}\u{0BCD}\u{0BA4}\u{0BC1}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BB5}\u{0BBF}\u{0B9F}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.chars() >= 7 && env.eq_s_b("\u{0BBF}\u{0B9F}\u{0BAE}\u{0BCD}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBE}\u{0BB2}\u{0BCD}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BC1}\u{0B9F}\u{0BC8}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if env.eq_s_b("\u{0BBE}\u{0BAE}\u{0BB2}\u{0BCD}") {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                'lab23: {
                    if !env.eq_s_b("\u{0BB2}\u{0BCD}") {
                        break 'lab23;
                    }
                    let v_13 = env.limit - env.cursor;
                    let v_14 = env.limit - env.cursor;
                    if env.find_among_b(&A_20, context) != 0 {
                        break 'lab23;
                    }
                    env.cursor = env.limit - v_14;
                    env.cursor = env.limit - v_13;
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if !env.eq_s_b("\u{0BC1}\u{0BB3}\u{0BCD}") {
                    break 'lab8;
                }
            }
            env.bra = env.cursor;
            env.slice_from("\u{0BCD}");
            env.cursor = env.limit - v_9;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab25: {
            let v_15 = env.limit - env.cursor;
            env.ket = env.cursor;
            'lab26: {
                let v_16 = env.limit - env.cursor;
                if env.eq_s_b("\u{0B95}\u{0BA3}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if env.eq_s_b("\u{0BAE}\u{0BC1}\u{0BA9}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if env.eq_s_b("\u{0BAE}\u{0BC7}\u{0BB2}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if env.eq_s_b("\u{0BAE}\u{0BC7}\u{0BB1}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if env.eq_s_b("\u{0B95}\u{0BC0}\u{0BB4}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if env.eq_s_b("\u{0BAA}\u{0BBF}\u{0BA9}\u{0BCD}") {
                    break 'lab26;
                }
                env.cursor = env.limit - v_16;
                if !env.eq_s_b("\u{0BA4}\u{0BC1}") {
                    break 'lab25;
                }
                let v_17 = env.limit - env.cursor;
                let v_18 = env.limit - env.cursor;
                if env.find_among_b(&A_21, context) != 0 {
                    break 'lab25;
                }
                env.cursor = env.limit - v_18;
                env.cursor = env.limit - v_17;
            }
            env.bra = env.cursor;
            env.slice_del();
            env.cursor = env.limit - v_15;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_19 = env.limit - env.cursor;
        env.ket = env.cursor;
        if !env.eq_s_b("\u{0BC0}") {
            return false;
        }
        env.bra = env.cursor;
        env.slice_from("\u{0BBF}");
        env.cursor = env.limit - v_19;
    }
    context.b_found_a_match = true;
    context.b_found_vetrumai_urupu = true;
    let v_20 = env.limit - env.cursor;
    'lab34: {
        env.ket = env.cursor;
        if !env.eq_s_b("\u{0BBF}\u{0BA9}\u{0BCD}") {
            break 'lab34;
        }
        env.bra = env.cursor;
        env.slice_from("\u{0BCD}");
    }
    env.cursor = env.limit - v_20;
    env.cursor = env.limit_backward;
    r_fix_endings(env, context);
    true
}

pub(super) fn r_remove_tense_suffixes(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = true;
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        if context.b_found_a_match {
            let v_2 = env.cursor;
            r_remove_tense_suffix(env, context);
            env.cursor = v_2;
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}
