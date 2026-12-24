// Written by scripts/snowball.py from Snowball 2.2.0's indonesian.sbl.
use crate::stem::env::{Env, Table, tested, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("kah", -1, 1), w("lah", -1, 1), w("pun", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("nya", -1, 1), w("ku", -1, 1), w("mu", -1, 1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    tested("i", -1, 1, r_suffix_i_ok), tested("an", -1, 1, r_suffix_an_ok), tested("kan", 1, 1, r_suffix_kan_ok),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("di", -1, 1), w("ke", -1, 2), w("me", -1, 1), w("mem", 2, 5), w("men", 2, 1), w("meng", 4, 1),
    tested("meny", 4, 3, r_vowel), w("pem", -1, 6), w("pen", -1, 2), w("peng", 8, 2), tested("peny", 8, 4, r_vowel),
    w("ter", -1, 1),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    tested("be", -1, 3, r_ker), w("belajar", 0, 4), w("ber", 0, 3), w("pe", -1, 1), w("pelajar", 3, 2), w("per", 3, 1),
]);

#[rustfmt::skip]
static G_VOWEL: &[u8] = &[
    17, 65, 16,
];

struct Context {
    i_prefix: i32,
    i_measure: i32,
}

fn r_remove_particle(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_0, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.i_measure -= 1;
    true
}

fn r_remove_possessive_pronoun(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.i_measure -= 1;
    true
}

fn r_suffix_kan_ok(env: &mut Env, context: &mut Context) -> bool {
    if !(context.i_prefix != 3) {
        return false;
    }
    context.i_prefix != 2
}

fn r_suffix_an_ok(env: &mut Env, context: &mut Context) -> bool {
    context.i_prefix != 1
}

fn r_suffix_i_ok(env: &mut Env, context: &mut Context) -> bool {
    if !(context.i_prefix <= 2) {
        return false;
    }
    let v_1 = env.limit - env.cursor;
    if env.eq_s_b("s") {
        return false;
    }
    env.cursor = env.limit - v_1;
    true
}

fn r_remove_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_2, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    context.i_measure -= 1;
    true
}

fn r_vowel(env: &mut Env, context: &mut Context) -> bool {
    env.in_grouping(G_VOWEL, 97, 117)
}

fn r_ker(env: &mut Env, context: &mut Context) -> bool {
    if !env.out_grouping(G_VOWEL, 97, 117) {
        return false;
    }
    env.eq_s("er")
}

fn r_remove_first_order_prefix(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            env.slice_del();
            context.i_prefix = 1;
            context.i_measure -= 1;
        }
        2 => {
            env.slice_del();
            context.i_prefix = 3;
            context.i_measure -= 1;
        }
        3 => {
            context.i_prefix = 1;
            env.slice_from("s");
            context.i_measure -= 1;
        }
        4 => {
            context.i_prefix = 3;
            env.slice_from("s");
            context.i_measure -= 1;
        }
        5 => {
            context.i_prefix = 1;
            context.i_measure -= 1;
            'lab0: {
                let v_1 = env.cursor;
                'lab1: {
                    let v_2 = env.cursor;
                    if !env.in_grouping(G_VOWEL, 97, 117) {
                        break 'lab1;
                    }
                    env.cursor = v_2;
                    env.slice_from("p");
                    break 'lab0;
                }
                env.cursor = v_1;
                env.slice_del();
            }
        }
        _ => {
            context.i_prefix = 3;
            context.i_measure -= 1;
            'lab2: {
                let v_3 = env.cursor;
                'lab3: {
                    let v_4 = env.cursor;
                    if !env.in_grouping(G_VOWEL, 97, 117) {
                        break 'lab3;
                    }
                    env.cursor = v_4;
                    env.slice_from("p");
                    break 'lab2;
                }
                env.cursor = v_3;
                env.slice_del();
            }
        }
    }
    true
}

fn r_remove_second_order_prefix(env: &mut Env, context: &mut Context) -> bool {
    env.bra = env.cursor;
    let among_var = env.find_among(&A_4, context);
    if among_var == 0 {
        return false;
    }
    env.ket = env.cursor;
    match among_var {
        1 => {
            env.slice_del();
            context.i_prefix = 2;
            context.i_measure -= 1;
        }
        2 => {
            env.slice_from("ajar");
            context.i_measure -= 1;
        }
        3 => {
            env.slice_del();
            context.i_prefix = 4;
            context.i_measure -= 1;
        }
        _ => {
            env.slice_from("ajar");
            context.i_prefix = 4;
            context.i_measure -= 1;
        }
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_prefix: 0,
        i_measure: 0,
    };
    context.i_measure = 0;
    let v_1 = env.cursor;
    'replab1: loop {
        let v_2 = env.cursor;
        'lab2: {
            'golab3: loop {
                if env.in_grouping(G_VOWEL, 97, 117) {
                    break 'golab3;
                }
                if env.cursor >= env.limit {
                    break 'lab2;
                }
                env.next_char();
            }
            context.i_measure += 1;
            continue 'replab1;
        }
        env.cursor = v_2;
        break 'replab1;
    }
    env.cursor = v_1;
    if !(context.i_measure > 2) {
        return false;
    }
    context.i_prefix = 0;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_4 = env.limit - env.cursor;
    r_remove_particle(env, context);
    env.cursor = env.limit - v_4;
    if !(context.i_measure > 2) {
        return false;
    }
    let v_5 = env.limit - env.cursor;
    r_remove_possessive_pronoun(env, context);
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    if !(context.i_measure > 2) {
        return false;
    }
    'lab5: {
        let v_6 = env.cursor;
        'lab6: {
            let v_7 = env.cursor;
            if !r_remove_first_order_prefix(env, context) {
                break 'lab6;
            }
            let v_8 = env.cursor;
            'lab7: {
                let v_9 = env.cursor;
                if !(context.i_measure > 2) {
                    break 'lab7;
                }
                env.limit_backward = env.cursor;
                env.cursor = env.limit;
                if !r_remove_suffix(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit_backward;
                env.cursor = v_9;
                if !(context.i_measure > 2) {
                    break 'lab7;
                }
                if !r_remove_second_order_prefix(env, context) {
                    break 'lab7;
                }
            }
            env.cursor = v_8;
            env.cursor = v_7;
            break 'lab5;
        }
        env.cursor = v_6;
        let v_10 = env.cursor;
        r_remove_second_order_prefix(env, context);
        env.cursor = v_10;
        let v_11 = env.cursor;
        'lab8: {
            if !(context.i_measure > 2) {
                break 'lab8;
            }
            env.limit_backward = env.cursor;
            env.cursor = env.limit;
            if !r_remove_suffix(env, context) {
                break 'lab8;
            }
            env.cursor = env.limit_backward;
        }
        env.cursor = v_11;
    }
    true
}
