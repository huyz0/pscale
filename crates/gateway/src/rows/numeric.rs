//! Numerics as the client reads them in binary.

use pscale_exec::types::Numeric;

/// `numeric_send`: how many digits in base 10,000, the first one's weight, the sign, the digits
/// after the point, then the digits.
pub(crate) fn numeric_send(n: Numeric, out: &mut Vec<u8>) {
    let mut head = |count: usize, weight: i16, sign: u16, scale: u16| {
        out.extend_from_slice(&(count as u16).to_be_bytes());
        out.extend_from_slice(&weight.to_be_bytes());
        out.extend_from_slice(&sign.to_be_bytes());
        out.extend_from_slice(&scale.to_be_bytes());
    };
    if n.is_special() {
        let sign = match n.mantissa {
            0 => 0xC000,
            1 => 0xD000,
            _ => 0xF000,
        };
        return head(0, 0, sign, if n.is_nan() { 0 } else { 0x20 });
    }
    // The digits from the last, whose group may be part filled by the scale.
    let scale = usize::from(n.scale);
    let mut groups = [0u16; 12];
    let (mut used, mut rest) = (0, n.mantissa.unsigned_abs());
    let partial = scale % 4;
    if partial > 0 {
        let unit = 10u128.pow(partial as u32);
        groups[0] = (rest % unit) as u16 * 10u16.pow(4 - partial as u32);
        rest /= unit;
        used = 1;
    }
    while rest > 0 {
        groups[used] = (rest % 10_000) as u16;
        rest /= 10_000;
        used += 1;
    }
    // Zero groups at the end are not sent; the first of a number is none.
    let low = groups[..used].iter().take_while(|g| **g == 0).count();
    let digits = &groups[low..used];
    let weight = if digits.is_empty() {
        0
    } else {
        used as i16 - 1 - scale.div_ceil(4) as i16
    };
    head(
        digits.len(),
        weight,
        if n.mantissa < 0 { 0x4000 } else { 0 },
        n.scale,
    );
    for d in digits.iter().rev() {
        out.extend_from_slice(&d.to_be_bytes());
    }
}
