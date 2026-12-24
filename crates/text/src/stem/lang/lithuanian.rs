// Written by scripts/snowball.py from Snowball 2.2.0's lithuanian.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("a", -1, -1), w("ia", 0, -1), w("eria", 1, -1), w("osna", 0, -1), w("iosna", 3, -1), w("uosna", 3, -1),
    w("iuosna", 5, -1), w("ysna", 0, -1), w("ėsna", 0, -1), w("e", -1, -1), w("ie", 9, -1), w("enie", 10, -1),
    w("erie", 10, -1), w("oje", 9, -1), w("ioje", 13, -1), w("uje", 9, -1), w("iuje", 15, -1), w("yje", 9, -1),
    w("enyje", 17, -1), w("eryje", 17, -1), w("ėje", 9, -1), w("ame", 9, -1), w("iame", 21, -1), w("sime", 9, -1),
    w("ome", 9, -1), w("ėme", 9, -1), w("tumėme", 25, -1), w("ose", 9, -1), w("iose", 27, -1), w("uose", 27, -1),
    w("iuose", 29, -1), w("yse", 9, -1), w("enyse", 31, -1), w("eryse", 31, -1), w("ėse", 9, -1), w("ate", 9, -1),
    w("iate", 35, -1), w("ite", 9, -1), w("kite", 37, -1), w("site", 37, -1), w("ote", 9, -1), w("tute", 9, -1),
    w("ėte", 9, -1), w("tumėte", 42, -1), w("i", -1, -1), w("ai", 44, -1), w("iai", 45, -1), w("eriai", 46, -1),
    w("ei", 44, -1), w("tumei", 48, -1), w("ki", 44, -1), w("imi", 44, -1), w("erimi", 51, -1), w("umi", 44, -1),
    w("iumi", 53, -1), w("si", 44, -1), w("asi", 55, -1), w("iasi", 56, -1), w("esi", 55, -1), w("iesi", 58, -1),
    w("siesi", 59, -1), w("isi", 55, -1), w("aisi", 61, -1), w("eisi", 61, -1), w("tumeisi", 63, -1), w("uisi", 61, -1),
    w("osi", 55, -1), w("ėjosi", 66, -1), w("uosi", 66, -1), w("iuosi", 68, -1), w("siuosi", 69, -1), w("usi", 55, -1),
    w("ausi", 71, -1), w("čiausi", 72, -1), w("ąsi", 55, -1), w("ėsi", 55, -1), w("ųsi", 55, -1), w("tųsi", 76, -1),
    w("ti", 44, -1), w("enti", 78, -1), w("inti", 78, -1), w("oti", 78, -1), w("ioti", 81, -1), w("uoti", 81, -1),
    w("iuoti", 83, -1), w("auti", 78, -1), w("iauti", 85, -1), w("yti", 78, -1), w("ėti", 78, -1), w("telėti", 88, -1),
    w("inėti", 88, -1), w("terėti", 88, -1), w("ui", 44, -1), w("iui", 92, -1), w("eniui", 93, -1), w("oj", -1, -1),
    w("ėj", -1, -1), w("k", -1, -1), w("am", -1, -1), w("iam", 98, -1), w("iem", -1, -1), w("im", -1, -1),
    w("sim", 101, -1), w("om", -1, -1), w("tum", -1, -1), w("ėm", -1, -1), w("tumėm", 105, -1), w("an", -1, -1),
    w("on", -1, -1), w("ion", 108, -1), w("un", -1, -1), w("iun", 110, -1), w("ėn", -1, -1), w("o", -1, -1),
    w("io", 113, -1), w("enio", 114, -1), w("ėjo", 113, -1), w("uo", 113, -1), w("s", -1, -1), w("as", 118, -1),
    w("ias", 119, -1), w("es", 118, -1), w("ies", 121, -1), w("is", 118, -1), w("ais", 123, -1), w("iais", 124, -1),
    w("tumeis", 123, -1), w("imis", 123, -1), w("enimis", 127, -1), w("omis", 123, -1), w("iomis", 129, -1),
    w("umis", 123, -1), w("ėmis", 123, -1), w("enis", 123, -1), w("asis", 123, -1), w("ysis", 123, -1),
    w("ams", 118, -1), w("iams", 136, -1), w("iems", 118, -1), w("ims", 118, -1), w("enims", 139, -1),
    w("erims", 139, -1), w("oms", 118, -1), w("ioms", 142, -1), w("ums", 118, -1), w("ėms", 118, -1), w("ens", 118, -1),
    w("os", 118, -1), w("ios", 147, -1), w("uos", 147, -1), w("iuos", 149, -1), w("ers", 118, -1), w("us", 118, -1),
    w("aus", 152, -1), w("iaus", 153, -1), w("ius", 152, -1), w("ys", 118, -1), w("enys", 156, -1), w("erys", 156, -1),
    w("ąs", 118, -1), w("iąs", 159, -1), w("ės", 118, -1), w("amės", 161, -1), w("iamės", 162, -1), w("imės", 161, -1),
    w("kimės", 164, -1), w("simės", 164, -1), w("omės", 161, -1), w("ėmės", 161, -1), w("tumėmės", 168, -1),
    w("atės", 161, -1), w("iatės", 170, -1), w("sitės", 161, -1), w("otės", 161, -1), w("ėtės", 161, -1),
    w("tumėtės", 174, -1), w("ūs", 118, -1), w("įs", 118, -1), w("tųs", 118, -1), w("at", -1, -1), w("iat", 179, -1),
    w("it", -1, -1), w("sit", 181, -1), w("ot", -1, -1), w("ėt", -1, -1), w("tumėt", 184, -1), w("u", -1, -1),
    w("au", 186, -1), w("iau", 187, -1), w("čiau", 188, -1), w("iu", 186, -1), w("eniu", 190, -1), w("siu", 190, -1),
    w("y", -1, -1), w("ą", -1, -1), w("ią", 194, -1), w("ė", -1, -1), w("ę", -1, -1), w("į", -1, -1), w("enį", 198, -1),
    w("erį", 198, -1), w("ų", -1, -1), w("ių", 201, -1), w("erų", 201, -1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("ing", -1, -1), w("aj", -1, -1), w("iaj", 1, -1), w("iej", -1, -1), w("oj", -1, -1), w("ioj", 4, -1),
    w("uoj", 4, -1), w("iuoj", 6, -1), w("auj", -1, -1), w("ąj", -1, -1), w("iąj", 9, -1), w("ėj", -1, -1),
    w("ųj", -1, -1), w("iųj", 12, -1), w("ok", -1, -1), w("iok", 14, -1), w("iuk", -1, -1), w("uliuk", 16, -1),
    w("učiuk", 16, -1), w("išk", -1, -1), w("iul", -1, -1), w("yl", -1, -1), w("ėl", -1, -1), w("am", -1, -1),
    w("dam", 23, -1), w("jam", 23, -1), w("zgan", -1, -1), w("ain", -1, -1), w("esn", -1, -1), w("op", -1, -1),
    w("iop", 29, -1), w("ias", -1, -1), w("ies", -1, -1), w("ais", -1, -1), w("iais", 33, -1), w("os", -1, -1),
    w("ios", 35, -1), w("uos", 35, -1), w("iuos", 37, -1), w("aus", -1, -1), w("iaus", 39, -1), w("ąs", -1, -1),
    w("iąs", 41, -1), w("ęs", -1, -1), w("utėait", -1, -1), w("ant", -1, -1), w("iant", 45, -1), w("siant", 46, -1),
    w("int", -1, -1), w("ot", -1, -1), w("uot", 49, -1), w("iuot", 50, -1), w("yt", -1, -1), w("ėt", -1, -1),
    w("ykšt", -1, -1), w("iau", -1, -1), w("dav", -1, -1), w("sv", -1, -1), w("šv", -1, -1), w("ykšč", -1, -1),
    w("ę", -1, -1), w("ėję", 60, -1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("ojime", -1, 7), w("ėjime", -1, 3), w("avime", -1, 6), w("okate", -1, 8), w("aite", -1, 1), w("uote", -1, 2),
    w("asius", -1, 5), w("okatės", -1, 8), w("aitės", -1, 1), w("uotės", -1, 2), w("esiu", -1, 4),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("č", -1, 1), w("dž", -1, 2),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    w("gd", -1, 1),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 64, 1, 0, 64, 0, 0, 0, 0, 0, 0, 0, 4, 4,
];

struct Context {
    i_p1: i32,
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_step1(env: &mut Env, context: &mut Context) -> bool {
    if env.cursor < context.i_p1 {
        return false;
    }
    let v_2 = env.limit_backward;
    env.limit_backward = context.i_p1;
    env.ket = env.cursor;
    if env.find_among_b(&A_0, context) == 0 {
        env.limit_backward = v_2;
        return false;
    }
    env.bra = env.cursor;
    env.limit_backward = v_2;
    if !r_r1(env, context) {
        return false;
    }
    env.slice_del();
    true
}

fn r_step2(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            if env.cursor < context.i_p1 {
                break 'lab1;
            }
            let v_3 = env.limit_backward;
            env.limit_backward = context.i_p1;
            env.ket = env.cursor;
            if env.find_among_b(&A_1, context) == 0 {
                env.limit_backward = v_3;
                break 'lab1;
            }
            env.bra = env.cursor;
            env.limit_backward = v_3;
            env.slice_del();
            continue 'replab0;
        }
        env.cursor = env.limit - v_1;
        break 'replab0;
    }
    true
}

