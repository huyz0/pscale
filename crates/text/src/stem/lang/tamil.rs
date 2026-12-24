// Written by scripts/snowball.py from Snowball 2.2.0's tamil.sbl.
use crate::stem::env::Env;
mod first;
mod second;
mod tables;
use first::*;
use second::*;
use tables::*;

struct Context {
    b_found_vetrumai_urupu: bool,
    b_found_a_match: bool,
}

fn r_remove_tense_suffix(env: &mut Env, context: &mut Context) -> bool {
    context.b_found_a_match = false;
    if !r_has_min_length(env, context) {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_1 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.limit - env.cursor;
            'lab2: {
                let v_3 = env.limit - env.cursor;
                env.ket = env.cursor;
                if env.find_among_b(&A_22, context) == 0 {
                    break 'lab2;
                }
                env.bra = env.cursor;
                env.slice_del();
                context.b_found_a_match = true;
                env.cursor = env.limit - v_3;
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            'lab3: {
                let v_4 = env.limit - env.cursor;
                env.ket = env.cursor;
                'lab4: {
                    let v_5 = env.limit - env.cursor;
                    if env.eq_s_b("\u{0BAE}\u{0BBE}\u{0BB0}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAE}\u{0BBF}\u{0BA9}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BA9}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BBE}\u{0BA9}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BBE}\u{0BB3}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BBE}\u{0BB0}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    'lab11: {
                        if !env.eq_s_b("\u{0BB5}\u{0BA9}\u{0BCD}") {
                            break 'lab11;
                        }
                        let v_6 = env.limit - env.cursor;
                        let v_7 = env.limit - env.cursor;
                        if env.find_among_b(&A_23, context) != 0 {
                            break 'lab11;
                        }
                        env.cursor = env.limit - v_7;
                        env.cursor = env.limit - v_6;
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BB3}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BB5}\u{0BB3}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BB0}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BB5}\u{0BB0}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAA}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0B95}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA4}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAF}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAA}\u{0BA9}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAA}\u{0BB3}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAA}\u{0BB0}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    'lab25: {
                        if !env.eq_s_b("\u{0BA4}\u{0BC1}") {
                            break 'lab25;
                        }
                        let v_8 = env.limit - env.cursor;
                        let v_9 = env.limit - env.cursor;
                        if env.find_among_b(&A_24, context) != 0 {
                            break 'lab25;
                        }
                        env.cursor = env.limit - v_9;
                        env.cursor = env.limit - v_8;
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BBF}\u{0BB1}\u{0BCD}\u{0BB1}\u{0BC1}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BAA}\u{0BAE}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BAE}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA4}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BB1}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0B95}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BC6}\u{0BA9}\u{0BCD}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if env.eq_s_b("\u{0BA9}\u{0BC8}") {
                        break 'lab4;
                    }
                    env.cursor = env.limit - v_5;
                    if !env.eq_s_b("\u{0BB5}\u{0BC8}") {
                        break 'lab3;
                    }
                }
                env.bra = env.cursor;
                env.slice_del();
                context.b_found_a_match = true;
                env.cursor = env.limit - v_4;
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            'lab35: {
                let v_10 = env.limit - env.cursor;
                env.ket = env.cursor;
                'lab36: {
                    let v_11 = env.limit - env.cursor;
                    'lab37: {
                        if !env.eq_s_b("\u{0BBE}\u{0BA9}\u{0BCD}") {
                            break 'lab37;
                        }
                        let v_12 = env.limit - env.cursor;
                        let v_13 = env.limit - env.cursor;
                        if env.eq_s_b("\u{0B9A}") {
                            break 'lab37;
                        }
                        env.cursor = env.limit - v_13;
                        env.cursor = env.limit - v_12;
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BBE}\u{0BB3}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BBE}\u{0BB0}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BC7}\u{0BA9}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BBE}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BBE}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BC6}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BC7}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BCB}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0B95}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BA4}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0B9F}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BB1}\u{0BC1}\u{0BAE}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BBE}\u{0BAF}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BA9}\u{0BC6}\u{0BA9}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BA9}\u{0BBF}\u{0BB0}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if env.eq_s_b("\u{0BC0}\u{0BB0}\u{0BCD}") {
                        break 'lab36;
                    }
                    env.cursor = env.limit - v_11;
                    if !env.eq_s_b("\u{0BC0}\u{0BAF}\u{0BB0}\u{0BCD}") {
                        break 'lab35;
                    }
                }
                env.bra = env.cursor;
                env.slice_from("\u{0BCD}");
                context.b_found_a_match = true;
                env.cursor = env.limit - v_10;
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            let v_14 = env.limit - env.cursor;
            env.ket = env.cursor;
            'lab55: {
                let v_15 = env.limit - env.cursor;
                if env.eq_s_b("\u{0B95}\u{0BC1}") {
                    break 'lab55;
                }
                env.cursor = env.limit - v_15;
                if !env.eq_s_b("\u{0BA4}\u{0BC1}") {
                    break 'lab0;
                }
            }
            let v_16 = env.limit - env.cursor;
            if !env.eq_s_b("\u{0BCD}") {
                break 'lab0;
            }
            env.cursor = env.limit - v_16;
            env.bra = env.cursor;
            env.slice_del();
            context.b_found_a_match = true;
            env.cursor = env.limit - v_14;
        }
    }
    env.cursor = env.limit - v_1;
    let v_17 = env.limit - env.cursor;
    'lab57: {
        env.ket = env.cursor;
        if env.find_among_b(&A_25, context) == 0 {
            break 'lab57;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_found_a_match = true;
    }
    env.cursor = env.limit - v_17;
    env.cursor = env.limit_backward;
    r_fix_endings(env, context);
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_found_vetrumai_urupu: false,
        b_found_a_match: false,
    };
    context.b_found_vetrumai_urupu = false;
    let v_1 = env.cursor;
    r_fix_ending(env, context);
    env.cursor = v_1;
    if !r_has_min_length(env, context) {
        return false;
    }
    let v_2 = env.cursor;
    r_remove_question_prefixes(env, context);
    env.cursor = v_2;
    let v_3 = env.cursor;
    r_remove_pronoun_prefixes(env, context);
    env.cursor = v_3;
    let v_4 = env.cursor;
    r_remove_question_suffixes(env, context);
    env.cursor = v_4;
    let v_5 = env.cursor;
    r_remove_um(env, context);
    env.cursor = v_5;
    let v_6 = env.cursor;
    r_remove_common_word_endings(env, context);
    env.cursor = v_6;
    let v_7 = env.cursor;
    r_remove_vetrumai_urupukal(env, context);
    env.cursor = v_7;
    let v_8 = env.cursor;
    r_remove_plural_suffix(env, context);
    env.cursor = v_8;
    let v_9 = env.cursor;
    r_remove_command_suffixes(env, context);
    env.cursor = v_9;
    let v_10 = env.cursor;
    r_remove_tense_suffixes(env, context);
    env.cursor = v_10;
    true
}
