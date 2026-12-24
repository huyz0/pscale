// Written by scripts/snowball.py from Snowball 2.2.0's arabic.sbl.
use crate::stem::env::Env;
mod first;
mod tables;
use first::*;
use tables::*;

struct Context {
    b_is_defined: bool,
    b_is_verb: bool,
    b_is_noun: bool,
}

fn r_suffix_verb_step2a(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_18, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if env.chars() < 4 {
                return false;
            }
            env.slice_del();
        }
        2 => {
            if env.chars() < 5 {
                return false;
            }
            env.slice_del();
        }
        3 => {
            if env.chars() <= 5 {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if env.chars() < 6 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_suffix_verb_step2b(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_19, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() < 5 {
        return false;
    }
    env.slice_del();
    true
}

fn r_suffix_verb_step2c(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_20, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if env.chars() < 4 {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if env.chars() < 6 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_suffix_all_alef_maqsura(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_21, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_from("\u{064A}");
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        b_is_defined: false,
        b_is_verb: false,
        b_is_noun: false,
    };
    context.b_is_noun = true;
    context.b_is_verb = true;
    context.b_is_defined = false;
    let v_1 = env.cursor;
    r_checks1(env, context);
    env.cursor = v_1;
    r_normalize_pre(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_3 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_4 = env.limit - env.cursor;
            'lab2: {
                if !context.b_is_verb {
                    break 'lab2;
                }
                'lab3: {
                    let v_5 = env.limit - env.cursor;
                    'lab4: {
                        let mut v_6 = 1;
                        'replab5: while !env.lost {
                            let v_7 = env.limit - env.cursor;
                            if r_suffix_verb_step1(env, context) {
                                v_6 -= 1;
                                continue 'replab5;
                            }
                            env.cursor = env.limit - v_7;
                            break 'replab5;
                        }
                        if v_6 > 0 {
                            break 'lab4;
                        }
                        'lab7: {
                            let v_8 = env.limit - env.cursor;
                            if r_suffix_verb_step2a(env, context) {
                                break 'lab7;
                            }
                            env.cursor = env.limit - v_8;
                            if r_suffix_verb_step2c(env, context) {
                                break 'lab7;
                            }
                            env.cursor = env.limit - v_8;
                            if env.cursor <= env.limit_backward {
                                break 'lab4;
                            }
                            env.previous_char();
                        }
                        break 'lab3;
                    }
                    env.cursor = env.limit - v_5;
                    if r_suffix_verb_step2b(env, context) {
                        break 'lab3;
                    }
                    env.cursor = env.limit - v_5;
                    if !r_suffix_verb_step2a(env, context) {
                        break 'lab2;
                    }
                }
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            'lab11: {
                if !context.b_is_noun {
                    break 'lab11;
                }
                let v_9 = env.limit - env.cursor;
                'lab12: {
                    'lab13: {
                        let v_10 = env.limit - env.cursor;
                        if r_suffix_noun_step2c2(env, context) {
                            break 'lab13;
                        }
                        env.cursor = env.limit - v_10;
                        'lab15: {
                            if context.b_is_defined {
                                break 'lab15;
                            }
                            if !r_suffix_noun_step1a(env, context) {
                                break 'lab15;
                            }
                            'lab17: {
                                let v_12 = env.limit - env.cursor;
                                if r_suffix_noun_step2a(env, context) {
                                    break 'lab17;
                                }
                                env.cursor = env.limit - v_12;
                                if r_suffix_noun_step2b(env, context) {
                                    break 'lab17;
                                }
                                env.cursor = env.limit - v_12;
                                if r_suffix_noun_step2c1(env, context) {
                                    break 'lab17;
                                }
                                env.cursor = env.limit - v_12;
                                if env.cursor <= env.limit_backward {
                                    break 'lab15;
                                }
                                env.previous_char();
                            }
                            break 'lab13;
                        }
                        env.cursor = env.limit - v_10;
                        'lab21: {
                            if !r_suffix_noun_step1b(env, context) {
                                break 'lab21;
                            }
                            'lab22: {
                                let v_13 = env.limit - env.cursor;
                                if r_suffix_noun_step2a(env, context) {
                                    break 'lab22;
                                }
                                env.cursor = env.limit - v_13;
                                if r_suffix_noun_step2b(env, context) {
                                    break 'lab22;
                                }
                                env.cursor = env.limit - v_13;
                                if !r_suffix_noun_step2c1(env, context) {
                                    break 'lab21;
                                }
                            }
                            break 'lab13;
                        }
                        env.cursor = env.limit - v_10;
                        if !context.b_is_defined && r_suffix_noun_step2a(env, context) {
                            break 'lab13;
                        }
                        env.cursor = env.limit - v_10;
                        if !r_suffix_noun_step2b(env, context) {
                            env.cursor = env.limit - v_9;
                            break 'lab12;
                        }
                    }
                }
                if !r_suffix_noun_step3(env, context) {
                    break 'lab11;
                }
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            if !r_suffix_all_alef_maqsura(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_3;
    env.cursor = env.limit_backward;
    let v_15 = env.cursor;
    'lab27: {
        let v_16 = env.cursor;
        'lab28: {
            if !r_prefix_step1(env, context) {
                env.cursor = v_16;
                break 'lab28;
            }
        }
        let v_17 = env.cursor;
        'lab29: {
            if !r_prefix_step2(env, context) {
                env.cursor = v_17;
                break 'lab29;
            }
        }
        'lab30: {
            let v_18 = env.cursor;
            if r_prefix_step3a_noun(env, context) {
                break 'lab30;
            }
            env.cursor = v_18;
            if context.b_is_noun && r_prefix_step3b_noun(env, context) {
                break 'lab30;
            }
            env.cursor = v_18;
            if !context.b_is_verb {
                break 'lab27;
            }
            let v_19 = env.cursor;
            'lab33: {
                if !r_prefix_step3_verb(env, context) {
                    env.cursor = v_19;
                    break 'lab33;
                }
            }
            if !r_prefix_step4_verb(env, context) {
                break 'lab27;
            }
        }
    }
    env.cursor = v_15;
    r_normalize_post(env, context);
    true
}
