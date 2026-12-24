// Written by scripts/snowball.py from Snowball 2.2.0's turkish.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_stem_noun_suffixes(env: &mut Env, context: &mut Context) -> bool {
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            env.ket = env.cursor;
            if !r_mark_lar(env, context) {
                break 'lab1;
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_2 = env.limit - env.cursor;
            'lab2: {
                if !r_stem_suffix_chain_before_ki(env, context) {
                    env.cursor = env.limit - v_2;
                    break 'lab2;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab3: {
            env.ket = env.cursor;
            if !r_mark_nca(env, context) {
                break 'lab3;
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_3 = env.limit - env.cursor;
            'lab4: {
                'lab5: {
                    let v_4 = env.limit - env.cursor;
                    'lab6: {
                        env.ket = env.cursor;
                        if !r_mark_lari(env, context) {
                            break 'lab6;
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        break 'lab5;
                    }
                    env.cursor = env.limit - v_4;
                    'lab7: {
                        env.ket = env.cursor;
                        'lab8: {
                            let v_5 = env.limit - env.cursor;
                            if r_mark_possessives(env, context) {
                                break 'lab8;
                            }
                            env.cursor = env.limit - v_5;
                            if !r_mark_su(env, context) {
                                break 'lab7;
                            }
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_6 = env.limit - env.cursor;
                        'lab10: {
                            env.ket = env.cursor;
                            if !r_mark_lar(env, context) {
                                env.cursor = env.limit - v_6;
                                break 'lab10;
                            }
                            env.bra = env.cursor;
                            env.slice_del();
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_6;
                                break 'lab10;
                            }
                        }
                        break 'lab5;
                    }
                    env.cursor = env.limit - v_4;
                    env.ket = env.cursor;
                    if !r_mark_lar(env, context) {
                        env.cursor = env.limit - v_3;
                        break 'lab4;
                    }
                    env.bra = env.cursor;
                    env.slice_del();
                    if !r_stem_suffix_chain_before_ki(env, context) {
                        env.cursor = env.limit - v_3;
                        break 'lab4;
                    }
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab11: {
            env.ket = env.cursor;
            'lab12: {
                let v_7 = env.limit - env.cursor;
                if r_mark_nda(env, context) {
                    break 'lab12;
                }
                env.cursor = env.limit - v_7;
                if !r_mark_na(env, context) {
                    break 'lab11;
                }
            }
            'lab14: {
                let v_8 = env.limit - env.cursor;
                if r_mark_lari(env, context) {
                    env.bra = env.cursor;
                    env.slice_del();
                    break 'lab14;
                }
                env.cursor = env.limit - v_8;
                if r_mark_su(env, context) {
                    env.bra = env.cursor;
                    env.slice_del();
                    let v_9 = env.limit - env.cursor;
                    'lab17: {
                        env.ket = env.cursor;
                        if !r_mark_lar(env, context) {
                            env.cursor = env.limit - v_9;
                            break 'lab17;
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        if !r_stem_suffix_chain_before_ki(env, context) {
                            env.cursor = env.limit - v_9;
                            break 'lab17;
                        }
                    }
                    break 'lab14;
                }
                env.cursor = env.limit - v_8;
                if !r_stem_suffix_chain_before_ki(env, context) {
                    break 'lab11;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab18: {
            env.ket = env.cursor;
            'lab19: {
                let v_10 = env.limit - env.cursor;
                if r_mark_ndan(env, context) {
                    break 'lab19;
                }
                env.cursor = env.limit - v_10;
                if !r_mark_nu(env, context) {
                    break 'lab18;
                }
            }
            'lab21: {
                let v_11 = env.limit - env.cursor;
                if r_mark_su(env, context) {
                    env.bra = env.cursor;
                    env.slice_del();
                    let v_12 = env.limit - env.cursor;
                    'lab23: {
                        env.ket = env.cursor;
                        if !r_mark_lar(env, context) {
                            env.cursor = env.limit - v_12;
                            break 'lab23;
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        if !r_stem_suffix_chain_before_ki(env, context) {
                            env.cursor = env.limit - v_12;
                            break 'lab23;
                        }
                    }
                    break 'lab21;
                }
                env.cursor = env.limit - v_11;
                if !r_mark_lari(env, context) {
                    break 'lab18;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab24: {
            env.ket = env.cursor;
            if !r_mark_dan(env, context) {
                break 'lab24;
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_13 = env.limit - env.cursor;
            'lab25: {
                env.ket = env.cursor;
                'lab26: {
                    let v_14 = env.limit - env.cursor;
                    if r_mark_possessives(env, context) {
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_15 = env.limit - env.cursor;
                        'lab28: {
                            env.ket = env.cursor;
                            if !r_mark_lar(env, context) {
                                env.cursor = env.limit - v_15;
                                break 'lab28;
                            }
                            env.bra = env.cursor;
                            env.slice_del();
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_15;
                                break 'lab28;
                            }
                        }
                        break 'lab26;
                    }
                    env.cursor = env.limit - v_14;
                    if r_mark_lar(env, context) {
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_16 = env.limit - env.cursor;
                        'lab30: {
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_16;
                                break 'lab30;
                            }
                        }
                        break 'lab26;
                    }
                    env.cursor = env.limit - v_14;
                    if !r_stem_suffix_chain_before_ki(env, context) {
                        env.cursor = env.limit - v_13;
                        break 'lab25;
                    }
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab31: {
            env.ket = env.cursor;
            'lab32: {
                let v_17 = env.limit - env.cursor;
                if r_mark_nun(env, context) {
                    break 'lab32;
                }
                env.cursor = env.limit - v_17;
                if !r_mark_yla(env, context) {
                    break 'lab31;
                }
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_18 = env.limit - env.cursor;
            'lab34: {
                'lab35: {
                    let v_19 = env.limit - env.cursor;
                    'lab36: {
                        env.ket = env.cursor;
                        if !r_mark_lar(env, context) {
                            break 'lab36;
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        if !r_stem_suffix_chain_before_ki(env, context) {
                            break 'lab36;
                        }
                        break 'lab35;
                    }
                    env.cursor = env.limit - v_19;
                    'lab37: {
                        env.ket = env.cursor;
                        'lab38: {
                            let v_20 = env.limit - env.cursor;
                            if r_mark_possessives(env, context) {
                                break 'lab38;
                            }
                            env.cursor = env.limit - v_20;
                            if !r_mark_su(env, context) {
                                break 'lab37;
                            }
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_21 = env.limit - env.cursor;
                        'lab40: {
                            env.ket = env.cursor;
                            if !r_mark_lar(env, context) {
                                env.cursor = env.limit - v_21;
                                break 'lab40;
                            }
                            env.bra = env.cursor;
                            env.slice_del();
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_21;
                                break 'lab40;
                            }
                        }
                        break 'lab35;
                    }
                    env.cursor = env.limit - v_19;
                    if !r_stem_suffix_chain_before_ki(env, context) {
                        env.cursor = env.limit - v_18;
                        break 'lab34;
                    }
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab41: {
            env.ket = env.cursor;
            if !r_mark_lari(env, context) {
                break 'lab41;
            }
            env.bra = env.cursor;
            env.slice_del();
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if r_stem_suffix_chain_before_ki(env, context) {
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab43: {
            env.ket = env.cursor;
            'lab44: {
                let v_22 = env.limit - env.cursor;
                if r_mark_da(env, context) {
                    break 'lab44;
                }
                env.cursor = env.limit - v_22;
                if r_mark_yu(env, context) {
                    break 'lab44;
                }
                env.cursor = env.limit - v_22;
                if !r_mark_ya(env, context) {
                    break 'lab43;
                }
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_23 = env.limit - env.cursor;
            'lab47: {
                env.ket = env.cursor;
                'lab48: {
                    let v_24 = env.limit - env.cursor;
                    if r_mark_possessives(env, context) {
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_25 = env.limit - env.cursor;
                        'lab50: {
                            env.ket = env.cursor;
                            if !r_mark_lar(env, context) {
                                env.cursor = env.limit - v_25;
                                break 'lab50;
                            }
                        }
                        break 'lab48;
                    }
                    env.cursor = env.limit - v_24;
                    if !r_mark_lar(env, context) {
                        env.cursor = env.limit - v_23;
                        break 'lab47;
                    }
                }
                env.bra = env.cursor;
                env.slice_del();
                env.ket = env.cursor;
                if !r_stem_suffix_chain_before_ki(env, context) {
                    env.cursor = env.limit - v_23;
                    break 'lab47;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        env.ket = env.cursor;
        'lab51: {
            let v_26 = env.limit - env.cursor;
            if r_mark_possessives(env, context) {
                break 'lab51;
            }
            env.cursor = env.limit - v_26;
            if !r_mark_su(env, context) {
                return false;
            }
        }
        env.bra = env.cursor;
        env.slice_del();
        let v_27 = env.limit - env.cursor;
        'lab53: {
            env.ket = env.cursor;
            if !r_mark_lar(env, context) {
                env.cursor = env.limit - v_27;
                break 'lab53;
            }
            env.bra = env.cursor;
            env.slice_del();
            if !r_stem_suffix_chain_before_ki(env, context) {
                env.cursor = env.limit - v_27;
                break 'lab53;
            }
        }
    }
    true
}

pub(super) fn r_post_process_last_consonants(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    let among_var = env.find_among_b(&A_23, context);
    if among_var == 0 {
        return false;
    }
    env.bra = env.cursor;
    match among_var {
        1 => env.slice_from("p"),
        2 => env.slice_from("ç"),
        3 => env.slice_from("t"),
        _ => env.slice_from("k"),
    }
    true
}
