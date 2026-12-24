// Written by scripts/snowball.py from Snowball 2.2.0's catalan.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("", -1, 7), w("\u{00B7}", 0, 6), w("à", 0, 1), w("á", 0, 1), w("è", 0, 2), w("é", 0, 2), w("ì", 0, 3),
    w("í", 0, 3), w("ï", 0, 3), w("ò", 0, 4), w("ó", 0, 4), w("ú", 0, 5), w("ü", 0, 5),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("la", -1, 1), w("-la", 0, 1), w("sela", 0, 1), w("le", -1, 1), w("me", -1, 1), w("-me", 4, 1), w("se", -1, 1),
    w("-te", -1, 1), w("hi", -1, 1), w("'hi", 8, 1), w("li", -1, 1), w("-li", 10, 1), w("'l", -1, 1), w("'m", -1, 1),
    w("-m", -1, 1), w("'n", -1, 1), w("-n", -1, 1), w("ho", -1, 1), w("'ho", 17, 1), w("lo", -1, 1), w("selo", 19, 1),
    w("'s", -1, 1), w("las", -1, 1), w("selas", 22, 1), w("les", -1, 1), w("-les", 24, 1), w("'ls", -1, 1),
    w("-ls", -1, 1), w("'ns", -1, 1), w("-ns", -1, 1), w("ens", -1, 1), w("los", -1, 1), w("selos", 31, 1),
    w("nos", -1, 1), w("-nos", 33, 1), w("vos", -1, 1), w("us", -1, 1), w("-us", 36, 1), w("'t", -1, 1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("ica", -1, 4), w("lógica", 0, 3), w("enca", -1, 1), w("ada", -1, 2), w("ancia", -1, 1), w("encia", -1, 1),
    w("ència", -1, 1), w("ícia", -1, 1), w("logia", -1, 3), w("inia", -1, 1), w("íinia", 9, 1), w("eria", -1, 1),
    w("ària", -1, 1), w("atòria", -1, 1), w("alla", -1, 1), w("ella", -1, 1), w("ívola", -1, 1), w("ima", -1, 1),
    w("íssima", 17, 1), w("quíssima", 18, 5), w("ana", -1, 1), w("ina", -1, 1), w("era", -1, 1), w("sfera", 22, 1),
    w("ora", -1, 1), w("dora", 24, 1), w("adora", 25, 1), w("adura", -1, 1), w("esa", -1, 1), w("osa", -1, 1),
    w("assa", -1, 1), w("essa", -1, 1), w("issa", -1, 1), w("eta", -1, 1), w("ita", -1, 1), w("ota", -1, 1),
    w("ista", -1, 1), w("ialista", 36, 1), w("ionista", 36, 1), w("iva", -1, 1), w("ativa", 39, 1), w("nça", -1, 1),
    w("logía", -1, 3), w("ic", -1, 4), w("ístic", 43, 1), w("enc", -1, 1), w("esc", -1, 1), w("ud", -1, 1),
    w("atge", -1, 1), w("ble", -1, 1), w("able", 49, 1), w("ible", 49, 1), w("isme", -1, 1), w("ialisme", 52, 1),
    w("ionisme", 52, 1), w("ivisme", 52, 1), w("aire", -1, 1), w("icte", -1, 1), w("iste", -1, 1), w("ici", -1, 1),
    w("íci", -1, 1), w("logi", -1, 3), w("ari", -1, 1), w("tori", -1, 1), w("al", -1, 1), w("il", -1, 1),
    w("all", -1, 1), w("ell", -1, 1), w("ívol", -1, 1), w("isam", -1, 1), w("issem", -1, 1), w("ìssem", -1, 1),
    w("íssem", -1, 1), w("íssim", -1, 1), w("quíssim", 73, 5), w("amen", -1, 1), w("ìssin", -1, 1), w("ar", -1, 1),
    w("ificar", 77, 1), w("egar", 77, 1), w("ejar", 77, 1), w("itar", 77, 1), w("itzar", 77, 1), w("fer", -1, 1),
    w("or", -1, 1), w("dor", 84, 1), w("dur", -1, 1), w("doras", -1, 1), w("ics", -1, 4), w("lógics", 88, 3),
    w("uds", -1, 1), w("nces", -1, 1), w("ades", -1, 2), w("ancies", -1, 1), w("encies", -1, 1), w("ències", -1, 1),
    w("ícies", -1, 1), w("logies", -1, 3), w("inies", -1, 1), w("ínies", -1, 1), w("eries", -1, 1), w("àries", -1, 1),
    w("atòries", -1, 1), w("bles", -1, 1), w("ables", 103, 1), w("ibles", 103, 1), w("imes", -1, 1),
    w("íssimes", 106, 1), w("quíssimes", 107, 5), w("formes", -1, 1), w("ismes", -1, 1), w("ialismes", 110, 1),
    w("ines", -1, 1), w("eres", -1, 1), w("ores", -1, 1), w("dores", 114, 1), w("idores", 115, 1), w("dures", -1, 1),
    w("eses", -1, 1), w("oses", -1, 1), w("asses", -1, 1), w("ictes", -1, 1), w("ites", -1, 1), w("otes", -1, 1),
    w("istes", -1, 1), w("ialistes", 124, 1), w("ionistes", 124, 1), w("iques", -1, 4), w("lógiques", 127, 3),
    w("ives", -1, 1), w("atives", 129, 1), w("logíes", -1, 3), w("allengües", -1, 1), w("icis", -1, 1),
    w("ícis", -1, 1), w("logis", -1, 3), w("aris", -1, 1), w("toris", -1, 1), w("ls", -1, 1), w("als", 138, 1),
    w("ells", 138, 1), w("ims", -1, 1), w("íssims", 141, 1), w("quíssims", 142, 5), w("ions", -1, 1),
    w("cions", 144, 1), w("acions", 145, 2), w("esos", -1, 1), w("osos", -1, 1), w("assos", -1, 1), w("issos", -1, 1),
    w("ers", -1, 1), w("ors", -1, 1), w("dors", 152, 1), w("adors", 153, 1), w("idors", 153, 1), w("ats", -1, 1),
    w("itats", 156, 1), w("bilitats", 157, 1), w("ivitats", 157, 1), w("ativitats", 159, 1), w("ïtats", 156, 1),
    w("ets", -1, 1), w("ants", -1, 1), w("ents", -1, 1), w("ments", 164, 1), w("aments", 165, 1), w("ots", -1, 1),
    w("uts", -1, 1), w("ius", -1, 1), w("trius", 169, 1), w("atius", 169, 1), w("ès", -1, 1), w("és", -1, 1),
    w("ís", -1, 1), w("dís", 174, 1), w("ós", -1, 1), w("itat", -1, 1), w("bilitat", 177, 1), w("ivitat", 177, 1),
    w("ativitat", 179, 1), w("ïtat", -1, 1), w("et", -1, 1), w("ant", -1, 1), w("ent", -1, 1), w("ient", 184, 1),
    w("ment", 184, 1), w("ament", 186, 1), w("isament", 187, 1), w("ot", -1, 1), w("isseu", -1, 1), w("ìsseu", -1, 1),
    w("ísseu", -1, 1), w("triu", -1, 1), w("íssiu", -1, 1), w("atiu", -1, 1), w("ó", -1, 1), w("ió", 196, 1),
    w("ció", 197, 1), w("ació", 198, 1),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("aba", -1, 1), w("esca", -1, 1), w("isca", -1, 1), w("ïsca", -1, 1), w("ada", -1, 1), w("ida", -1, 1),
    w("uda", -1, 1), w("ïda", -1, 1), w("ia", -1, 1), w("aria", 8, 1), w("iria", 8, 1), w("ara", -1, 1),
    w("iera", -1, 1), w("ira", -1, 1), w("adora", -1, 1), w("ïra", -1, 1), w("ava", -1, 1), w("ixa", -1, 1),
    w("itza", -1, 1), w("ía", -1, 1), w("aría", 19, 1), w("ería", 19, 1), w("iría", 19, 1), w("ïa", -1, 1),
    w("isc", -1, 1), w("ïsc", -1, 1), w("ad", -1, 1), w("ed", -1, 1), w("id", -1, 1), w("ie", -1, 1), w("re", -1, 1),
    w("dre", 30, 1), w("ase", -1, 1), w("iese", -1, 1), w("aste", -1, 1), w("iste", -1, 1), w("ii", -1, 1),
    w("ini", -1, 1), w("esqui", -1, 1), w("eixi", -1, 1), w("itzi", -1, 1), w("am", -1, 1), w("em", -1, 1),
    w("arem", 42, 1), w("irem", 42, 1), w("àrem", 42, 1), w("írem", 42, 1), w("àssem", 42, 1), w("éssem", 42, 1),
    w("iguem", 42, 1), w("ïguem", 42, 1), w("avem", 42, 1), w("àvem", 42, 1), w("ávem", 42, 1), w("irìem", 42, 1),
    w("íem", 42, 1), w("aríem", 55, 1), w("iríem", 55, 1), w("assim", -1, 1), w("essim", -1, 1), w("issim", -1, 1),
    w("àssim", -1, 1), w("èssim", -1, 1), w("éssim", -1, 1), w("íssim", -1, 1), w("ïm", -1, 1), w("an", -1, 1),
    w("aban", 66, 1), w("arian", 66, 1), w("aran", 66, 1), w("ieran", 66, 1), w("iran", 66, 1), w("ían", 66, 1),
    w("arían", 72, 1), w("erían", 72, 1), w("irían", 72, 1), w("en", -1, 1), w("ien", 76, 1), w("arien", 77, 1),
    w("irien", 77, 1), w("aren", 76, 1), w("eren", 76, 1), w("iren", 76, 1), w("àren", 76, 1), w("ïren", 76, 1),
    w("asen", 76, 1), w("iesen", 76, 1), w("assen", 76, 1), w("essen", 76, 1), w("issen", 76, 1), w("éssen", 76, 1),
    w("ïssen", 76, 1), w("esquen", 76, 1), w("isquen", 76, 1), w("ïsquen", 76, 1), w("aven", 76, 1), w("ixen", 76, 1),
    w("eixen", 96, 1), w("ïxen", 76, 1), w("ïen", 76, 1), w("in", -1, 1), w("inin", 100, 1), w("sin", 100, 1),
    w("isin", 102, 1), w("assin", 102, 1), w("essin", 102, 1), w("issin", 102, 1), w("ïssin", 102, 1),
    w("esquin", 100, 1), w("eixin", 100, 1), w("aron", -1, 1), w("ieron", -1, 1), w("arán", -1, 1), w("erán", -1, 1),
    w("irán", -1, 1), w("iïn", -1, 1), w("ado", -1, 1), w("ido", -1, 1), w("ando", -1, 2), w("iendo", -1, 1),
    w("io", -1, 1), w("ixo", -1, 1), w("eixo", 121, 1), w("ïxo", -1, 1), w("itzo", -1, 1), w("ar", -1, 1),
    w("tzar", 125, 1), w("er", -1, 1), w("eixer", 127, 1), w("ir", -1, 1), w("ador", -1, 1), w("as", -1, 1),
    w("abas", 131, 1), w("adas", 131, 1), w("idas", 131, 1), w("aras", 131, 1), w("ieras", 131, 1), w("ías", 131, 1),
    w("arías", 137, 1), w("erías", 137, 1), w("irías", 137, 1), w("ids", -1, 1), w("es", -1, 1), w("ades", 142, 1),
    w("ides", 142, 1), w("udes", 142, 1), w("ïdes", 142, 1), w("atges", 142, 1), w("ies", 142, 1), w("aries", 148, 1),
    w("iries", 148, 1), w("ares", 142, 1), w("ires", 142, 1), w("adores", 142, 1), w("ïres", 142, 1), w("ases", 142, 1),
    w("ieses", 142, 1), w("asses", 142, 1), w("esses", 142, 1), w("isses", 142, 1), w("ïsses", 142, 1),
    w("ques", 142, 1), w("esques", 161, 1), w("ïsques", 161, 1), w("aves", 142, 1), w("ixes", 142, 1),
    w("eixes", 165, 1), w("ïxes", 142, 1), w("ïes", 142, 1), w("abais", -1, 1), w("arais", -1, 1), w("ierais", -1, 1),
    w("íais", -1, 1), w("aríais", 172, 1), w("eríais", 172, 1), w("iríais", 172, 1), w("aseis", -1, 1),
    w("ieseis", -1, 1), w("asteis", -1, 1), w("isteis", -1, 1), w("inis", -1, 1), w("sis", -1, 1), w("isis", 181, 1),
    w("assis", 181, 1), w("essis", 181, 1), w("issis", 181, 1), w("ïssis", 181, 1), w("esquis", -1, 1),
    w("eixis", -1, 1), w("itzis", -1, 1), w("áis", -1, 1), w("aréis", -1, 1), w("eréis", -1, 1), w("iréis", -1, 1),
    w("ams", -1, 1), w("ados", -1, 1), w("idos", -1, 1), w("amos", -1, 1), w("ábamos", 197, 1), w("áramos", 197, 1),
    w("iéramos", 197, 1), w("íamos", 197, 1), w("aríamos", 201, 1), w("eríamos", 201, 1), w("iríamos", 201, 1),
    w("aremos", -1, 1), w("eremos", -1, 1), w("iremos", -1, 1), w("ásemos", -1, 1), w("iésemos", -1, 1),
    w("imos", -1, 1), w("adors", -1, 1), w("ass", -1, 1), w("erass", 212, 1), w("ess", -1, 1), w("ats", -1, 1),
    w("its", -1, 1), w("ents", -1, 1), w("às", -1, 1), w("aràs", 218, 1), w("iràs", 218, 1), w("arás", -1, 1),
    w("erás", -1, 1), w("irás", -1, 1), w("és", -1, 1), w("arés", 224, 1), w("ís", -1, 1), w("iïs", -1, 1),
    w("at", -1, 1), w("it", -1, 1), w("ant", -1, 1), w("ent", -1, 1), w("int", -1, 1), w("ut", -1, 1), w("ït", -1, 1),
    w("au", -1, 1), w("erau", 235, 1), w("ieu", -1, 1), w("ineu", -1, 1), w("areu", -1, 1), w("ireu", -1, 1),
    w("àreu", -1, 1), w("íreu", -1, 1), w("asseu", -1, 1), w("esseu", -1, 1), w("eresseu", 244, 1), w("àsseu", -1, 1),
    w("ésseu", -1, 1), w("igueu", -1, 1), w("ïgueu", -1, 1), w("àveu", -1, 1), w("áveu", -1, 1), w("itzeu", -1, 1),
    w("ìeu", -1, 1), w("irìeu", 253, 1), w("íeu", -1, 1), w("aríeu", 255, 1), w("iríeu", 255, 1), w("assiu", -1, 1),
    w("issiu", -1, 1), w("àssiu", -1, 1), w("èssiu", -1, 1), w("éssiu", -1, 1), w("íssiu", -1, 1), w("ïu", -1, 1),
    w("ix", -1, 1), w("eix", 265, 1), w("ïx", -1, 1), w("itz", -1, 1), w("ià", -1, 1), w("arà", -1, 1), w("irà", -1, 1),
    w("itzà", -1, 1), w("ará", -1, 1), w("erá", -1, 1), w("irá", -1, 1), w("irè", -1, 1), w("aré", -1, 1),
    w("eré", -1, 1), w("iré", -1, 1), w("í", -1, 1), w("iï", -1, 1), w("ió", -1, 1),
]);

