// Written by scripts/snowball.py from Snowball 2.2.0's russian.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("вшись", -1, 1), w("ывшись", 0, 2), w("ившись", 0, 2), w("в", -1, 1), w("ыв", 3, 2), w("ив", 3, 2),
    w("вши", -1, 1), w("ывши", 6, 2), w("ивши", 6, 2),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("ему", -1, 1), w("ому", -1, 1), w("ых", -1, 1), w("их", -1, 1), w("ую", -1, 1), w("юю", -1, 1), w("ею", -1, 1),
    w("ою", -1, 1), w("яя", -1, 1), w("ая", -1, 1), w("ые", -1, 1), w("ее", -1, 1), w("ие", -1, 1), w("ое", -1, 1),
    w("ыми", -1, 1), w("ими", -1, 1), w("ый", -1, 1), w("ей", -1, 1), w("ий", -1, 1), w("ой", -1, 1), w("ым", -1, 1),
    w("ем", -1, 1), w("им", -1, 1), w("ом", -1, 1), w("его", -1, 1), w("ого", -1, 1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("вш", -1, 1), w("ывш", 0, 2), w("ивш", 0, 2), w("щ", -1, 1), w("ющ", 3, 1), w("ующ", 4, 2), w("ем", -1, 1),
    w("нн", -1, 1),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("сь", -1, 1), w("ся", -1, 1),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    w("ыт", -1, 2), w("ют", -1, 1), w("уют", 1, 2), w("ят", -1, 2), w("ет", -1, 1), w("ует", 4, 2), w("ит", -1, 2),
    w("ны", -1, 1), w("ены", 7, 2), w("ть", -1, 1), w("ыть", 9, 2), w("ить", 9, 2), w("ешь", -1, 1), w("ишь", -1, 2),
    w("ю", -1, 2), w("ую", 14, 2), w("ла", -1, 1), w("ыла", 16, 2), w("ила", 16, 2), w("на", -1, 1), w("ена", 19, 2),
    w("ете", -1, 1), w("ите", -1, 2), w("йте", -1, 1), w("уйте", 23, 2), w("ейте", 23, 2), w("ли", -1, 1),
    w("ыли", 26, 2), w("или", 26, 2), w("й", -1, 1), w("уй", 29, 2), w("ей", 29, 2), w("л", -1, 1), w("ыл", 32, 2),
    w("ил", 32, 2), w("ым", -1, 2), w("ем", -1, 1), w("им", -1, 2), w("н", -1, 1), w("ен", 38, 2), w("ло", -1, 1),
    w("ыло", 40, 2), w("ило", 40, 2), w("но", -1, 1), w("ено", 43, 2), w("нно", 43, 1),
]);

#[rustfmt::skip]
static A_5: Table<Context> = Table::new(&[
    w("у", -1, 1), w("ях", -1, 1), w("иях", 1, 1), w("ах", -1, 1), w("ы", -1, 1), w("ь", -1, 1), w("ю", -1, 1),
    w("ью", 6, 1), w("ию", 6, 1), w("я", -1, 1), w("ья", 9, 1), w("ия", 9, 1), w("а", -1, 1), w("ев", -1, 1),
    w("ов", -1, 1), w("е", -1, 1), w("ье", 15, 1), w("ие", 15, 1), w("и", -1, 1), w("еи", 18, 1), w("ии", 18, 1),
    w("ями", 18, 1), w("иями", 21, 1), w("ами", 18, 1), w("й", -1, 1), w("ей", 24, 1), w("ией", 25, 1), w("ий", 24, 1),
    w("ой", 24, 1), w("ям", -1, 1), w("иям", 29, 1), w("ам", -1, 1), w("ем", -1, 1), w("ием", 32, 1), w("ом", -1, 1),
    w("о", -1, 1),
]);

#[rustfmt::skip]
static A_6: Table<Context> = Table::new(&[
    w("ост", -1, 1), w("ость", -1, 1),
]);

