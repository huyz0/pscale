// Written by scripts/snowball.py from Snowball 2.2.0's armenian.sbl.
use crate::stem::env::{Env, Table, w};
#[rustfmt::skip]
static A_0: Table<Context> = Table::new(&[
    w("բար", -1, 1), w("րորդ", -1, 1), w("երորդ", 1, 1), w("ալի", -1, 1), w("ակի", -1, 1), w("որակ", -1, 1),
    w("եղ", -1, 1), w("վուն", -1, 1), w("արան", -1, 1), w("ական", -1, 1), w("են", -1, 1), w("երեն", 10, 1),
    w("եկեն", 10, 1), w("որէն", -1, 1), w("ին", -1, 1), w("գին", 14, 1), w("ովին", 14, 1), w("լայն", -1, 1),
    w("պես", -1, 1), w("իվ", -1, 1), w("ատ", -1, 1), w("ավետ", -1, 1), w("կոտ", -1, 1),
]);

#[rustfmt::skip]
static A_1: Table<Context> = Table::new(&[
    w("ար", -1, 1), w("ացար", 0, 1), w("եցար", 0, 1), w("ացրիր", -1, 1), w("ացիր", -1, 1), w("եցիր", -1, 1),
    w("վեցիր", 5, 1), w("ալուց", -1, 1), w("ելուց", -1, 1), w("աց", -1, 1), w("եց", -1, 1), w("ացրեց", 10, 1),
    w("ալու", -1, 1), w("ելու", -1, 1), w("աք", -1, 1), w("ցաք", 14, 1), w("ացաք", 15, 1), w("ացրիք", -1, 1),
    w("ացիք", -1, 1), w("եցիք", -1, 1), w("վեցիք", 19, 1), w("անք", -1, 1), w("ցանք", 21, 1), w("ացանք", 22, 1),
    w("ացրինք", -1, 1), w("ացինք", -1, 1), w("եցինք", -1, 1), w("վեցինք", 26, 1), w("ա", -1, 1), w("ացա", 28, 1),
    w("եցա", 28, 1), w("վե", -1, 1), w("ացրի", -1, 1), w("ացի", -1, 1), w("եցի", -1, 1), w("վեցի", 34, 1),
    w("ալ", -1, 1), w("ըալ", 36, 1), w("ացնալ", 36, 1), w("անալ", 36, 1), w("ենալ", 36, 1), w("ել", -1, 1),
    w("ըել", 41, 1), w("նել", 41, 1), w("ցնել", 43, 1), w("եցնել", 44, 1), w("չել", 41, 1), w("վել", 41, 1),
    w("ացվել", 47, 1), w("եցվել", 47, 1), w("տել", 41, 1), w("ատել", 50, 1), w("ոտել", 50, 1), w("կոտել", 52, 1),
    w("ված", -1, 1), w("ում", -1, 1), w("վում", 55, 1), w("ան", -1, 1), w("ցան", 57, 1), w("ացան", 58, 1),
    w("ացրին", -1, 1), w("ացին", -1, 1), w("եցին", -1, 1), w("վեցին", 62, 1), w("ալիս", -1, 1), w("ելիս", -1, 1),
    w("ավ", -1, 1), w("ացավ", 66, 1), w("եցավ", 66, 1), w("ալով", -1, 1), w("ելով", -1, 1),
]);

#[rustfmt::skip]
static A_2: Table<Context> = Table::new(&[
    w("գար", -1, 1), w("վոր", -1, 1), w("ավոր", 1, 1), w("անօց", -1, 1), w("ոց", -1, 1), w("ու", -1, 1), w("ք", -1, 1),
    w("արք", 6, 1), w("չեք", 6, 1), w("իք", 6, 1), w("ալիք", 9, 1), w("անիք", 9, 1), w("վածք", 6, 1), w("ույք", 6, 1),
    w("ունք", 6, 1), w("մունք", 14, 1), w("ենք", 6, 1), w("ոնք", 6, 1), w("իչք", 6, 1), w("որդ", -1, 1),
    w("ույթ", -1, 1), w("ցի", -1, 1), w("ուհի", -1, 1), w("իլ", -1, 1), w("ուկ", -1, 1), w("ակ", -1, 1),
    w("յակ", 25, 1), w("անակ", 25, 1), w("իկ", -1, 1), w("յուն", -1, 1), w("ություն", 29, 1), w("ան", -1, 1),
    w("արան", 31, 1), w("պան", 31, 1), w("ստան", 31, 1), w("եղէն", -1, 1), w("ածո", -1, 1), w("իչ", -1, 1),
    w("ուս", -1, 1), w("ուստ", -1, 1),
]);

