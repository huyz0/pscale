// Written by scripts/snowball.py from Snowball 2.2.0's serbian.sbl.
use crate::stem::env::Env;
mod first;
mod more_tables;
mod tables;
use first::*;
use more_tables::*;
use tables::*;

struct Context {
    i_p1: i32,
    b_no_diacritics: bool,
}

fn r_step_2(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    match among_var {
        1 => env.slice_from("sk"),
        2 => env.slice_from("šk"),
        3 => env.slice_from("stv"),
        4 => env.slice_from("štv"),
        5 => env.slice_from("tanij"),
        6 => env.slice_from("manij"),
        7 => env.slice_from("panij"),
        8 => env.slice_from("ranij"),
        9 => env.slice_from("ganij"),
        10 => env.slice_from("an"),
        11 => env.slice_from("in"),
        12 => env.slice_from("on"),
        13 => env.slice_from("n"),
        14 => env.slice_from("ać"),
        15 => env.slice_from("eć"),
        16 => env.slice_from("uć"),
        17 => env.slice_from("ugov"),
        18 => env.slice_from("ug"),
        19 => env.slice_from("log"),
        20 => env.slice_from("g"),
        21 => env.slice_from("rari"),
        22 => env.slice_from("oti"),
        23 => env.slice_from("si"),
        24 => env.slice_from("li"),
        25 => env.slice_from("uj"),
        26 => env.slice_from("caj"),
        27 => env.slice_from("čaj"),
        28 => env.slice_from("ćaj"),
        29 => env.slice_from("đaj"),
        30 => env.slice_from("laj"),
        31 => env.slice_from("raj"),
        32 => env.slice_from("bij"),
        33 => env.slice_from("cij"),
        34 => env.slice_from("dij"),
        35 => env.slice_from("lij"),
        36 => env.slice_from("nij"),
        37 => env.slice_from("mij"),
        38 => env.slice_from("žij"),
        39 => env.slice_from("gij"),
        40 => env.slice_from("fij"),
        41 => env.slice_from("pij"),
        42 => env.slice_from("rij"),
        43 => env.slice_from("sij"),
        44 => env.slice_from("tij"),
        45 => env.slice_from("zij"),
        46 => env.slice_from("nal"),
        47 => env.slice_from("ijal"),
        48 => env.slice_from("ozil"),
        49 => env.slice_from("olov"),
        50 => env.slice_from("ol"),
        51 => env.slice_from("lem"),
        52 => env.slice_from("ram"),
        53 => env.slice_from("ar"),
        54 => env.slice_from("dr"),
        55 => env.slice_from("er"),
        56 => env.slice_from("or"),
        57 => env.slice_from("es"),
        58 => env.slice_from("is"),
        59 => env.slice_from("taš"),
        60 => env.slice_from("naš"),
        61 => env.slice_from("jaš"),
        62 => env.slice_from("kaš"),
        63 => env.slice_from("baš"),
        64 => env.slice_from("gaš"),
        65 => env.slice_from("vaš"),
        66 => env.slice_from("eš"),
        67 => env.slice_from("iš"),
        68 => env.slice_from("ikat"),
        69 => env.slice_from("lat"),
        70 => env.slice_from("et"),
        71 => env.slice_from("est"),
        72 => env.slice_from("ist"),
        73 => env.slice_from("kst"),
        74 => env.slice_from("ost"),
        75 => env.slice_from("išt"),
        76 => env.slice_from("ova"),
        77 => env.slice_from("av"),
        78 => env.slice_from("ev"),
        79 => env.slice_from("iv"),
        80 => env.slice_from("ov"),
        81 => env.slice_from("mov"),
        82 => env.slice_from("lov"),
        83 => env.slice_from("el"),
        84 => env.slice_from("anj"),
        85 => env.slice_from("enj"),
        86 => env.slice_from("šnj"),
        87 => env.slice_from("en"),
        88 => env.slice_from("šn"),
        89 => env.slice_from("čin"),
        90 => env.slice_from("roši"),
        91 => env.slice_from("oš"),
        92 => env.slice_from("evit"),
        93 => env.slice_from("ovit"),
        94 => env.slice_from("ast"),
        95 => env.slice_from("k"),
        96 => env.slice_from("eva"),
        97 => env.slice_from("ava"),
        98 => env.slice_from("iva"),
        99 => env.slice_from("uva"),
        100 => env.slice_from("ir"),
        101 => env.slice_from("ač"),
        102 => env.slice_from("ača"),
        103 => env.slice_from("ni"),
        104 => env.slice_from("a"),
        105 => env.slice_from("ur"),
        106 => env.slice_from("astaj"),
        107 => env.slice_from("istaj"),
        108 => env.slice_from("ostaj"),
        109 => env.slice_from("aj"),
        110 => env.slice_from("asta"),
        111 => env.slice_from("ista"),
        112 => env.slice_from("osta"),
        113 => env.slice_from("ta"),
        114 => env.slice_from("inj"),
        115 => env.slice_from("as"),
        116 => env.slice_from("i"),
        117 => env.slice_from("luč"),
        118 => env.slice_from("jeti"),
        119 => env.slice_from("e"),
        120 => env.slice_from("at"),
        121 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("luc");
        }
        122 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("snj");
        }
        123 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("os");
        }
        124 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ac");
        }
        125 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ec");
        }
        126 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("uc");
        }
        127 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("rosi");
        }
        128 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("aca");
        }
        129 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("jas");
        }
        130 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("tas");
        }
        131 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("gas");
        }
        132 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("nas");
        }
        133 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("kas");
        }
        134 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("vas");
        }
        135 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("bas");
        }
        136 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("as");
        }
        137 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("cin");
        }
        138 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("astaj");
        }
        139 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("istaj");
        }
        140 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ostaj");
        }
        141 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("asta");
        }
        142 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ista");
        }
        143 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("osta");
        }
        144 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ava");
        }
        145 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("eva");
        }
        146 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("iva");
        }
        147 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("uva");
        }
        148 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ova");
        }
        149 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("jeti");
        }
        150 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("inj");
        }
        151 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ist");
        }
        152 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("es");
        }
        153 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("et");
        }
        154 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("is");
        }
        155 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ir");
        }
        156 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ur");
        }
        157 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("uj");
        }
        158 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ni");
        }
        159 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("sn");
        }
        160 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("ta");
        }
        161 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("a");
        }
        162 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("i");
        }
        163 => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("e");
        }
        _ => {
            if !context.b_no_diacritics {
                return false;
            }
            env.slice_from("n");
        }
    }
    true
}

fn r_step_3(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    env.slice_from("");
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context {
        i_p1: 0,
        b_no_diacritics: false,
    };
    r_cyr_to_lat(env, context);
    r_prelude(env, context);
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_4 = env.limit - env.cursor;
    r_step_1(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_6 = env.limit - env.cursor;
            if r_step_2(env, context) {
                break 'lab1;
            }
            env.cursor = env.limit - v_6;
            if !r_step_3(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    true
}