fn r_fix_conflicts(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("aitė"),
        2 => env.slice_from("uotė"),
        3 => env.slice_from("ėjimas"),
        4 => env.slice_from("esys"),
        5 => env.slice_from("asys"),
        6 => env.slice_from("avimas"),
        7 => env.slice_from("ojimas"),
        _ => env.slice_from("okatė"),
    }
    true
}

fn r_fix_chdz(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("t"),
        _ => env.slice_from("d"),
    }
    true
}

fn r_fix_gd(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_4, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_from("g");
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_p1: 0 };
    context.i_p1 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        let v_2 = env.cursor;
        'lab1: {
            let v_3 = env.cursor;
            if !env.eq_s("a") {
                env.cursor = v_2;
                break 'lab1;
            }
            env.cursor = v_3;
            if env.chars() <= 6 {
                env.cursor = v_2;
                break 'lab1;
            }
            if !env.hop(1) {
                env.cursor = v_2;
                break 'lab1;
            }
        }
        'golab2: loop {
            if env.in_grouping(G_V, 97, 371) {
                break 'golab2;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab4: loop {
            if env.out_grouping(G_V, 97, 371) {
                break 'golab4;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
    }
    env.cursor = v_1;
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_6 = env.limit - env.cursor;
    r_fix_conflicts(env, context);
    env.cursor = env.limit - v_6;
    let v_7 = env.limit - env.cursor;
    r_step1(env, context);
    env.cursor = env.limit - v_7;
    let v_8 = env.limit - env.cursor;
    r_fix_chdz(env, context);
    env.cursor = env.limit - v_8;
    let v_9 = env.limit - env.cursor;
    r_step2(env, context);
    env.cursor = env.limit - v_9;
    let v_10 = env.limit - env.cursor;
    r_fix_chdz(env, context);
    env.cursor = env.limit - v_10;
    let v_11 = env.limit - env.cursor;
    r_fix_gd(env, context);
    env.cursor = env.limit - v_11;
    env.cursor = env.limit_backward;
    true
}