#[rustfmt::skip]
static A_3: Table<Context> = Table::new(&[
    w("եր", -1, 1), w("ներ", 0, 1), w("ց", -1, 1), w("ուց", 2, 1), w("ից", 2, 1), w("երից", 4, 1), w("ներից", 5, 1),
    w("ցից", 4, 1), w("վանից", 4, 1), w("ոջից", 4, 1), w("վից", 4, 1), w("ոց", 2, 1), w("սա", -1, 1), w("վա", -1, 1),
    w("ամբ", -1, 1), w("դ", -1, 1), w("երդ", 15, 1), w("ներդ", 16, 1), w("ուդ", 15, 1), w("անդ", 15, 1),
    w("ությանդ", 19, 1), w("վանդ", 19, 1), w("ոջդ", 15, 1), w("ը", -1, 1), w("երը", 23, 1), w("ները", 24, 1),
    w("անը", 23, 1), w("ությանը", 26, 1), w("վանը", 26, 1), w("ոջը", 23, 1), w("ի", -1, 1), w("երի", 30, 1),
    w("ների", 31, 1), w("վի", 30, 1), w("երում", -1, 1), w("ներում", 34, 1), w("անում", -1, 1), w("ն", -1, 1),
    w("երն", 37, 1), w("ներն", 38, 1), w("ուն", 37, 1), w("ան", 37, 1), w("ության", 41, 1), w("վան", 41, 1),
    w("ին", 37, 1), w("երին", 44, 1), w("ներին", 45, 1), w("ությանն", 37, 1), w("ոջ", -1, 1), w("ությանս", -1, 1),
    w("վանս", -1, 1), w("ոջս", -1, 1), w("ով", -1, 1), w("երով", 52, 1), w("ներով", 53, 1), w("անով", 52, 1),
    w("վով", 52, 1),
]);

#[rustfmt::skip]
static G_V: &[u8] = &[
    209, 4, 128, 0, 18,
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
            if env.in_grouping(G_V, 1377, 1413) {
                break 'golab1;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        context.i_pv = env.cursor;
        'golab3: loop {
            if env.out_grouping(G_V, 1377, 1413) {
                break 'golab3;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab5: loop {
            if env.in_grouping(G_V, 1377, 1413) {
                break 'golab5;
            }
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
        }
        'golab7: loop {
            if env.out_grouping(G_V, 1377, 1413) {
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

fn r_adjective(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_0, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_verb(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_1, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_noun(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_2, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

fn r_ending(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if env.find_among_b(&A_3, context) == 0 {
        return false;
    }
    env.bra = env.cursor;
    if !r_r2(env, context) {
        return false;
    }
    env.slice_del();
    true
}

pub(in crate::stem) fn stem(env: &mut Env) -> bool {
    let context = &mut Context { i_p2: 0, i_pv: 0 };
    r_mark_regions(env, context);
    env.limit_backward = env.cursor;
    env.cursor = env.limit;
    if env.cursor < context.i_pv {
        return false;
    }
    let v_3 = env.limit_backward;
    env.limit_backward = context.i_pv;
    let v_4 = env.limit - env.cursor;
    r_ending(env, context);
    env.cursor = env.limit - v_4;
    let v_5 = env.limit - env.cursor;
    r_verb(env, context);
    env.cursor = env.limit - v_5;
    let v_6 = env.limit - env.cursor;
    r_adjective(env, context);
    env.cursor = env.limit - v_6;
    let v_7 = env.limit - env.cursor;
    r_noun(env, context);
    env.cursor = env.limit - v_7;
    env.limit_backward = v_3;
    env.cursor = env.limit_backward;
    true
}
