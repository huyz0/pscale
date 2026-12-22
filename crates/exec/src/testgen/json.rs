//! JSON texts.

use super::Rng;

const NUMBERS: [&str; 24] = [
    "0",
    "-0",
    "0.0",
    "1",
    "1.0",
    "1.00",
    "10",
    "1e1",
    "0.1",
    "-1",
    "-1.5",
    "2e-3",
    "127",
    "128",
    "-128",
    "-129",
    "65536",
    "9223372036854775807",
    "9223372036854775808",
    "123456789012345678.5",
    "99999999999999999999999999999999999999",
    "1e38",
    "1.0e39",
    "-12345678901234567890123456789012345678901.50",
];

const STRINGS: [&str; 14] = [
    "",
    "a",
    "b",
    "c",
    "ab",
    "ba",
    "é",
    "a b",
    "null",
    "1",
    "\\n\\\"",
    "\\u00e9",
    "\\ud83d\\ude04",
    "a longer string than most",
];

fn blank(rng: &mut Rng, out: &mut String) {
    if rng.chance(8) {
        out.push_str(rng.pick(&[" ", "\n", "\t ", "  "]));
    }
}

fn string(rng: &mut Rng, out: &mut String) {
    out.push('"');
    out.push_str(rng.pick(&STRINGS));
    out.push('"');
}

/// Appends a value in which containers nest at most so deep.
fn write(rng: &mut Rng, depth: usize, out: &mut String) {
    blank(rng, out);
    match rng.below(if depth == 0 { 6 } else { 10 }) {
        0 => out.push_str("null"),
        1 => out.push_str(rng.pick(&["true", "false"])),
        2 | 3 => out.push_str(rng.pick(&NUMBERS)),
        4 | 5 => string(rng, out),
        6 | 7 => {
            out.push('[');
            for i in 0..rng.below(4) {
                if i > 0 {
                    out.push(',');
                }
                write(rng, depth - 1, out);
            }
            out.push(']');
        }
        _ => {
            out.push('{');
            for i in 0..rng.below(4) {
                if i > 0 {
                    out.push(',');
                }
                blank(rng, out);
                string(rng, out);
                blank(rng, out);
                out.push(':');
                write(rng, depth - 1, out);
            }
            out.push('}');
        }
    }
    blank(rng, out);
}

/// A small JSON text, whose parts are often those of another.
pub fn json(rng: &mut Rng) -> String {
    let mut out = String::new();
    let depth = rng.below(4) as usize;
    write(rng, depth, &mut out);
    out
}
