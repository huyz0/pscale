//! The names of columns in a plan.

use crate::ir::ColId;

/// `c<id>`, written without the formatting machinery (a projection names every column).
pub(in crate::plan) fn name(id: ColId) -> String {
    let mut digits = [0u8; 10];
    let mut n = id;
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let mut s = String::with_capacity(1 + digits.len() - i);
    s.push('c');
    for &d in &digits[i..] {
        s.push(char::from(d));
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn column_names_are_c_and_the_id() {
        assert_eq!(super::name(0), "c0");
        assert_eq!(super::name(7), "c7");
        assert_eq!(super::name(4_294_967_295), "c4294967295");
    }
}
