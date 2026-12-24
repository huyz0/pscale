// Written by scripts/snowball.py from Snowball 2.2.0's hungarian.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("cs", -1, -1), w("dzs", -1, -1), w("gy", -1, -1), w("ly", -1, -1), w("ny", -1, -1), w("sz", -1, -1),
    w("ty", -1, -1), w("zs", -1, -1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("á", -1, 1), w("é", -1, 2),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("bb", -1, -1), w("cc", -1, -1), w("dd", -1, -1), w("ff", -1, -1), w("gg", -1, -1), w("jj", -1, -1),
    w("kk", -1, -1), w("ll", -1, -1), w("mm", -1, -1), w("nn", -1, -1), w("pp", -1, -1), w("rr", -1, -1),
    w("ccs", -1, -1), w("ss", -1, -1), w("zzs", -1, -1), w("tt", -1, -1), w("vv", -1, -1), w("ggy", -1, -1),
    w("lly", -1, -1), w("nny", -1, -1), w("tty", -1, -1), w("ssz", -1, -1), w("zz", -1, -1),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("al", -1, 1), w("el", -1, 1),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    w("ba", -1, -1), w("ra", -1, -1), w("be", -1, -1), w("re", -1, -1), w("ig", -1, -1), w("nak", -1, -1),
    w("nek", -1, -1), w("val", -1, -1), w("vel", -1, -1), w("ul", -1, -1), w("ből", -1, -1), w("ről", -1, -1),
    w("től", -1, -1), w("nál", -1, -1), w("nél", -1, -1), w("ból", -1, -1), w("ról", -1, -1), w("tól", -1, -1),
    w("ül", -1, -1), w("n", -1, -1), w("an", 19, -1), w("ban", 20, -1), w("en", 19, -1), w("ben", 22, -1),
    w("képpen", 22, -1), w("on", 19, -1), w("ön", 19, -1), w("képp", -1, -1), w("kor", -1, -1), w("t", -1, -1),
    w("at", 29, -1), w("et", 29, -1), w("ként", 29, -1), w("anként", 32, -1), w("enként", 32, -1), w("onként", 32, -1),
    w("ot", 29, -1), w("ért", 29, -1), w("öt", 29, -1), w("hez", -1, -1), w("hoz", -1, -1), w("höz", -1, -1),
    w("vá", -1, -1), w("vé", -1, -1),
]);

#[rustfmt::skip]
static A_5: Table<Context> = Table::new(&[
    w("án", -1, 2), w("én", -1, 1), w("ánként", -1, 2),
]);

#[rustfmt::skip]
static A_6: Table<Context> = Table::new(&[
    w("stul", -1, 1), w("astul", 0, 1), w("ástul", 0, 2), w("stül", -1, 1), w("estül", 3, 1), w("éstül", 3, 3),
]);

#[rustfmt::skip]
static A_7: Table<Context> = Table::new(&[
    w("á", -1, 1), w("é", -1, 1),
]);

#[rustfmt::skip]
static A_8: Table<Context> = Table::new(&[
    w("k", -1, 3), w("ak", 0, 3), w("ek", 0, 3), w("ok", 0, 3), w("ák", 0, 1), w("ék", 0, 2), w("ök", 0, 3),
]);

#[rustfmt::skip]
static A_9: Table<Context> = Table::new(&[
    w("éi", -1, 1), w("áéi", 0, 3), w("ééi", 0, 2), w("é", -1, 1), w("ké", 3, 1), w("aké", 4, 1), w("eké", 4, 1),
    w("oké", 4, 1), w("áké", 4, 3), w("éké", 4, 2), w("öké", 4, 1), w("éé", 3, 2),
]);

#[rustfmt::skip]
static A_10: Table<Context> = Table::new(&[
    w("a", -1, 1), w("ja", 0, 1), w("d", -1, 1), w("ad", 2, 1), w("ed", 2, 1), w("od", 2, 1), w("ád", 2, 2),
    w("éd", 2, 3), w("öd", 2, 1), w("e", -1, 1), w("je", 9, 1), w("nk", -1, 1), w("unk", 11, 1), w("ánk", 11, 2),
    w("énk", 11, 3), w("ünk", 11, 1), w("uk", -1, 1), w("juk", 16, 1), w("ájuk", 17, 2), w("ük", -1, 1),
    w("jük", 19, 1), w("éjük", 20, 3), w("m", -1, 1), w("am", 22, 1), w("em", 22, 1), w("om", 22, 1), w("ám", 22, 2),
    w("ém", 22, 3), w("o", -1, 1), w("á", -1, 2), w("é", -1, 3),
]);

