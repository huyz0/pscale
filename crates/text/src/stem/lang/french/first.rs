// Written by scripts/snowball.py from Snowball 2.2.0's french.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_prelude(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            'golab2: while !env.lost {
                let v_2 = env.cursor;
                'lab3: {
                    'lab4: {
                        let v_3 = env.cursor;
                        'lab5: {
                            if !env.in_grouping(G_V, 97, 251) {
                                break 'lab5;
                            }
                            env.bra = env.cursor;
                            'lab6: {
                                let v_4 = env.cursor;
                                'lab7: {
                                    if !env.eq_s("u") {
                                        break 'lab7;
                                    }
                                    env.ket = env.cursor;
                                    if !env.in_grouping(G_V, 97, 251) {
                                        break 'lab7;
                                    }
                                    env.slice_from("U");
                                    break 'lab6;
                                }
                                env.cursor = v_4;
                                'lab8: {
                                    if !env.eq_s("i") {
                                        break 'lab8;
                                    }
                                    env.ket = env.cursor;
                                    if !env.in_grouping(G_V, 97, 251) {
                                        break 'lab8;
                                    }
                                    env.slice_from("I");
                                    break 'lab6;
                                }
                                env.cursor = v_4;
                                if !env.eq_s("y") {
                                    break 'lab5;
                                }
                                env.ket = env.cursor;
                                env.slice_from("Y");
                            }
                            break 'lab4;
                        }
                        env.cursor = v_3;
                        'lab9: {
                            env.bra = env.cursor;
                            if !env.eq_s("ë") {
                                break 'lab9;
                            }
                            env.ket = env.cursor;
                            env.slice_from("He");
                            break 'lab4;
                        }
                        env.cursor = v_3;
                        'lab10: {
                            env.bra = env.cursor;
                            if !env.eq_s("ï") {
                                break 'lab10;
                            }
                            env.ket = env.cursor;
                            env.slice_from("Hi");
                            break 'lab4;
                        }
                        env.cursor = v_3;
                        'lab11: {
                            env.bra = env.cursor;
                            if !env.eq_s("y") {
                                break 'lab11;
                            }
                            env.ket = env.cursor;
                            if !env.in_grouping(G_V, 97, 251) {
                                break 'lab11;
                            }
                            env.slice_from("Y");
                            break 'lab4;
                        }
                        env.cursor = v_3;
                        if !env.eq_s("q") {
                            break 'lab3;
                        }
                        env.bra = env.cursor;
                        if !env.eq_s("u") {
                            break 'lab3;
                        }
                        env.ket = env.cursor;
                        env.slice_from("U");
                    }
                    env.cursor = v_2;
                    break 'golab2;
                }
                env.cursor = v_2;
                if env.cursor >= env.limit {
                    break 'lab1;
                }
                env.next_char();
            }
            continue 'replab0;
        }
        env.cursor = v_1;
        break 'replab0;
    }
    true
}

pub(super) fn r_mark_regions(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv = env.limit;
    context.i_p1 = env.limit;
    context.i_p2 = env.limit;
    let v_1 = env.cursor;
    'lab0: {
        'lab1: {
            let v_2 = env.cursor;
            if env.in_grouping(G_V, 97, 251)
                && env.in_grouping(G_V, 97, 251)
                && env.cursor < env.limit
            {
                env.next_char();
                break 'lab1;
            }
            env.cursor = v_2;
            if env.find_among(&A_0, context) != 0 {
                break 'lab1;
            }
            env.cursor = v_2;
            if env.cursor >= env.limit {
                break 'lab0;
            }
            env.next_char();
            'golab4: loop {
                if env.in_grouping(G_V, 97, 251) {
                    break 'golab4;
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
    let v_4 = env.cursor;
    'lab6: {
        'golab7: loop {
            if env.in_grouping(G_V, 97, 251) {
                break 'golab7;
            }
            if env.cursor >= env.limit {
                break 'lab6;
            }
            env.next_char();
        }
        'golab9: loop {
            if env.out_grouping(G_V, 97, 251) {
                break 'golab9;
            }
            if env.cursor >= env.limit {
                break 'lab6;
            }
            env.next_char();
        }
        context.i_p1 = env.cursor;
        'golab11: loop {
            if env.in_grouping(G_V, 97, 251) {
                break 'golab11;
            }
            if env.cursor >= env.limit {
                break 'lab6;
            }
            env.next_char();
        }
        'golab13: loop {
            if env.out_grouping(G_V, 97, 251) {
                break 'golab13;
            }
            if env.cursor >= env.limit {
                break 'lab6;
            }
            env.next_char();
        }
        context.i_p2 = env.cursor;
    }
    env.cursor = v_4;
    true
}

pub(super) fn r_postlude(env: &mut Env, context: &mut Context) -> bool {
    'replab0: while !env.lost {
        let v_1 = env.cursor;
        'lab1: {
            env.bra = env.cursor;
            let among_var = env.find_among(&A_1, context);
            if among_var == 0 {
                break 'lab1;
            }
            env.ket = env.cursor;
            match among_var {
                1 => env.slice_from("i"),
                2 => env.slice_from("u"),
                3 => env.slice_from("y"),
                4 => env.slice_from("ë"),
                5 => env.slice_from("ï"),
                6 => env.slice_del(),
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

pub(super) fn r_rv(env: &mut Env, context: &mut Context) -> bool {
    context.i_pv <= env.cursor
}

pub(super) fn r_r1(env: &mut Env, context: &mut Context) -> bool {
    context.i_p1 <= env.cursor
}

pub(super) fn r_r2(env: &mut Env, context: &mut Context) -> bool {
    context.i_p2 <= env.cursor
}
