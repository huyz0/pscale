// Written by scripts/snowball.py from Snowball 2.2.0's turkish.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_check_vowel_harmony(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'golab0: loop {
        let v_2 = env.limit - env.cursor;
        if env.in_grouping_b(G_VOWEL, 97, 305) {
            env.cursor = env.limit - v_2;
            break 'golab0;
        }
        env.cursor = env.limit - v_2;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
    }
    'lab2: {
        let v_3 = env.limit - env.cursor;
        'lab3: {
            if !env.eq_s_b("a") {
                break 'lab3;
            }
            'golab4: loop {
                let v_4 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL1, 97, 305) {
                    env.cursor = env.limit - v_4;
                    break 'golab4;
                }
                env.cursor = env.limit - v_4;
                if env.cursor <= env.limit_backward {
                    break 'lab3;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab6: {
            if !env.eq_s_b("e") {
                break 'lab6;
            }
            'golab7: loop {
                let v_5 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL2, 101, 252) {
                    env.cursor = env.limit - v_5;
                    break 'golab7;
                }
                env.cursor = env.limit - v_5;
                if env.cursor <= env.limit_backward {
                    break 'lab6;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab9: {
            if !env.eq_s_b("ı") {
                break 'lab9;
            }
            'golab10: loop {
                let v_6 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL3, 97, 305) {
                    env.cursor = env.limit - v_6;
                    break 'golab10;
                }
                env.cursor = env.limit - v_6;
                if env.cursor <= env.limit_backward {
                    break 'lab9;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab12: {
            if !env.eq_s_b("i") {
                break 'lab12;
            }
            'golab13: loop {
                let v_7 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL4, 101, 105) {
                    env.cursor = env.limit - v_7;
                    break 'golab13;
                }
                env.cursor = env.limit - v_7;
                if env.cursor <= env.limit_backward {
                    break 'lab12;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab15: {
            if !env.eq_s_b("o") {
                break 'lab15;
            }
            'golab16: loop {
                let v_8 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL5, 111, 117) {
                    env.cursor = env.limit - v_8;
                    break 'golab16;
                }
                env.cursor = env.limit - v_8;
                if env.cursor <= env.limit_backward {
                    break 'lab15;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab18: {
            if !env.eq_s_b("ö") {
                break 'lab18;
            }
            'golab19: loop {
                let v_9 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL6, 246, 252) {
                    env.cursor = env.limit - v_9;
                    break 'golab19;
                }
                env.cursor = env.limit - v_9;
                if env.cursor <= env.limit_backward {
                    break 'lab18;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        'lab21: {
            if !env.eq_s_b("u") {
                break 'lab21;
            }
            'golab22: loop {
                let v_10 = env.limit - env.cursor;
                if env.in_grouping_b(G_VOWEL5, 111, 117) {
                    env.cursor = env.limit - v_10;
                    break 'golab22;
                }
                env.cursor = env.limit - v_10;
                if env.cursor <= env.limit_backward {
                    break 'lab21;
                }
                env.previous_char();
            }
            break 'lab2;
        }
        env.cursor = env.limit - v_3;
        if !env.eq_s_b("ü") {
            return false;
        }
        'golab24: loop {
            let v_11 = env.limit - env.cursor;
            if env.in_grouping_b(G_VOWEL6, 246, 252) {
                env.cursor = env.limit - v_11;
                break 'golab24;
            }
            env.cursor = env.limit - v_11;
            if env.cursor <= env.limit_backward {
                return false;
            }
            env.previous_char();
        }
    }
    env.cursor = env.limit - v_1;
    true
}

pub(super) fn r_mark_suffix_with_optional_n_consonant(
    env: &mut Env,
    context: &mut Context,
) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            if !env.eq_s_b("n") {
                break 'lab1;
            }
            let v_2 = env.limit - env.cursor;
            if !env.in_grouping_b(G_VOWEL, 97, 305) {
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_3 = env.limit - env.cursor;
        'lab2: {
            let v_4 = env.limit - env.cursor;
            if !env.eq_s_b("n") {
                break 'lab2;
            }
            env.cursor = env.limit - v_4;
            return false;
        }
        env.cursor = env.limit - v_3;
        let v_5 = env.limit - env.cursor;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
        if !env.in_grouping_b(G_VOWEL, 97, 305) {
            return false;
        }
        env.cursor = env.limit - v_5;
    }
    true
}

