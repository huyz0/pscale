// Written by scripts/snowball.py from Snowball 2.2.0's basque.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("idea", -1, 1), w("bidea", 0, 1), w("kidea", 0, 1), w("pidea", 0, 1), w("kundea", -1, 1), w("galea", -1, 1),
    w("tailea", -1, 1), w("tzailea", -1, 1), w("gunea", -1, 1), w("kunea", -1, 1), w("tzaga", -1, 1), w("gaia", -1, 1),
    w("aldia", -1, 1), w("taldia", 12, 1), w("karia", -1, 1), w("garria", -1, 2), w("karria", -1, 1), w("ka", -1, 1),
    w("tzaka", 17, 1), w("la", -1, 1), w("mena", -1, 1), w("pena", -1, 1), w("kina", -1, 1), w("ezina", -1, 1),
    w("tezina", 23, 1), w("kuna", -1, 1), w("tuna", -1, 1), w("kizuna", -1, 1), w("era", -1, 1), w("bera", 28, 1),
    w("arabera", 29, 4), w("kera", 28, 1), w("pera", 28, 1), w("orra", -1, 1), w("korra", 33, 1), w("dura", -1, 1),
    w("gura", -1, 1), w("kura", -1, 1), w("tura", -1, 1), w("eta", -1, 1), w("keta", 39, 1), w("gailua", -1, 1),
    w("eza", -1, 1), w("erreza", 42, 1), w("tza", -1, 2), w("gaitza", 44, 1), w("kaitza", 44, 1), w("kuntza", 44, 1),
    w("ide", -1, 1), w("bide", 48, 1), w("kide", 48, 1), w("pide", 48, 1), w("kunde", -1, 1), w("tzake", -1, 1),
    w("tzeke", -1, 1), w("le", -1, 1), w("gale", 55, 1), w("taile", 55, 1), w("tzaile", 55, 1), w("gune", -1, 1),
    w("kune", -1, 1), w("tze", -1, 1), w("atze", 61, 1), w("gai", -1, 1), w("aldi", -1, 1), w("taldi", 64, 1),
    w("ki", -1, 1), w("ari", -1, 1), w("kari", 67, 1), w("lari", 67, 1), w("tari", 67, 1), w("etari", 70, 1),
    w("garri", -1, 2), w("karri", -1, 1), w("arazi", -1, 1), w("tarazi", 74, 1), w("an", -1, 1), w("ean", 76, 1),
    w("rean", 77, 1), w("kan", 76, 1), w("etan", 76, 1), w("atseden", -1, 3), w("men", -1, 1), w("pen", -1, 1),
    w("kin", -1, 1), w("rekin", 84, 1), w("ezin", -1, 1), w("tezin", 86, 1), w("tun", -1, 1), w("kizun", -1, 1),
    w("go", -1, 1), w("ago", 90, 1), w("tio", -1, 1), w("dako", -1, 1), w("or", -1, 1), w("kor", 94, 1),
    w("tzat", -1, 1), w("du", -1, 1), w("gailu", -1, 1), w("tu", -1, 1), w("atu", 99, 1), w("aldatu", 100, 1),
    w("tatu", 100, 1), w("baditu", 99, 5), w("ez", -1, 1), w("errez", 104, 1), w("tzez", 104, 1), w("gaitz", -1, 1),
    w("kaitz", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("ada", -1, 1), w("kada", 0, 1), w("anda", -1, 1), w("denda", -1, 1), w("gabea", -1, 1), w("kabea", -1, 1),
    w("aldea", -1, 1), w("kaldea", 6, 1), w("taldea", 6, 1), w("ordea", -1, 1), w("zalea", -1, 1), w("tzalea", 10, 1),
    w("gilea", -1, 1), w("emea", -1, 1), w("kumea", -1, 1), w("nea", -1, 1), w("enea", 15, 1), w("zionea", 15, 1),
    w("unea", 15, 1), w("gunea", 18, 1), w("pea", -1, 1), w("aurrea", -1, 1), w("tea", -1, 1), w("kotea", 22, 1),
    w("artea", 22, 1), w("ostea", 22, 1), w("etxea", -1, 1), w("ga", -1, 1), w("anga", 27, 1), w("gaia", -1, 1),
    w("aldia", -1, 1), w("taldia", 30, 1), w("handia", -1, 1), w("mendia", -1, 1), w("geia", -1, 1), w("egia", -1, 1),
    w("degia", 35, 1), w("tegia", 35, 1), w("nahia", -1, 1), w("ohia", -1, 1), w("kia", -1, 1), w("tokia", 40, 1),
    w("oia", -1, 1), w("koia", 42, 1), w("aria", -1, 1), w("karia", 44, 1), w("laria", 44, 1), w("taria", 44, 1),
    w("eria", -1, 1), w("keria", 48, 1), w("teria", 48, 1), w("garria", -1, 2), w("larria", -1, 1), w("kirria", -1, 1),
    w("duria", -1, 1), w("asia", -1, 1), w("tia", -1, 1), w("ezia", -1, 1), w("bizia", -1, 1), w("ontzia", -1, 1),
    w("ka", -1, 1), w("joka", 60, 3), w("aurka", 60, 10), w("ska", 60, 1), w("xka", 60, 1), w("zka", 60, 1),
    w("gibela", -1, 1), w("gela", -1, 1), w("kaila", -1, 1), w("skila", -1, 1), w("tila", -1, 1), w("ola", -1, 1),
    w("na", -1, 1), w("kana", 72, 1), w("ena", 72, 1), w("garrena", 74, 1), w("gerrena", 74, 1), w("urrena", 74, 1),
    w("zaina", 72, 1), w("tzaina", 78, 1), w("kina", 72, 1), w("mina", 72, 1), w("garna", 72, 1), w("una", 72, 1),
    w("duna", 83, 1), w("asuna", 83, 1), w("tasuna", 85, 1), w("ondoa", -1, 1), w("kondoa", 87, 1), w("ngoa", -1, 1),
    w("zioa", -1, 1), w("koa", -1, 1), w("takoa", 91, 1), w("zkoa", 91, 1), w("noa", -1, 1), w("zinoa", 94, 1),
    w("aroa", -1, 1), w("taroa", 96, 1), w("zaroa", 96, 1), w("eroa", -1, 1), w("oroa", -1, 1), w("osoa", -1, 1),
    w("toa", -1, 1), w("ttoa", 102, 1), w("ztoa", 102, 1), w("txoa", -1, 1), w("tzoa", -1, 1), w("ñoa", -1, 1),
    w("ra", -1, 1), w("ara", 108, 1), w("dara", 109, 1), w("liara", 109, 1), w("tiara", 109, 1), w("tara", 109, 1),
    w("etara", 113, 1), w("tzara", 109, 1), w("bera", 108, 1), w("kera", 108, 1), w("pera", 108, 1), w("ora", 108, 2),
    w("tzarra", 108, 1), w("korra", 108, 1), w("tra", 108, 1), w("sa", -1, 1), w("osa", 123, 1), w("ta", -1, 1),
    w("eta", 125, 1), w("keta", 126, 1), w("sta", 125, 1), w("dua", -1, 1), w("mendua", 129, 1), w("ordua", 129, 1),
    w("lekua", -1, 1), w("burua", -1, 1), w("durua", -1, 1), w("tsua", -1, 1), w("tua", -1, 1), w("mentua", 136, 1),
    w("estua", 136, 1), w("txua", -1, 1), w("zua", -1, 1), w("tzua", 140, 1), w("za", -1, 1), w("eza", 142, 1),
    w("eroza", 142, 1), w("tza", 142, 2), w("koitza", 145, 1), w("antza", 145, 1), w("gintza", 145, 1),
    w("kintza", 145, 1), w("kuntza", 145, 1), w("gabe", -1, 1), w("kabe", -1, 1), w("kide", -1, 1), w("alde", -1, 1),
    w("kalde", 154, 1), w("talde", 154, 1), w("orde", -1, 1), w("ge", -1, 1), w("zale", -1, 1), w("tzale", 159, 1),
    w("gile", -1, 1), w("eme", -1, 1), w("kume", -1, 1), w("ne", -1, 1), w("zione", 164, 1), w("une", 164, 1),
    w("gune", 166, 1), w("pe", -1, 1), w("aurre", -1, 1), w("te", -1, 1), w("kote", 170, 1), w("arte", 170, 1),
    w("oste", 170, 1), w("etxe", -1, 1), w("gai", -1, 1), w("di", -1, 1), w("aldi", 176, 1), w("taldi", 177, 1),
    w("geldi", 176, 8), w("handi", 176, 1), w("mendi", 176, 1), w("gei", -1, 1), w("egi", -1, 1), w("degi", 183, 1),
    w("tegi", 183, 1), w("nahi", -1, 1), w("ohi", -1, 1), w("ki", -1, 1), w("toki", 188, 1), w("oi", -1, 1),
    w("goi", 190, 1), w("koi", 190, 1), w("ari", -1, 1), w("kari", 193, 1), w("lari", 193, 1), w("tari", 193, 1),
    w("garri", -1, 2), w("larri", -1, 1), w("kirri", -1, 1), w("duri", -1, 1), w("asi", -1, 1), w("ti", -1, 1),
    w("ontzi", -1, 1), w("ñi", -1, 1), w("ak", -1, 1), w("ek", -1, 1), w("tarik", -1, 1), w("gibel", -1, 1),
    w("ail", -1, 1), w("kail", 209, 1), w("kan", -1, 1), w("tan", -1, 1), w("etan", 212, 1), w("en", -1, 4),
    w("ren", 214, 2), w("garren", 215, 1), w("gerren", 215, 1), w("urren", 215, 1), w("ten", 214, 4), w("tzen", 214, 4),
    w("zain", -1, 1), w("tzain", 221, 1), w("kin", -1, 1), w("min", -1, 1), w("dun", -1, 1), w("asun", -1, 1),
    w("tasun", 226, 1), w("aizun", -1, 1), w("ondo", -1, 1), w("kondo", 229, 1), w("go", -1, 1), w("ngo", 231, 1),
    w("zio", -1, 1), w("ko", -1, 1), w("trako", 234, 5), w("tako", 234, 1), w("etako", 236, 1), w("eko", 234, 1),
    w("tariko", 234, 1), w("sko", 234, 1), w("tuko", 234, 1), w("minutuko", 241, 6), w("zko", 234, 1), w("no", -1, 1),
    w("zino", 244, 1), w("ro", -1, 1), w("aro", 246, 1), w("igaro", 247, 9), w("taro", 247, 1), w("zaro", 247, 1),
    w("ero", 246, 1), w("giro", 246, 1), w("oro", 246, 1), w("oso", -1, 1), w("to", -1, 1), w("tto", 255, 1),
    w("zto", 255, 1), w("txo", -1, 1), w("tzo", -1, 1), w("gintzo", 259, 1), w("ño", -1, 1), w("zp", -1, 1),
    w("ar", -1, 1), w("dar", 263, 1), w("behar", 263, 1), w("zehar", 263, 7), w("liar", 263, 1), w("tiar", 263, 1),
    w("tar", 263, 1), w("tzar", 263, 1), w("or", -1, 2), w("kor", 271, 1), w("os", -1, 1), w("ket", -1, 1),
    w("du", -1, 1), w("mendu", 275, 1), w("ordu", 275, 1), w("leku", -1, 1), w("buru", -1, 2), w("duru", -1, 1),
    w("tsu", -1, 1), w("tu", -1, 1), w("tatu", 282, 4), w("mentu", 282, 1), w("estu", 282, 1), w("txu", -1, 1),
    w("zu", -1, 1), w("tzu", 287, 1), w("gintzu", 288, 1), w("z", -1, 1), w("ez", 290, 1), w("eroz", 290, 1),
    w("tz", 290, 1), w("koitz", 293, 1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("zlea", -1, 2), w("keria", -1, 1), w("la", -1, 1), w("era", -1, 1), w("dade", -1, 1), w("tade", -1, 1),
    w("date", -1, 1), w("tate", -1, 1), w("gi", -1, 1), w("ki", -1, 1), w("ik", -1, 1), w("lanik", 10, 1),
    w("rik", 10, 1), w("larik", 12, 1), w("ztik", 10, 1), w("go", -1, 1), w("ro", -1, 1), w("ero", 16, 1),
    w("to", -1, 1),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16,
];

struct Context {
    i_p2: i32,
    i_p1: i32,
    i_pv: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.cursor;
            'lab2: {
                if !env.in_grouping(G_V, 97, 117) {
                    break 'lab2;
                }
                'lab3: {
                    let v_3 = env.cursor;
                    'lab4: {
                        if !env.out_grouping(G_V, 97, 117) {
                            break 'lab4;
                        }
                        'golab5: loop {
                            if env.in_grouping(G_V, 97, 117) {
                                break 'golab5;
                            }
                            if env.cursor >= env.limit {
                                break 'lab4;
                            }
                            env.next_char();
                        }
                        break 'lab3;
                    }
                    env.cursor = v_3;
                    if !env.in_grouping(G_V, 97, 117) {
                        break 'lab2;
                    }
                    'golab7: loop {
                        if env.out_grouping(G_V, 97, 117) {
                            break 'golab7;
                        }
                        if env.cursor >= env.limit {
                            break 'lab2;
                        }
                        env.next_char();
                    }
                }
                break 'lab1;
            }
            env.cursor = v_2;
            if !env.out_grouping(G_V, 97, 117) {
                break 'lab0;
            }
            'lab9: {
                let v_6 = env.cursor;
                'lab10: {
                    if !env.out_grouping(G_V, 97, 117) {
                        break 'lab10;
                    }
                    'golab11: loop {
                        if env.in_grouping(G_V, 97, 117) {
                            break 'golab11;
                        }
                        if env.cursor >= env.limit {
                            break 'lab10;
                        }
                        env.next_char();
                    }
                    break 'lab9;
                }
                env.cursor = v_6;
                if !env.in_grouping(G_V, 97, 117) {
                    break 'lab0;
                }
                if env.cursor >= env.limit {
                    break 'lab0;
                }
                env.next_char();
            }
        }
        context.i_pv = env.cursor;
    }
    env.cursor = v_1;
    let v_8 = env.cursor;
    'lab13: {
        'golab14: loop {
            if env.in_grouping(G_V, 97, 117) {
                break 'golab14;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab16: loop {
            if env.out_grouping(G_V, 97, 117) {
                break 'golab16;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab18: loop {
            if env.in_grouping(G_V, 97, 117) {
                break 'golab18;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        'golab20: loop {
            if env.out_grouping(G_V, 97, 117) {
                break 'golab20;
            }
            if env.cursor >= env.limit {
                break 'lab13;
            }
            env.next_char();
        }
        context.i_p2 = env.cursor;
    }
    env.cursor = v_8;
    true
}

fn r_rv(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv <= env.cursor
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_aditzak(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_0, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
        }
        2 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
        3 => env.slice_from("atseden"),
        4 => env.slice_from("arabera"),
        _ => env.slice_from("baditu"),
    }
    true
}

fn r_izenak(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
        }
        2 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
        3 => env.slice_from("jok"),
        4 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
        }
        5 => env.slice_from("tra"),
        6 => env.slice_from("minutu"),
        7 => env.slice_from("zehar"),
        8 => env.slice_from("geldi"),
        9 => env.slice_from("igaro"),
        _ => env.slice_from("aurka"),
    }
    true
}

fn r_adjetiboak(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_rv(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => env.slice_from("z"),
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_p2: 0,
        i_p1: 0,
        i_pv: 0,
    };
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    'replab0: while !env.lost {
        let v_2 = env.limit - env.cursor;
        if r_aditzak(env, context) {
            continue 'replab0;
        }
        env.cursor = env.limit - v_2;
        break 'replab0;
    }
    'replab2: while !env.lost {
        let v_3 = env.limit - env.cursor;
        if r_izenak(env, context) {
            continue 'replab2;
        }
        env.cursor = env.limit - v_3;
        break 'replab2;
    }
    let v_4 = env.limit - env.cursor;
    r_adjetiboak(env, context);
    env.cursor = env.limit - v_4;
    env.cursor = env.limit_backward;
    true
}
