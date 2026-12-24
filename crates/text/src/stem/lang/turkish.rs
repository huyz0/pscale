// Written by scripts/snowball.py from Snowball 2.2.0's turkish.sbl.
use crate::stem::env::Env;
mod first;
mod second;
mod tables;
mod third;
use first::*;
use second::*;
use tables::*;
use third::*;

struct Context {
    b_continue_stemming_noun_suffixes: bool,
}

fn r_append_u_to_stems_ending_with_d_or_g(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        let v_2 = env.limit - env.cursor;
        if env.eq_s_b("d") {
            break 'lab0;
        }
        env.cursor = env.limit - v_2;
        if !env.eq_s_b("g") {
            return false;
        }
    }
    env.cursor = env.limit - v_1;
    'lab2: {
        let v_3 = env.limit - env.cursor;
        'lab3: {
            let v_4 = env.limit - env.cursor;
            'golab4: loop {
                let v_5 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL, 97, 305) {
                    env.cursor = env.limit - v_5;
                    break 'golab4;
                }
                env.cursor = env.limit - v_5;
                if env.cursor <= env.limit_backward {
                    break 'lab3;
                }
                env.previous_char();
            }
            'lab6: {
                let v_6 = env.limit - env.cursor;
                if env.eq_s_b("a") {
                    break 'lab6;
                }
                env.cursor = env.limit - v_6;
                if !env.eq_s_b("ı") {
                    break 'lab3;
                }
            }
            env.cursor = env.limit - v_4;
            let c = env.cursor;
            let (bra, ket) = (env.cursor, env.cursor);
            env.insert(bra, ket, "ı");
            env.cursor = c;
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab8: {
            let v_7 = env.limit - env.cursor;
            'golab9: loop {
                let v_8 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL, 97, 305) {
                    env.cursor = env.limit - v_8;
                    break 'golab9;
                }
                env.cursor = env.limit - v_8;
                if env.cursor <= env.limit_backward {
                    break 'lab8;
                }
                env.previous_char();
            }
            'lab11: {
                let v_9 = env.limit - env.cursor;
                if env.eq_s_b("e") {
                    break 'lab11;
                }
                env.cursor = env.limit - v_9;
                if !env.eq_s_b("i") {
                    break 'lab8;
                }
            }
            env.cursor = env.limit - v_7;
            let c = env.cursor;
            let (bra, ket) = (env.cursor, env.cursor);
            env.insert(bra, ket, "i");
            env.cursor = c;
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab13: {
            let v_10 = env.limit - env.cursor;
            'golab14: loop {
                let v_11 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL, 97, 305) {
                    env.cursor = env.limit - v_11;
                    break 'golab14;
                }
                env.cursor = env.limit - v_11;
                if env.cursor <= env.limit_backward {
                    break 'lab13;
                }
                env.previous_char();
            }
            'lab16: {
                let v_12 = env.limit - env.cursor;
                if env.eq_s_b("o") {
                    break 'lab16;
                }
                env.cursor = env.limit - v_12;
                if !env.eq_s_b("u") {
                    break 'lab13;
                }
            }
            env.cursor = env.limit - v_10;
            let c = env.cursor;
            let (bra, ket) = (env.cursor, env.cursor);
            env.insert(bra, ket, "u");
            env.cursor = c;
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        let v_13 = env.limit - env.cursor;
        'golab18: loop {
            let v_14 = env.limit - env.cursor;
            if env.in_grouping_b(G_VOWEL, 97, 305) {
                env.cursor = env.limit - v_14;
                break 'golab18;
            }
            env.cursor = env.limit - v_14;
            if env.cursor <= env.limit_backward {
                return false;
            }
            env.previous_char();
        }
        'lab20: {
            let v_15 = env.limit - env.cursor;
            if env.eq_s_b("ö") {
                break 'lab20;
            }
            env.cursor = env.limit - v_15;
            if !env.eq_s_b("ü") {
                return false;
            }
        }
        env.cursor = env.limit - v_13;
        let c = env.cursor;
        let (bra, ket) = (env.cursor, env.cursor);
        env.insert(bra, ket, "ü");
        env.cursor = c;
    }
    true
}

fn r_is_reserved_word(env: &mut Env, context: &mut Context) -> bool {
    if !env.eq_s_b("ad") {
        return false;
    }
    let v_1 = env.limit - env.cursor;
    'lab0: {
        if !env.eq_s_b("soy") {
            env.cursor = env.limit - v_1;
            break 'lab0;
        }
    }
    env.cursor <= env.limit_backward
}

fn r_more_than_one_syllable_word(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    let mut v_2 = 2;
    'replab0: loop {
        let v_3 = env.cursor;
        'lab1: {
            'golab2: loop {
                if env.in_grouping(G_VOWEL, 97, 305) {
                    break 'golab2;
                }
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            v_2 -= 1;
            continue 'replab0;
        }
        env.cursor = v_3;
        break 'replab0;
    }
    if v_2 > 0 {
        return false;
    }
    env.cursor = v_1;
    true
}

fn r_postlude(env: &mut Env, context: &mut Context) -> bool {
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_1 = env.limit - env.cursor;
    if r_is_reserved_word(env, context) {
        return false;
    }
    env.cursor = env.limit - v_1;
    let v_2 = env.limit - env.cursor;
    r_append_u_to_stems_ending_with_d_or_g(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    r_post_process_last_consonants(env, context);
    env.cursor = env.limit - v_3;
    env.cursor = env.limit_backward;
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_continue_stemming_noun_suffixes: false,
    };
    if !r_more_than_one_syllable_word(env, context) {
        return false;
    }
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_1 = env.limit - env.cursor;
    r_stem_nominal_verb_suffixes(env, context);
    env.cursor = env.limit - v_1;
    if !context.b_continue_stemming_noun_suffixes {
        return false;
    }
    let v_2 = env.limit - env.cursor;
    r_stem_noun_suffixes(env, context);
    env.cursor = env.limit - v_2;
    env.cursor = env.limit_backward;
    r_postlude(env, context)
}