pub(super) fn r_mark_suffix_with_optional_s_consonant(
    env: &mut Env,
    context: &mut Context,
) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            if !env.eq_s_b("s") {
                break 'lab1;
            }
            let v_2 = env.limit - env.cursor;
            if !env.in_grouping_b(G_VOWEL, 97, 305) {
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_3 = env.limit - env.cursor;
        'lab2: {
            let v_4 = env.limit - env.cursor;
            if !env.eq_s_b("s") {
                break 'lab2;
            }
            env.cursor = env.limit - v_4;
            return false;
        }
        env.cursor = env.limit - v_3;
        let v_5 = env.limit - env.cursor;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
        if !env.in_grouping_b(G_VOWEL, 97, 305) {
            return false;
        }
        env.cursor = env.limit - v_5;
    }
    true
}

pub(super) fn r_mark_suffix_with_optional_y_consonant(
    env: &mut Env,
    context: &mut Context,
) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            if !env.eq_s_b("y") {
                break 'lab1;
            }
            let v_2 = env.limit - env.cursor;
            if !env.in_grouping_b(G_VOWEL, 97, 305) {
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_3 = env.limit - env.cursor;
        'lab2: {
            let v_4 = env.limit - env.cursor;
            if !env.eq_s_b("y") {
                break 'lab2;
            }
            env.cursor = env.limit - v_4;
            return false;
        }
        env.cursor = env.limit - v_3;
        let v_5 = env.limit - env.cursor;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
        if !env.in_grouping_b(G_VOWEL, 97, 305) {
            return false;
        }
        env.cursor = env.limit - v_5;
    }
    true
}

pub(super) fn r_mark_suffix_with_optional_u_vowel(env: &mut Env, context: &mut Context) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            if !env.in_grouping_b(G_U, 105, 305) {
                break 'lab1;
            }
            let v_2 = env.limit - env.cursor;
            if !env.out_grouping_b(G_VOWEL, 97, 305) {
                break 'lab1;
            }
            env.cursor = env.limit - v_2;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        let v_3 = env.limit - env.cursor;
        'lab2: {
            let v_4 = env.limit - env.cursor;
            if !env.in_grouping_b(G_U, 105, 305) {
                break 'lab2;
            }
            env.cursor = env.limit - v_4;
            return false;
        }
        env.cursor = env.limit - v_3;
        let v_5 = env.limit - env.cursor;
        if env.cursor <= env.limit_backward {
            return false;
        }
        env.previous_char();
        if !env.out_grouping_b(G_VOWEL, 97, 305) {
            return false;
        }
        env.cursor = env.limit - v_5;
    }
    true
}

pub(super) fn r_mark_possessives(env: &mut Env, context: &mut Context) -> bool {
    if env.find_among_b(&A_0, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_u_vowel(env, context)
}

pub(super) fn r_mark_su(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if !env.in_grouping_b(G_U, 105, 305) {
        return false;
    }
    r_mark_suffix_with_optional_s_consonant(env, context)
}

pub(super) fn r_mark_lari(env: &mut Env, context: &mut Context) -> bool {
    env.find_among_b(&A_1, context) != 0
}

pub(super) fn r_mark_yu(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if !env.in_grouping_b(G_U, 105, 305) {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_nu(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_2, context) != 0
}

pub(super) fn r_mark_nun(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_n_consonant(env, context)
}

pub(super) fn r_mark_ya(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_4, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_na(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_5, context) != 0
}

pub(super) fn r_mark_da(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_6, context) != 0
}

pub(super) fn r_mark_nda(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_7, context) != 0
}

pub(super) fn r_mark_dan(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_8, context) != 0
}

pub(super) fn r_mark_ndan(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_9, context) != 0
}

pub(super) fn r_mark_yla(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_10, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_ki(env: &mut Env, context: &mut Context) -> bool {
    env.eq_s_b("ki")
}

pub(super) fn r_mark_nca(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_11, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_n_consonant(env, context)
}

pub(super) fn r_mark_yum(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_12, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_sun(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_13, context) != 0
}
