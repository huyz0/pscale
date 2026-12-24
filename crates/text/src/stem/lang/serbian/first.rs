// Written by scripts/snowball.py from Snowball 2.2.0's serbian.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_cyr_to_lat(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        'lab2: {
            'golab3: while !env.lost {
                let v_3 = env.cursor;
                'lab4: {
                    env.bra = env.cursor;
                    let among_var = env.find_among(&A_0, context);
                    if among_var == 0 {
                        break 'lab4;
                    }
                    env.ket = env.cursor;
                    match among_var {
                        1 => env.slice_from("a"),
                        2 => env.slice_from("b"),
                        3 => env.slice_from("v"),
                        4 => env.slice_from("g"),
                        5 => env.slice_from("d"),
                        6 => env.slice_from("đ"),
                        7 => env.slice_from("e"),
                        8 => env.slice_from("ž"),
                        9 => env.slice_from("z"),
                        10 => env.slice_from("i"),
                        11 => env.slice_from("j"),
                        12 => env.slice_from("k"),
                        13 => env.slice_from("l"),
                        14 => env.slice_from("lj"),
                        15 => env.slice_from("m"),
                        16 => env.slice_from("n"),
                        17 => env.slice_from("nj"),
                        18 => env.slice_from("o"),
                        19 => env.slice_from("p"),
                        20 => env.slice_from("r"),
                        21 => env.slice_from("s"),
                        22 => env.slice_from("t"),
                        23 => env.slice_from("ć"),
                        24 => env.slice_from("u"),
                        25 => env.slice_from("f"),
                        26 => env.slice_from("h"),
                        27 => env.slice_from("c"),
                        28 => env.slice_from("č"),
                        29 => env.slice_from("dž"),
                        _ => env.slice_from("š"),
                    }
                    env.cursor = v_3;
                    break 'golab3;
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

pub(super) fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    let v_1 = env.cursor;
    'replab1: while !env.lost {
        let v_2 = env.cursor;
        'lab2: {
            'golab3: while !env.lost {
                let v_3 = env.cursor;
                'lab4: {
                    if !env.in_grouping(G_CA, 98, 382) {
                        break 'lab4;
                    }
                    env.bra = env.cursor;
                    if !env.eq_s("ije") {
                        break 'lab4;
                    }
                    env.ket = env.cursor;
                    if !env.in_grouping(G_CA, 98, 382) {
                        break 'lab4;
                    }
                    env.slice_from("e");
                    env.cursor = v_3;
                    break 'golab3;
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
    let v_4 = env.cursor;
    'replab6: while !env.lost {
        let v_5 = env.cursor;
        'lab7: {
            'golab8: while !env.lost {
                let v_6 = env.cursor;
                'lab9: {
                    if !env.in_grouping(G_CA, 98, 382) {
                        break 'lab9;
                    }
                    env.bra = env.cursor;
                    if !env.eq_s("je") {
                        break 'lab9;
                    }
                    env.ket = env.cursor;
                    if !env.in_grouping(G_CA, 98, 382) {
                        break 'lab9;
                    }
                    env.slice_from("e");
                    env.cursor = v_6;
                    break 'golab8;
                }
                env.cursor = v_6;
                if env.cursor >= env.limit {
                    break 'lab7;
                }
                env.next_char();
            }
            continue 'replab6;
        }
        env.cursor = v_5;
        break 'replab6;
    }
    env.cursor = v_4;
    let v_7 = env.cursor;
    'replab11: while !env.lost {
        let v_8 = env.cursor;
        'lab12: {
            'golab13: while !env.lost {
                let v_9 = env.cursor;
                'lab14: {
                    env.bra = env.cursor;
                    if !env.eq_s("dj") {
                        break 'lab14;
                    }
                    env.ket = env.cursor;
                    env.slice_from("đ");
                    env.cursor = v_9;
                    break 'golab13;
                }
                env.cursor = v_9;
                if env.cursor >= env.limit {
                    break 'lab12;
                }
                env.next_char();
            }
            continue 'replab11;
        }
        env.cursor = v_8;
        break 'replab11;
    }
    env.cursor = v_7;
    true
}