#[rustfmt::skip]
static A_11: Table<Context> = Table::new(&[
    w("id", -1, 1), w("aid", 0, 1), w("jaid", 1, 1), w("eid", 0, 1), w("jeid", 3, 1), w("áid", 0, 2), w("éid", 0, 3),
    w("i", -1, 1), w("ai", 7, 1), w("jai", 8, 1), w("ei", 7, 1), w("jei", 10, 1), w("ái", 7, 2), w("éi", 7, 3),
    w("itek", -1, 1), w("eitek", 14, 1), w("jeitek", 15, 1), w("éitek", 14, 3), w("ik", -1, 1), w("aik", 18, 1),
    w("jaik", 19, 1), w("eik", 18, 1), w("jeik", 21, 1), w("áik", 18, 2), w("éik", 18, 3), w("ink", -1, 1),
    w("aink", 25, 1), w("jaink", 26, 1), w("eink", 25, 1), w("jeink", 28, 1), w("áink", 25, 2), w("éink", 25, 3),
    w("aitok", -1, 1), w("jaitok", 32, 1), w("áitok", -1, 2), w("im", -1, 1), w("aim", 35, 1), w("jaim", 36, 1),
    w("eim", 35, 1), w("jeim", 38, 1), w("áim", 35, 2), w("éim", 35, 3),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 17, 36, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1,
];

struct Context {
    i_p1: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    'lab0: {
        let v_1 = env.cursor;
        'lab1: {
            if !env.in_grouping(G_V, 97, 369) {
                break 'lab1;
            }
            'golab2: loop {
                let v_2 = env.cursor;
                if env.out_grouping(G_V, 97, 369) {
                    env.cursor = v_2;
                    break 'golab2;
                }
                env.cursor = v_2;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            'lab4: {
                let v_3 = env.cursor;
                if env.find_among(&A_0, context) != 0 {
                    break 'lab4;
                }
                env.cursor = v_3;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            context.i_p1 = env.cursor;
            break 'lab0;
        }
        env.cursor = v_1;
        if !env.out_grouping(G_V, 97, 369) {
            return false;
        }
        'golab6: loop {
            if env.in_grouping(G_V, 97, 369) {
                break 'golab6;
            }
            if env.cursor >= env.limit {
                return false;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
    }
    true
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_v_ending(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("a"),
        _ => env.slice_from("e"),
    }
    true
}

fn r_double(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.limit - env.cursor;
    if env.find_among_b(&A_2, context) == 0 {
        return false;
    }
    env.cursor = env.limit - v_1;
    true
}

fn r_undouble(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor <= env.limit_backward {
        return false;
    }
    env.previous_char();
    env.ket = env.cursor;
    if !env.hop_back(1) {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_instrum(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    if !r_double(env, context) {
        return false;
    }
    env.slice_del();
    r_undouble(env, context)
}

fn r_case(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_4, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    env.slice_del();
    r_v_ending(env, context)
}

fn r_case_special(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_5, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("e"),
        _ => env.slice_from("a"),
    }
    true
}

fn r_case_other(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_6, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("a"),
        _ => env.slice_from("e"),
    }
    true
}

fn r_factive(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_7, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    if !r_double(env, context) {
        return false;
    }
    env.slice_del();
    r_undouble(env, context)
}

fn r_plural(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_8, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("a"),
        2 => env.slice_from("e"),
        _ => env.slice_del(),
    }
    true
}

fn r_owned(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_9, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("e"),
        _ => env.slice_from("a"),
    }
    true
}

fn r_sing_owner(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_10, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("a"),
        _ => env.slice_from("e"),
    }
    true
}

fn r_plur_owner(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_11, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_del(),
        2 => env.slice_from("a"),
        _ => env.slice_from("e"),
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_p1: 0 };
    let v_1 = env.cursor;
    r_mark_regions(env, context);
    env.cursor = v_1;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_2 = env.limit - env.cursor;
    r_instrum(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    r_case(env, context);
    env.cursor = env.limit - v_3;
    let v_4 = env.limit - env.cursor;
    r_case_special(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    r_case_other(env, context);
    env.cursor = env.limit - v_5;
    let v_6 = env.limit - env.cursor;
    r_factive(env, context);
    env.cursor = env.limit - v_6;
    let v_7 = env.limit - env.cursor;
    r_owned(env, context);
    env.cursor = env.limit - v_7;
    let v_8 = env.limit - env.cursor;
    r_sing_owner(env, context);
    env.cursor = env.limit - v_8;
    let v_9 = env.limit - env.cursor;
    r_plur_owner(env, context);
    env.cursor = env.limit - v_9;
    let v_10 = env.limit - env.cursor;
    r_plural(env, context);
    env.cursor = env.limit - v_10;
    env.cursor = env.limit_backward;
    true
}