#[rustfmt::skip]
static A_4: Table<Context> = Table::new(&[
    w("a", -1, 1), w("e", -1, 1), w("i", -1, 1), w("ïn", -1, 1), w("o", -1, 1), w("ir", -1, 1), w("s", -1, 1),
    w("is", 6, 1), w("os", 6, 1), w("ïs", 6, 1), w("it", -1, 1), w("eu", -1, 1), w("iu", -1, 1), w("iqu", -1, 2),
    w("itz", -1, 1), w("à", -1, 1), w("á", -1, 1), w("é", -1, 1), w("ì", -1, 1), w("í", -1, 1), w("ï", -1, 1),
    w("ó", -1, 1),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 129, 81, 6, 10,
];

struct Context {
    i_p2: i32,
    i_p1: i32,
}

fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'golab1: loop {
            if env.in_grouping(G_V, 97, 252) {
                break 'golab1;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab3: loop {
            if env.out_grouping(G_V, 97, 252) {
                break 'golab3;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab5: loop {
            if env.in_grouping(G_V, 97, 252) {
                break 'golab5;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab7: loop {
            if env.out_grouping(G_V, 97, 252) {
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

fn r_cleaning(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            env.bra = env.cursor;
            let among_var = env.find_among(&A_0, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("a"),
                2 => env.slice_from("e"),
                3 => env.slice_from("i"),
                4 => env.slice_from("o"),
                5 => env.slice_from("u"),
                6 => env.slice_from("."),
                _ => {
                    if env.cursor >= env.limit {
                        break 'lab1;
                    }
                    env.next_char();
                }
            }
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}

fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}

fn r_attached_pronoun(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r1(env, context) {
        return false;
    }
    env.slice_del();
    true
}

fn r_standard_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_2, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r1(env, context) {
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
        3 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("log");
        }
        4 => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_from("ic");
        }
        _ => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_from("c");
        }
    }
    true
}

fn r_verb_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_3, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if !r_r2(env, context) {
                return false;
            }
            env.slice_del();
        }
    }
    true
}

fn r_residual_suffix(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_4, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_del();
        }
        _ => {
            if !r_r1(env, context) {
                return false;
            }
            env.slice_from("ic");
        }
    }
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_p2: 0, i_p1: 0 };
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    let v_2 = env.limit - env.cursor;
    r_attached_pronoun(env, context);
    env.cursor = env.limit - v_2;
    let v_3 = env.limit - env.cursor;
    'lab0: {
        'lab1: {
            let v_4 = env.limit - env.cursor;
            if r_standard_suffix(env, context) {
                break 'lab1;
            }
            env.cursor = env.limit - v_4;
            if !r_verb_suffix(env, context) {
                break 'lab0;
            }
        }
    }
    env.cursor = env.limit - v_3;
    let v_5 = env.limit - env.cursor;
    r_residual_suffix(env, context);
    env.cursor = env.limit - v_5;
    env.cursor = env.limit_backward;
    let v_6 = env.cursor;
    r_cleaning(env, context);
    env.cursor = v_6;
    true
}