pub(super) fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.b_no_diacritics = true;
    let v_1 = env.cursor;
    'lab0: {
        'golab1: loop {
            if env.in_grouping(G_SA, 263, 382) {
                break 'golab1;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.b_no_diacritics = false;
    }
    env.cursor = v_1;
    context.i_p1 = env.limit;
    let v_3 = env.cursor;
    'lab3: {
        'golab4: loop {
            if env.in_grouping(G_V, 97, 117) {
                break 'golab4;
            }
            if env.cursor >= env.limit {
                break 'lab3;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        if !(context.i_p1 < 2) {
            break 'lab3;
        }
        'golab6: loop {
            if env.out_grouping(G_V, 97, 117) {
                break 'golab6;
            }
            if env.cursor >= env.limit {
                break 'lab3;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
    }
    env.cursor = v_3;
    let v_6 = env.cursor;
    'lab8: {
        'golab9: loop {
            if env.eq_s("r") {
                break 'golab9;
            }
            if env.cursor >= env.limit {
                break 'lab8;
            }
            env.next_char();
        }
        'lab11: {
            let v_8 = env.cursor;
            if env.cursor >= 2 {
                break 'lab11;
            }
            env.cursor = v_8;
            'golab13: loop {
                if env.out_grouping(G_RG, 114, 114) {
                    break 'golab13;
                }
                if env.cursor >= env.limit {
                    break 'lab8;
                }
                env.next_char();
            }
        }
        if !((context.i_p1 - env.cursor) > 1) {
            break 'lab8;
        }
        context.i_p1 = env.cursor;
    }
    env.cursor = v_6;
    true
}

pub(super) fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

pub(super) fn r_step_1(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_1, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("loga"),
        2 => env.slice_from("peh"),
        3 => env.slice_from("vojka"),
        4 => env.slice_from("bojka"),
        5 => env.slice_from("jak"),
        6 => env.slice_from("čajni"),
        7 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("cajni");
        }
        8 => env.slice_from("erni"),
        9 => env.slice_from("larni"),
        10 => env.slice_from("esni"),
        11 => env.slice_from("anjca"),
        12 => env.slice_from("ajca"),
        13 => env.slice_from("ljca"),
        14 => env.slice_from("ejca"),
        15 => env.slice_from("ojca"),
        16 => env.slice_from("ajka"),
        17 => env.slice_from("ojka"),
        18 => env.slice_from("šca"),
        19 => env.slice_from("ing"),
        20 => env.slice_from("tvenik"),
        21 => env.slice_from("tetika"),
        22 => env.slice_from("nstva"),
        23 => env.slice_from("nik"),
        24 => env.slice_from("tik"),
        25 => env.slice_from("zik"),
        26 => env.slice_from("snik"),
        27 => env.slice_from("kusi"),
        28 => env.slice_from("kusni"),
        29 => env.slice_from("kustva"),
        30 => env.slice_from("dušni"),
        31 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("dusni");
        }
        32 => env.slice_from("antni"),
        33 => env.slice_from("bilni"),
        34 => env.slice_from("tilni"),
        35 => env.slice_from("avilni"),
        36 => env.slice_from("silni"),
        37 => env.slice_from("gilni"),
        38 => env.slice_from("rilni"),
        39 => env.slice_from("nilni"),
        40 => env.slice_from("alni"),
        41 => env.slice_from("ozni"),
        42 => env.slice_from("ravi"),
        43 => env.slice_from("stavni"),
        44 => env.slice_from("pravni"),
        45 => env.slice_from("tivni"),
        46 => env.slice_from("sivni"),
        47 => env.slice_from("atni"),
        48 => env.slice_from("enta"),
        49 => env.slice_from("tetni"),
        50 => env.slice_from("pletni"),
        51 => env.slice_from("šavi"),
        52 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("savi");
        }
        53 => env.slice_from("anta"),
        54 => env.slice_from("ačka"),
        55 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("acka");
        }
        56 => env.slice_from("uška"),
        57 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("uska");
        }
        58 => env.slice_from("atka"),
        59 => env.slice_from("etka"),
        60 => env.slice_from("itka"),
        61 => env.slice_from("otka"),
        62 => env.slice_from("utka"),
        63 => env.slice_from("eskna"),
        64 => env.slice_from("tični"),
        65 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ticni");
        }
        66 => env.slice_from("ojska"),
        67 => env.slice_from("esma"),
        68 => env.slice_from("metra"),
        69 => env.slice_from("centra"),
        70 => env.slice_from("istra"),
        71 => env.slice_from("osti"),
        72 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("osti");
        }
        73 => env.slice_from("dba"),
        74 => env.slice_from("čka"),
        75 => env.slice_from("mca"),
        76 => env.slice_from("nca"),
        77 => env.slice_from("voljni"),
        78 => env.slice_from("anki"),
        79 => env.slice_from("vca"),
        80 => env.slice_from("sca"),
        81 => env.slice_from("rca"),
        82 => env.slice_from("alca"),
        83 => env.slice_from("elca"),
        84 => env.slice_from("olca"),
        85 => env.slice_from("njca"),
        86 => env.slice_from("ekta"),
        87 => env.slice_from("izma"),
        88 => env.slice_from("jebi"),
        89 => env.slice_from("baci"),
        90 => env.slice_from("ašni"),
        _ => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("asni");
        }
    }
    true
}