#[rustfmt::skip]
static A_7: Table<Context> = Table::new(&[
    w("ейш", -1, 1), w("ь", -1, 3), w("ейше", -1, 1), w("н", -1, 2),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    33, 65, 8, 232,
];

struct Context {
    i_p2: i32,
    i_pv: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'golab1: loop {
            if env.in_grouping(G_V, 1072, 1103) {
                break 'golab1;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_pv = env.cursor;
        'golab3: loop {
            if env.out_grouping(G_V, 1072, 1103) {
                break 'golab3;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab5: loop {
            if env.in_grouping(G_V, 1072, 1103) {
                break 'golab5;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab7: loop {
            if env.out_grouping(G_V, 1072, 1103) {
                break 'golab7;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_p2 = env.cursor;
    }
    env.cursor = v_1;
    true
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_perfective_gerund(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_0, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            'lab0: {
                let v_1 = env.limit - env.cursor;
                if env.eq_s_b("а") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !env.eq_s_b("я") {
                    return false;
                }
            }
            env.slice_del();
        }
        _ => env.slice_del(),
    }
    true
}

fn r_adjective(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_adjectival(env: &mut Env, context: &mut Context) -> bool {
    if !r_adjective(env, context) {
        return false;
    }
    let v_1 = env.limit - env.cursor;
    'lab0: {
        env.ket = env.cursor;
        let among_var = env.find_among_b(&A_2, context);
        if among_var == 0 {
            env.cursor = env.limit - v_1;
            break 'lab0;
        }
        env.bra = env.cursor;
        match among_var {
            1 => {
                'lab1: {
                    let v_2 = env.limit - env.cursor;
                    if env.eq_s_b("а") {
                        break 'lab1;
                    }
                    env.cursor = env.limit - v_2;
                    if !env.eq_s_b("я") {
                        env.cursor = env.limit - v_1;
                        break 'lab0;
                    }
                }
                env.slice_del();
            }
            _ => env.slice_del(),
        }
    }
    true
}

fn r_reflexive(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_verb(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            'lab0: {
                let v_1 = env.limit - env.cursor;
                if env.eq_s_b("а") {
                    break 'lab0;
                }
                env.cursor = env.limit - v_1;
                if !env.eq_s_b("я") {
                    return false;
                }
            }
            env.slice_del();
        }
        _ => env.slice_del(),
    }
    true
}

fn r_noun(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_5, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_derivational(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_6, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r2(env, context) {
        return false;
    }
    env.slice_del();
    true
}

fn r_tidy_up(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_7, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            env.slice_del();
            env.ket = env.cursor;
            if !env.eq_s_b("н") {
                return false;
            }
            env.bra = env.cursor;
            if !env.eq_s_b("н") {
                return false;
            }
            env.slice_del();
        }
        2 => {
            if !env.eq_s_b("н") {
                return false;
            }
            env.slice_del();
        }
        _ => env.slice_del(),
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_p2: 0, i_pv: 0 };
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        'lab2: {
            'golab3: loop {
                let v_3 = env.cursor;
                'lab4: {
                    env.bra = env.cursor;
                    if !env.eq_s("ё") {
                        break 'lab4;
                    }
                    env.ket = env.cursor;
                    env.cursor = v_3;
                    break 'golab3;
                }
                env.cursor = v_3;
                if env.cursor >= env.limit {
                    break 'lab2;
                }
                env.next_char();
            }
            env.slice_from("е");
            continue 'replab1;
        }
        env.cursor = v_2;
        break 'replab1;
    }
    env.cursor = v_1;
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    if env.cursor < context.i_pv {
        return false;
    }
    let v_6 = env.limit_backward;
    env.limit_backward = context.i_pv;
    let v_7 = env.limit - env.cursor;
    'lab5: {
        'lab6: {
            let v_8 = env.limit - env.cursor;
            if r_perfective_gerund(env, context) {
                break 'lab6;
            }
            env.cursor = env.limit - v_8;
            let v_9 = env.limit - env.cursor;
            'lab8: {
                if !r_reflexive(env, context) {
                    env.cursor = env.limit - v_9;
                    break 'lab8;
                }
            }
            'lab9: {
                let v_10 = env.limit - env.cursor;
                if r_adjectival(env, context) {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if r_verb(env, context) {
                    break 'lab9;
                }
                env.cursor = env.limit - v_10;
                if !r_noun(env, context) {
                    break 'lab5;
                }
            }
        }
    }
    env.cursor = env.limit - v_7;
    let v_11 = env.limit - env.cursor;
    'lab12: {
        env.ket = env.cursor;
        if !env.eq_s_b("и") {
            env.cursor = env.limit - v_11;
            break 'lab12;
        }
        env.bra = env.cursor;
        env.slice_del();
    }
    let v_12 = env.limit - env.cursor;
    r_derivational(env, context);
    env.cursor = env.limit - v_12;
    let v_13 = env.limit - env.cursor;
    r_tidy_up(env, context);
    env.cursor = env.limit - v_13;
    env.limit_backward = v_6;
    env.cursor = env.limit_backward;
    true
}
