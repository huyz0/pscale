// Written by scripts/snowball.py from Snowball 2.2.0's arabic.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_normalize_pre(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        'lab2: {
            'lab3: {
                let v_3 = env.cursor;
                'lab4: {
                    env.bra = env.cursor;
                    let among_var = env.find_among(&A_0, context);
                    if among_var == 0 {
                        break 'lab4;
                    }
                    env.ket = env.cursor;
                    match among_var {
                        1 => env.slice_del(),
                        2 => env.slice_from("0"),
                        3 => env.slice_from("1"),
                        4 => env.slice_from("2"),
                        5 => env.slice_from("3"),
                        6 => env.slice_from("4"),
                        7 => env.slice_from("5"),
                        8 => env.slice_from("6"),
                        9 => env.slice_from("7"),
                        10 => env.slice_from("8"),
                        11 => env.slice_from("9"),
                        12 => env.slice_from("\u{0621}"),
                        13 => env.slice_from("\u{0623}"),
                        14 => env.slice_from("\u{0625}"),
                        15 => env.slice_from("\u{0626}"),
                        16 => env.slice_from("\u{0622}"),
                        17 => env.slice_from("\u{0624}"),
                        18 => env.slice_from("\u{0627}"),
                        19 => env.slice_from("\u{0628}"),
                        20 => env.slice_from("\u{0629}"),
                        21 => env.slice_from("\u{062A}"),
                        22 => env.slice_from("\u{062B}"),
                        23 => env.slice_from("\u{062C}"),
                        24 => env.slice_from("\u{062D}"),
                        25 => env.slice_from("\u{062E}"),
                        26 => env.slice_from("\u{062F}"),
                        27 => env.slice_from("\u{0630}"),
                        28 => env.slice_from("\u{0631}"),
                        29 => env.slice_from("\u{0632}"),
                        30 => env.slice_from("\u{0633}"),
                        31 => env.slice_from("\u{0634}"),
                        32 => env.slice_from("\u{0635}"),
                        33 => env.slice_from("\u{0636}"),
                        34 => env.slice_from("\u{0637}"),
                        35 => env.slice_from("\u{0638}"),
                        36 => env.slice_from("\u{0639}"),
                        37 => env.slice_from("\u{063A}"),
                        38 => env.slice_from("\u{0641}"),
                        39 => env.slice_from("\u{0642}"),
                        40 => env.slice_from("\u{0643}"),
                        41 => env.slice_from("\u{0644}"),
                        42 => env.slice_from("\u{0645}"),
                        43 => env.slice_from("\u{0646}"),
                        44 => env.slice_from("\u{0647}"),
                        45 => env.slice_from("\u{0648}"),
                        46 => env.slice_from("\u{0649}"),
                        47 => env.slice_from("\u{064A}"),
                        48 => env.slice_from("\u{0644}\u{0627}"),
                        49 => env.slice_from("\u{0644}\u{0623}"),
                        50 => env.slice_from("\u{0644}\u{0625}"),
                        _ => env.slice_from("\u{0644}\u{0622}"),
                    }
                    break 'lab3;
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
    true
}

pub(super) fn r_normalize_post(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'lab0: {
        env.limit_backward = env.cursor;
        env.cursor = env.limit;
        env.ket = env.cursor;
        if env.find_among_b(&A_1, context) == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_from("\u{0621}");
        env.cursor = env.limit_backward;
    }
    env.cursor = v_1;
    let v_2 = env.cursor;
    'replab2: while !env.lost {
        let v_3 = env.cursor;
        'lab3: {
            'lab4: {
                let v_4 = env.cursor;
                'lab5: {
                    env.bra = env.cursor;
                    let among_var = env.find_among(&A_2, context);
                    if among_var == 0 {
                        break 'lab5;
                    }
                    env.ket = env.cursor;
                    match among_var {
                        1 => env.slice_from("\u{0627}"),
                        2 => env.slice_from("\u{0648}"),
                        _ => env.slice_from("\u{064A}"),
                    }
                    break 'lab4;
                }
                env.cursor = v_4;
                if env.cursor >= env.limit {
                    break 'lab3;
                }
                env.next_char();
            }
            continue 'replab2;
        }
        env.cursor = v_3;
        break 'replab2;
    }
    env.cursor = v_2;
    true
}

pub(super) fn r_checks1(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            if env.chars() <= 4 {
                return false;
            }
            context.b_is_noun = true;
            context.b_is_verb = false;
            context.b_is_defined = true;
        }
        _ => {
            if env.chars() <= 3 {
                return false;
            }
            context.b_is_noun = true;
            context.b_is_verb = false;
            context.b_is_defined = true;
        }
    }
    true
}

pub(super) fn r_prefix_step1(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_4, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0623}");
        }
        2 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0622}");
        }
        3 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0627}");
        }
        _ => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0625}");
        }
    }
    true
}

pub(super) fn r_prefix_step2(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    if env.find_among(&A_5, context) == 0 {
        return false;
    }
    env.ket = env.cursor;
    if env.chars() <= 3 {
        return false;
    }
    let v_1 = env.cursor;
    if env.eq_s("\u{0627}") {
        return false;
    }
    env.cursor = v_1;
    env.slice_del();
    true
}

pub(super) fn r_prefix_step3a_noun(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_6, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            if env.chars() <= 5 {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if env.chars() <= 4 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_prefix_step3b_noun(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_7, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_del();
        }
        2 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0628}");
        }
        3 => {
            if env.chars() <= 3 {
                return false;
            }
            env.slice_from("\u{0643}");
        }
        _ => {}
    }
    true
}

pub(super) fn r_prefix_step3_verb(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_8, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            if env.chars() <= 4 {
                return false;
            }
            env.slice_from("\u{064A}");
        }
        2 => {
            if env.chars() <= 4 {
                return false;
            }
            env.slice_from("\u{062A}");
        }
        3 => {
            if env.chars() <= 4 {
                return false;
            }
            env.slice_from("\u{0646}");
        }
        _ => {
            if env.chars() <= 4 {
                return false;
            }
            env.slice_from("\u{0623}");
        }
    }
    true
}

pub(super) fn r_prefix_step4_verb(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    if env.find_among(&A_9, context) == 0 {
        return false;
    }
    env.ket = env.cursor;
    if env.chars() <= 4 {
        return false;
    }
    context.b_is_verb = true;
    context.b_is_noun = false;
    env.slice_from("\u{0627}\u{0633}\u{062A}");
    true
}

pub(super) fn r_suffix_noun_step1a(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_10, context);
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
        _ => {
            if env.chars() < 6 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

pub(super) fn r_suffix_noun_step1b(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_11, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() <= 5 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_noun_step2a(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_12, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() <= 4 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_noun_step2b(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_13, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() < 5 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_noun_step2c1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_14, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() < 4 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_noun_step2c2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_15, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() < 4 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_noun_step3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_16, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if env.chars() < 3 {
        return false;
    }
    env.slice_del();
    true
}

pub(super) fn r_suffix_verb_step1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_17, context);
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
        _ => {
            if env.chars() < 6 {
                return false;
            }
            env.slice_del();
        }
    }
    true
}
