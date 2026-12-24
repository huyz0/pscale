// Written by scripts/snowball.py from Snowball 2.2.0's romanian.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("", -1, 3), w("I", 0, 1), w("U", 0, 2),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("ea", -1, 3), w("aţia", -1, 7), w("aua", -1, 2), w("iua", -1, 4), w("aţie", -1, 7), w("ele", -1, 3),
    w("ile", -1, 5), w("iile", 6, 4), w("iei", -1, 4), w("atei", -1, 6), w("ii", -1, 4), w("ului", -1, 1),
    w("ul", -1, 1), w("elor", -1, 3), w("ilor", -1, 4), w("iilor", 14, 4),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("icala", -1, 4), w("iciva", -1, 4), w("ativa", -1, 5), w("itiva", -1, 6), w("icale", -1, 4), w("aţiune", -1, 5),
    w("iţiune", -1, 6), w("atoare", -1, 5), w("itoare", -1, 6), w("ătoare", -1, 5), w("icitate", -1, 4),
    w("abilitate", -1, 1), w("ibilitate", -1, 2), w("ivitate", -1, 3), w("icive", -1, 4), w("ative", -1, 5),
    w("itive", -1, 6), w("icali", -1, 4), w("atori", -1, 5), w("icatori", 18, 4), w("itori", -1, 6), w("ători", -1, 5),
    w("icitati", -1, 4), w("abilitati", -1, 1), w("ivitati", -1, 3), w("icivi", -1, 4), w("ativi", -1, 5),
    w("itivi", -1, 6), w("icităi", -1, 4), w("abilităi", -1, 1), w("ivităi", -1, 3), w("icităţi", -1, 4),
    w("abilităţi", -1, 1), w("ivităţi", -1, 3), w("ical", -1, 4), w("ator", -1, 5), w("icator", 35, 4),
    w("itor", -1, 6), w("ător", -1, 5), w("iciv", -1, 4), w("ativ", -1, 5), w("itiv", -1, 6), w("icală", -1, 4),
    w("icivă", -1, 4), w("ativă", -1, 5), w("itivă", -1, 6),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ica", -1, 1), w("abila", -1, 1), w("ibila", -1, 1), w("oasa", -1, 1), w("ata", -1, 1), w("ita", -1, 1),
    w("anta", -1, 1), w("ista", -1, 3), w("uta", -1, 1), w("iva", -1, 1), w("ic", -1, 1), w("ice", -1, 1),
    w("abile", -1, 1), w("ibile", -1, 1), w("isme", -1, 3), w("iune", -1, 2), w("oase", -1, 1), w("ate", -1, 1),
    w("itate", 17, 1), w("ite", -1, 1), w("ante", -1, 1), w("iste", -1, 3), w("ute", -1, 1), w("ive", -1, 1),
    w("ici", -1, 1), w("abili", -1, 1), w("ibili", -1, 1), w("iuni", -1, 2), w("atori", -1, 1), w("osi", -1, 1),
    w("ati", -1, 1), w("itati", 30, 1), w("iti", -1, 1), w("anti", -1, 1), w("isti", -1, 3), w("uti", -1, 1),
    w("işti", -1, 3), w("ivi", -1, 1), w("ităi", -1, 1), w("oşi", -1, 1), w("ităţi", -1, 1), w("abil", -1, 1),
    w("ibil", -1, 1), w("ism", -1, 3), w("ator", -1, 1), w("os", -1, 1), w("at", -1, 1), w("it", -1, 1),
    w("ant", -1, 1), w("ist", -1, 3), w("ut", -1, 1), w("iv", -1, 1), w("ică", -1, 1), w("abilă", -1, 1),
    w("ibilă", -1, 1), w("oasă", -1, 1), w("ată", -1, 1), w("ită", -1, 1), w("antă", -1, 1), w("istă", -1, 3),
    w("ută", -1, 1), w("ivă", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("ea", -1, 1), w("ia", -1, 1), w("esc", -1, 1), w("ăsc", -1, 1), w("ind", -1, 1), w("ând", -1, 1), w("are", -1, 1),
    w("ere", -1, 1), w("ire", -1, 1), w("âre", -1, 1), w("se", -1, 2), w("ase", 10, 1), w("sese", 10, 2),
    w("ise", 10, 1), w("use", 10, 1), w("âse", 10, 1), w("eşte", -1, 1), w("ăşte", -1, 1), w("eze", -1, 1),
    w("ai", -1, 1), w("eai", 19, 1), w("iai", 19, 1), w("sei", -1, 2), w("eşti", -1, 1), w("ăşti", -1, 1),
    w("ui", -1, 1), w("ezi", -1, 1), w("aşi", -1, 1), w("seşi", -1, 2), w("aseşi", 28, 1), w("seseşi", 28, 2),
    w("iseşi", 28, 1), w("useşi", 28, 1), w("âseşi", 28, 1), w("işi", -1, 1), w("uşi", -1, 1), w("âşi", -1, 1),
    w("âi", -1, 1), w("aţi", -1, 2), w("eaţi", 38, 1), w("iaţi", 38, 1), w("eţi", -1, 2), w("iţi", -1, 2),
    w("arăţi", -1, 1), w("serăţi", -1, 2), w("aserăţi", 44, 1), w("seserăţi", 44, 2), w("iserăţi", 44, 1),
    w("userăţi", 44, 1), w("âserăţi", 44, 1), w("irăţi", -1, 1), w("urăţi", -1, 1), w("ârăţi", -1, 1), w("âţi", -1, 2),
    w("am", -1, 1), w("eam", 54, 1), w("iam", 54, 1), w("em", -1, 2), w("asem", 57, 1), w("sesem", 57, 2),
    w("isem", 57, 1), w("usem", 57, 1), w("âsem", 57, 1), w("im", -1, 2), w("ăm", -1, 2), w("arăm", 64, 1),
    w("serăm", 64, 2), w("aserăm", 66, 1), w("seserăm", 66, 2), w("iserăm", 66, 1), w("userăm", 66, 1),
    w("âserăm", 66, 1), w("irăm", 64, 1), w("urăm", 64, 1), w("ârăm", 64, 1), w("âm", -1, 2), w("au", -1, 1),
    w("eau", 76, 1), w("iau", 76, 1), w("indu", -1, 1), w("ându", -1, 1), w("ez", -1, 1), w("ească", -1, 1),
    w("ară", -1, 1), w("seră", -1, 2), w("aseră", 84, 1), w("seseră", 84, 2), w("iseră", 84, 1), w("useră", 84, 1),
    w("âseră", 84, 1), w("iră", -1, 1), w("ură", -1, 1), w("âră", -1, 1), w("ează", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("a", -1, 1), w("e", -1, 1), w("ie", 1, 1), w("i", -1, 1), w("ă", -1, 1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 32, 0, 0, 4,
];
