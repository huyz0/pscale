// Written by scripts/snowball.py from Snowball 2.2.0's greek.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_step4(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_33, context) == 0 {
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
            if !env.in_grouping_b(G_V, 945, 969) {
                break 'lab1;
            }
            env.slice_from("ικ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
    }
    env.bra = env.cursor;
    if env.find_among_b(&A_34, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ικ");
    true
}

pub(super) fn r_step5a(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    if env.eq_s_b("αγαμε") && env.cursor <= env.limit_backward {
        env.slice_from("αγαμ");
    }
    env.cursor = env.limit - v_1;
    let v_2 = env.limit - env.cursor;
    'lab1: {
        env.ket = env.cursor;
        if env.find_among_b(&A_35, context) == 0 {
            break 'lab1;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_test1 = false;
    }
    env.cursor = env.limit - v_2;
    env.ket = env.cursor;
    if !env.eq_s_b("αμε") {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_36, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("αμ");
    true
}

pub(super) fn r_step5b(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if env.find_among_b(&A_38, context) == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_test1 = false;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if env.find_among_b(&A_37, context) == 0 {
            break 'lab0;
        }
        if env.cursor > env.limit_backward {
            break 'lab0;
        }
        env.slice_from("αγαν");
    }
    env.cursor = env.limit - v_1;
    env.ket = env.cursor;
    if !env.eq_s_b("ανε") {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab1: {
        let v_2 = env.limit - env.cursor;
        'lab2: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            if !env.in_grouping_b(G_V2, 945, 969) {
                break 'lab2;
            }
            env.slice_from("αν");
            break 'lab1;
        }
        env.cursor = env.limit - v_2;
        env.ket = env.cursor;
    }
    env.bra = env.cursor;
    if env.find_among_b(&A_39, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("αν");
    true
}

pub(super) fn r_step5c(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if env.find_among_b(&A_40, context) == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_test1 = false;
    }
    env.cursor = env.limit - v_1;
    env.ket = env.cursor;
    if !env.eq_s_b("ετε") {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab1: {
        let v_2 = env.limit - env.cursor;
        'lab2: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            if !env.in_grouping_b(G_V2, 945, 969) {
                break 'lab2;
            }
            env.slice_from("ετ");
            break 'lab1;
        }
        env.cursor = env.limit - v_2;
        'lab3: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            if env.find_among_b(&A_41, context) == 0 {
                break 'lab3;
            }
            env.slice_from("ετ");
            break 'lab1;
        }
        env.cursor = env.limit - v_2;
        env.ket = env.cursor;
    }
    env.bra = env.cursor;
    if env.find_among_b(&A_42, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ετ");
    true
}

pub(super) fn r_step5d(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_43, context) == 0 {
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
            if !env.eq_s_b("αρχ") {
                break 'lab1;
            }
            if env.cursor > env.limit_backward {
                break 'lab1;
            }
            env.slice_from("οντ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if !env.eq_s_b("κρε") {
            return false;
        }
        env.slice_from("ωντ");
    }
    true
}

pub(super) fn r_step5e(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_44, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if !env.eq_s_b("ον") {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ομαστ");
    true
}

pub(super) fn r_step5f(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if !env.eq_s_b("ιεστε") {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_test1 = false;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if env.find_among_b(&A_45, context) == 0 {
            break 'lab0;
        }
        if env.cursor > env.limit_backward {
            break 'lab0;
        }
        env.slice_from("ιεστ");
    }
    env.cursor = env.limit - v_1;
    env.ket = env.cursor;
    if !env.eq_s_b("εστε") {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_46, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ιεστ");
    true
}

pub(super) fn r_step5g(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        if env.find_among_b(&A_47, context) == 0 {
            break 'lab0;
        }
        env.bra = env.cursor;
        env.slice_del();
        context.b_test1 = false;
    }
    env.cursor = env.limit - v_1;
    env.ket = env.cursor;
    if env.find_among_b(&A_50, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    'lab1: {
        let v_2 = env.limit - env.cursor;
        'lab2: {
            env.ket = env.cursor;
            env.bra = env.cursor;
            if env.find_among_b(&A_48, context) == 0 {
                break 'lab2;
            }
            env.slice_from("ηκ");
            break 'lab1;
        }
        env.cursor = env.limit - v_2;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if env.find_among_b(&A_49, context) == 0 {
            return false;
        }
        if env.cursor > env.limit_backward {
            return false;
        }
        env.slice_from("ηκ");
    }
    true
}

pub(super) fn r_step5h(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_53, context) == 0 {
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
            if env.find_among_b(&A_51, context) == 0 {
                break 'lab1;
            }
            env.slice_from("ουσ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        env.bra = env.cursor;
        if env.find_among_b(&A_52, context) == 0 {
            return false;
        }
        if env.cursor > env.limit_backward {
            return false;
        }
        env.slice_from("ουσ");
    }
    true
}

pub(super) fn r_step5i(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_56, context) == 0 {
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
            if !env.eq_s_b("κολλ") {
                break 'lab1;
            }
            env.slice_from("αγ");
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab2: {
            let v_2 = env.limit - env.cursor;
            'lab3: {
                env.ket = env.cursor;
                env.bra = env.cursor;
                let among_var = env.find_among_b(&A_54, context);
                if among_var == 0 {
                    break 'lab3;
                }
                if among_var == 1 {
                    env.slice_from("αγ");
                }
                break 'lab2;
            }
            env.cursor = env.limit - v_2;
            env.ket = env.cursor;
            env.bra = env.cursor;
            if env.find_among_b(&A_55, context) == 0 {
                return false;
            }
            if env.cursor > env.limit_backward {
                return false;
            }
            env.slice_from("αγ");
        }
    }
    true
}

pub(super) fn r_step5j(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_57, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_58, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ησ");
    true
}

pub(super) fn r_step5k(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_59, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_60, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ηστ");
    true
}

pub(super) fn r_step5l(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_61, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.b_test1 = false;
    env.ket = env.cursor;
    env.bra = env.cursor;
    if env.find_among_b(&A_62, context) == 0 {
        return false;
    }
    if env.cursor > env.limit_backward {
        return false;
    }
    env.slice_from("ουν");
    true
}
