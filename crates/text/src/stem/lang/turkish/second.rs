// Written by scripts/snowball.py from Snowball 2.2.0's turkish.sbl.
use super::*;
use crate::stem::env::Env;

pub(super) fn r_mark_yuz(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_14, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_sunuz(env: &mut Env, context: &mut Context) -> bool {
    env.find_among_b(&A_15, context) != 0
}

pub(super) fn r_mark_lar(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_16, context) != 0
}

pub(super) fn r_mark_nuz(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_17, context) != 0
}

pub(super) fn r_mark_dur(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    env.find_among_b(&A_18, context) != 0
}

pub(super) fn r_mark_casina(env: &mut Env, context: &mut Context) -> bool {
    env.find_among_b(&A_19, context) != 0
}

pub(super) fn r_mark_ydu(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_20, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_ysa(env: &mut Env, context: &mut Context) -> bool {
    if env.find_among_b(&A_21, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_ymus_(env: &mut Env, context: &mut Context) -> bool {
    if !r_check_vowel_harmony(env, context) {
        return false;
    }
    if env.find_among_b(&A_22, context) == 0 {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_mark_yken(env: &mut Env, context: &mut Context) -> bool {
    if !env.eq_s_b("ken") {
        return false;
    }
    r_mark_suffix_with_optional_y_consonant(env, context)
}

pub(super) fn r_stem_nominal_verb_suffixes(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    context.b_continue_stemming_noun_suffixes = true;
    'lab0: {
        let v_1 = env.limit - env.cursor;
        'lab1: {
            'lab2: {
                let v_2 = env.limit - env.cursor;
                if r_mark_ymus_(env, context) {
                    break 'lab2;
                }
                env.cursor = env.limit - v_2;
                if r_mark_ydu(env, context) {
                    break 'lab2;
                }
                env.cursor = env.limit - v_2;
                if r_mark_ysa(env, context) {
                    break 'lab2;
                }
                env.cursor = env.limit - v_2;
                if !r_mark_yken(env, context) {
                    break 'lab1;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab6: {
            if !r_mark_casina(env, context) {
                break 'lab6;
            }
            'lab7: {
                let v_3 = env.limit - env.cursor;
                if r_mark_sunuz(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit - v_3;
                if r_mark_lar(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit - v_3;
                if r_mark_yum(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit - v_3;
                if r_mark_sun(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit - v_3;
                if r_mark_yuz(env, context) {
                    break 'lab7;
                }
                env.cursor = env.limit - v_3;
            }
            if !r_mark_ymus_(env, context) {
                break 'lab6;
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if r_mark_lar(env, context) {
            env.bra = env.cursor;
            env.slice_del();
            let v_4 = env.limit - env.cursor;
            'lab14: {
                env.ket = env.cursor;
                'lab15: {
                    let v_5 = env.limit - env.cursor;
                    if r_mark_dur(env, context) {
                        break 'lab15;
                    }
                    env.cursor = env.limit - v_5;
                    if r_mark_ydu(env, context) {
                        break 'lab15;
                    }
                    env.cursor = env.limit - v_5;
                    if r_mark_ysa(env, context) {
                        break 'lab15;
                    }
                    env.cursor = env.limit - v_5;
                    if !r_mark_ymus_(env, context) {
                        env.cursor = env.limit - v_4;
                        break 'lab14;
                    }
                }
            }
            context.b_continue_stemming_noun_suffixes = false;
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab19: {
            if !r_mark_nuz(env, context) {
                break 'lab19;
            }
            'lab20: {
                let v_6 = env.limit - env.cursor;
                if r_mark_ydu(env, context) {
                    break 'lab20;
                }
                env.cursor = env.limit - v_6;
                if !r_mark_ysa(env, context) {
                    break 'lab19;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        'lab22: {
            'lab23: {
                let v_7 = env.limit - env.cursor;
                if r_mark_sunuz(env, context) {
                    break 'lab23;
                }
                env.cursor = env.limit - v_7;
                if r_mark_yuz(env, context) {
                    break 'lab23;
                }
                env.cursor = env.limit - v_7;
                if r_mark_sun(env, context) {
                    break 'lab23;
                }
                env.cursor = env.limit - v_7;
                if !r_mark_yum(env, context) {
                    break 'lab22;
                }
            }
            env.bra = env.cursor;
            env.slice_del();
            let v_8 = env.limit - env.cursor;
            'lab27: {
                env.ket = env.cursor;
                if !r_mark_ymus_(env, context) {
                    env.cursor = env.limit - v_8;
                    break 'lab27;
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if !r_mark_dur(env, context) {
            return false;
        }
        env.bra = env.cursor;
        env.slice_del();
        let v_9 = env.limit - env.cursor;
        'lab28: {
            env.ket = env.cursor;
            'lab29: {
                let v_10 = env.limit - env.cursor;
                if r_mark_sunuz(env, context) {
                    break 'lab29;
                }
                env.cursor = env.limit - v_10;
                if r_mark_lar(env, context) {
                    break 'lab29;
                }
                env.cursor = env.limit - v_10;
                if r_mark_yum(env, context) {
                    break 'lab29;
                }
                env.cursor = env.limit - v_10;
                if r_mark_sun(env, context) {
                    break 'lab29;
                }
                env.cursor = env.limit - v_10;
                if r_mark_yuz(env, context) {
                    break 'lab29;
                }
                env.cursor = env.limit - v_10;
            }
            if !r_mark_ymus_(env, context) {
                env.cursor = env.limit - v_9;
                break 'lab28;
            }
        }
    }
    env.bra = env.cursor;
    env.slice_del();
    true
}

pub(super) fn r_stem_suffix_chain_before_ki(env: &mut Env, context: &mut Context) -> bool {
    env.ket = env.cursor;
    if !r_mark_ki(env, context) {
        return false;
    }
    'lab0: {
        let v_1 = env.limit - env.cursor;
        if r_mark_da(env, context) {
            env.bra = env.cursor;
            env.slice_del();
            let v_2 = env.limit - env.cursor;
            'lab2: {
                env.ket = env.cursor;
                'lab3: {
                    let v_3 = env.limit - env.cursor;
                    if r_mark_lar(env, context) {
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_4 = env.limit - env.cursor;
                        'lab5: {
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_4;
                                break 'lab5;
                            }
                        }
                        break 'lab3;
                    }
                    env.cursor = env.limit - v_3;
                    if !r_mark_possessives(env, context) {
                        env.cursor = env.limit - v_2;
                        break 'lab2;
                    }
                    env.bra = env.cursor;
                    env.slice_del();
                    let v_5 = env.limit - env.cursor;
                    'lab6: {
                        env.ket = env.cursor;
                        if !r_mark_lar(env, context) {
                            env.cursor = env.limit - v_5;
                            break 'lab6;
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        if !r_stem_suffix_chain_before_ki(env, context) {
                            env.cursor = env.limit - v_5;
                            break 'lab6;
                        }
                    }
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if r_mark_nun(env, context) {
            env.bra = env.cursor;
            env.slice_del();
            let v_6 = env.limit - env.cursor;
            'lab8: {
                env.ket = env.cursor;
                'lab9: {
                    let v_7 = env.limit - env.cursor;
                    if r_mark_lari(env, context) {
                        env.bra = env.cursor;
                        env.slice_del();
                        break 'lab9;
                    }
                    env.cursor = env.limit - v_7;
                    'lab11: {
                        env.ket = env.cursor;
                        'lab12: {
                            let v_8 = env.limit - env.cursor;
                            if r_mark_possessives(env, context) {
                                break 'lab12;
                            }
                            env.cursor = env.limit - v_8;
                            if !r_mark_su(env, context) {
                                break 'lab11;
                            }
                        }
                        env.bra = env.cursor;
                        env.slice_del();
                        let v_9 = env.limit - env.cursor;
                        'lab14: {
                            env.ket = env.cursor;
                            if !r_mark_lar(env, context) {
                                env.cursor = env.limit - v_9;
                                break 'lab14;
                            }
                            env.bra = env.cursor;
                            env.slice_del();
                            if !r_stem_suffix_chain_before_ki(env, context) {
                                env.cursor = env.limit - v_9;
                                break 'lab14;
                            }
                        }
                        break 'lab9;
                    }
                    env.cursor = env.limit - v_7;
                    if !r_stem_suffix_chain_before_ki(env, context) {
                        env.cursor = env.limit - v_6;
                        break 'lab8;
                    }
                }
            }
            break 'lab0;
        }
        env.cursor = env.limit - v_1;
        if !r_mark_nda(env, context) {
            return false;
        }
        'lab15: {
            let v_10 = env.limit - env.cursor;
            if r_mark_lari(env, context) {
                env.bra = env.cursor;
                env.slice_del();
                break 'lab15;
            }
            env.cursor = env.limit - v_10;
            if r_mark_su(env, context) {
                env.bra = env.cursor;
                env.slice_del();
                let v_11 = env.limit - env.cursor;
                'lab18: {
                    env.ket = env.cursor;
                    if !r_mark_lar(env, context) {
                        env.cursor = env.limit - v_11;
                        break 'lab18;
                    }
                    env.bra = env.cursor;
                    env.slice_del();
                    if !r_stem_suffix_chain_before_ki(env, context) {
                        env.cursor = env.limit - v_11;
                        break 'lab18;
                    }
                }
                break 'lab15;
            }
            env.cursor = env.limit - v_10;
            if !r_stem_suffix_chain_before_ki(env, context) {
                return false;
            }
        }
    }
    true
}
