// Written by scripts/snowball.py from Snowball 2.2.0's greek.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_has_min_length(env: &mut Env, context: &mut Context) -> bool {
    env.chars() >= 3
}

pub(super) fn r_tolower(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            let among_var = env.find_among_b(&A_0, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.bra = env.cursor;
            match among_var {
                1 => env.slice_from("α"),
                2 => env.slice_from("β"),
                3 => env.slice_from("γ"),
                4 => env.slice_from("δ"),
                5 => env.slice_from("ε"),
                6 => env.slice_from("ζ"),
                7 => env.slice_from("η"),
                8 => env.slice_from("θ"),
                9 => env.slice_from("ι"),
                10 => env.slice_from("κ"),
                11 => env.slice_from("λ"),
                12 => env.slice_from("μ"),
                13 => env.slice_from("ν"),
                14 => env.slice_from("ξ"),
                15 => env.slice_from("ο"),
                16 => env.slice_from("π"),
                17 => env.slice_from("ρ"),
                18 => env.slice_from("σ"),
                19 => env.slice_from("τ"),
                20 => env.slice_from("υ"),
                21 => env.slice_from("φ"),
                22 => env.slice_from("χ"),
                23 => env.slice_from("ψ"),
                24 => env.slice_from("ω"),
                _ => {
                    if env.cursor <= env.limit_backward {
                        break 'lab1;
                    }
                    env.previous_char();
                }
            }
            continue 'replab0;
        }
        env.cursor = env.limit - v_1;
        break 'replab0;
    }
    true
}

pub(super) fn r_step1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("φα"),
        2 => env.slice_from("σκα"),
        3 => env.slice_from("ολο"),
        4 => env.slice_from("σο"),
        5 => env.slice_from("τατο"),
        6 => env.slice_from("κρε"),
        7 => env.slice_from("περ"),
        8 => env.slice_from("τερ"),
        9 => env.slice_from("φω"),
        10 => env.slice_from("καθεστ"),
        _ => env.slice_from("γεγον"),
    }
    context.b_test1 = false;
    true
}

pub(super) fn r_steps1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    match among_var {
        1 => env.slice_from("ι"),
        _ => env.slice_from("ιζ"),
    }
    true
}

pub(super) fn r_steps2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_5, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_4, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ων");
    true
}

pub(super) fn r_steps3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_7, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        if env.eq_s_b("ισα") && env.cursor <= env.limit_backward {
            env.slice_from("ισ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        env.bra = env.cursor;
        let among_var = env.find_among_b(&A_6, context);
        if among_var == 0 {
            return false;
        }
        if env.cursor > env.limit_backward {
            return false;
        }
        match among_var {
            1 => env.slice_from("ι"),
            _ => env.slice_from("ισ"),
        }
    }
    true
}

pub(super) fn r_steps4(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_9, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_8, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ι");
    true
}

pub(super) fn r_steps5(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_11, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    let among_var = env.find_among_b(&A_10, context);
    if among_var == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    match among_var {
        1 => env.slice_from("ι"),
        _ => env.slice_from("ιστ"),
    }
    true
}

pub(super) fn r_steps6(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_14, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            let among_var = env.find_among_b(&A_12, context);
            if among_var == 0 {
                break 'lab1;
            }
            if env.cursor > env.limit_backward {
                break 'lab1;
            }
            match among_var {
                1 => env.slice_from("ισμ"),
                _ => env.slice_from("ι"),
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_13, context);
        if among_var == 0 {
            return false;
        }
        env.bra = env.cursor;
        match among_var {
            1 => env.slice_from("αγνωστ"),
            2 => env.slice_from("ατομ"),
            3 => env.slice_from("γνωστ"),
            4 => env.slice_from("εθν"),
            5 => env.slice_from("εκλεκτ"),
            6 => env.slice_from("σκεπτ"),
            7 => env.slice_from("τοπ"),
            8 => env.slice_from("αλεξανδρ"),
            9 => env.slice_from("βυζαντ"),
            _ => env.slice_from("θεατρ"),
        }
    }
    true
}

pub(super) fn r_steps7(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_16, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_15, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("αρακ");
    true
}

pub(super) fn r_steps8(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_18, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            let among_var = env.find_among_b(&A_17, context);
            if among_var == 0 {
                break 'lab1;
            }
            if env.cursor > env.limit_backward {
                break 'lab1;
            }
            match among_var {
                1 => env.slice_from("ακ"),
                _ => env.slice_from("ιτσ"),
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if !env.eq_s_b("κορ") {
            return false;
        }
        env.slice_from("ιτσ");
    }
    true
}

pub(super) fn r_steps9(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_21, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            if env.find_among_b(&A_19, context) == 0 {
                break 'lab1;
            }
            if env.cursor > env.limit_backward {
                break 'lab1;
            }
            env.slice_from("ιδ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if env.find_among_b(&A_20, context) == 0 {
            return false;
        }
        env.slice_from("ιδ");
    }
    true
}

pub(super) fn r_steps10(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_23, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_22, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ισκ");
    true
}

pub(super) fn r_step2a(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_24, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    let v_1 = env.limit - env.cursor;
    if env.find_among_b(&A_25, context) != 0 {
        return false;
    }
    env.cursor = env.limit - v_1;
    let c = env.cursor;
    let (bra, ket) = (env.cursor, env.cursor);
    env.insert(bra, ket, "αδ");
    env.cursor = c;
    true
}

pub(super) fn r_step2b(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_26, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_27, context) == 0 {
        return false;
    }
    env.slice_from("εδ");
    true
}

pub(super) fn r_step2c(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_28, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_29, context) == 0 {
        return false;
    }
    env.slice_from("ουδ");
    true
}

pub(super) fn r_step2d(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_30, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_31, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ε");
    true
}

pub(super) fn r_step3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_32, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if !env.in_grouping_b(G_V, 945, 969) {
        return false;
    }
    env.slice_from("ι");
    true
}
