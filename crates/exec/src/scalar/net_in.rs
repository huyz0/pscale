//! How an `inet` and a `cidr` are read: a port of Postgres's
//! `inet_net_pton.c`.

use super::net::Net;

/// Digits from `at`, which moves past them; `None` if there are none or
/// they are more than `most`.
fn number(b: &[u8], at: &mut usize, most: u32) -> Option<u8> {
    let from = *at;
    let mut n = 0u32;
    while let Some(d) = b.get(*at).filter(|c| c.is_ascii_digit()) {
        n = n * 10 + u32::from(d - b'0');
        if n > most {
            return None;
        }
        *at += 1;
    }
    (*at > from).then_some(n as u8)
}

/// The bits after a `/` at `at`, which end the text; none if it ends here.
fn suffix(b: &[u8], mut at: usize) -> Option<Option<u8>> {
    if at == b.len() {
        return Some(None);
    }
    if b[at] != b'/' {
        return None;
    }
    at += 1;
    let bits = number(b, &mut at, 32)?;
    (at == b.len()).then_some(Some(bits))
}

fn v4(octets: [u8; 4], bits: u8) -> Net {
    Net {
        v6: false,
        bits,
        addr: u128::from(u32::from_be_bytes(octets)) << 96,
    }
}

/// `inet_net_pton_ipv4`: all four bytes, or as many as the bits need.
pub(super) fn v4_in(b: &[u8]) -> Option<Net> {
    let (mut octets, mut n, mut at) = ([0; 4], 0, 0);
    while b.get(at).is_some_and(u8::is_ascii_digit) {
        *octets.get_mut(n)? = number(b, &mut at, 255)?;
        n += 1;
        match b.get(at) {
            None | Some(b'/') => break,
            Some(b'.') => at += 1,
            _ => return None,
        }
    }
    let bits = match suffix(b, at)? {
        Some(bits) if n > 0 => bits,
        None if n == 4 => 32,
        _ => return None,
    };
    (usize::from(bits / 8) <= n).then(|| v4(octets, bits))
}

/// `inet_cidr_pton_ipv4`: the bits follow from the first byte's class if
/// they are not told; the bytes may be one hexadecimal number.
pub(super) fn v4_cidr(b: &[u8]) -> Option<Net> {
    let (mut octets, mut n, mut at) = ([0; 4], 0, 0);
    let hex = |at: usize| b.get(at).and_then(|c| char::from(*c).to_digit(16));
    if matches!(b, [b'0', b'x' | b'X', ..]) && hex(2).is_some() {
        at = 2;
        while let Some(high) = hex(at) {
            let low = hex(at + 1);
            *octets.get_mut(n)? = (high << 4 | low.unwrap_or(0)) as u8;
            n += 1;
            at += if low.is_some() { 2 } else { 1 };
        }
    } else {
        loop {
            let octet = number(b, &mut at, 255)?;
            *octets.get_mut(n)? = octet;
            n += 1;
            match b.get(at) {
                None | Some(b'/') => break,
                Some(b'.') => at += 1,
                _ => return None,
            }
        }
    }
    let bits = suffix(b, at)?.unwrap_or_else(|| {
        let class = match octets[0] {
            240.. => 32,
            224.. => 8,
            192.. => 24,
            128.. => 16,
            _ => 8,
        };
        match class.max(8 * n as u8) {
            8 if octets[0] == 224 => 4,
            bits => bits,
        }
    });
    Some(v4(octets, bits))
}

/// Bits of a network after an IPv6 address (`getbits`).
fn v6_bits(b: &[u8]) -> Option<u8> {
    let mut at = 0;
    let bits = number(b, &mut at, 128)?;
    (at == b.len() && (b[0] != b'0' || at == 1)).then_some(bits)
}

/// The IPv4 address an IPv6 one may end in, and bits after it (`getv4`).
fn v6_tail(b: &[u8]) -> Option<(Vec<u8>, u8)> {
    let (mut octets, mut at) = (Vec::with_capacity(4), 0);
    loop {
        // An empty one is zero, but for the last.
        let from = at;
        let octet = number(b, &mut at, 255);
        let octet = match octet {
            None if at == from && at < b.len() => 0,
            o => o?,
        };
        if b[from] == b'0' && at > from + 1 || octets.len() == 4 {
            return None;
        }
        octets.push(octet);
        match b.get(at) {
            None => return Some((octets, 128)),
            Some(b'/') => return Some((octets, v6_bits(&b[at + 1..])?)),
            Some(b'.') => at += 1,
            _ => return None,
        }
    }
}

/// `inet_cidr_pton_ipv6`.
pub(super) fn v6_in(b: &[u8]) -> Option<Net> {
    let mut words = [0u8; 16];
    // How many bytes there are, and how many before the `::`.
    let (mut n, mut gap) = (0, None);
    let mut at = usize::from(b.starts_with(b"::"));
    if b[0] == b':' && at == 0 {
        return None;
    }
    let (mut from, mut word, mut digits) = (at, 0u32, 0);
    let mut bits = 128;
    while let Some(&c) = b.get(at) {
        at += 1;
        if let Some(d) = char::from(c).to_digit(16) {
            word = word << 4 | d;
            digits += 1;
            if digits > 4 {
                return None;
            }
            continue;
        }
        match c {
            b':' => {
                from = at;
                if digits == 0 {
                    if gap.replace(n).is_some() {
                        return None;
                    }
                    continue;
                }
                if at == b.len() {
                    return None;
                }
                words
                    .get_mut(n..n + 2)?
                    .copy_from_slice(&(word as u16).to_be_bytes());
                n += 2;
                (word, digits) = (0, 0);
            }
            b'.' if n + 4 <= 16 => {
                let (tail, tail_bits) = v6_tail(&b[from..])?;
                // Fewer than four leave zeros after them.
                words[n..n + tail.len()].copy_from_slice(&tail);
                n += 4;
                (digits, bits) = (0, tail_bits);
                break;
            }
            b'/' => {
                bits = v6_bits(&b[at..])?;
                break;
            }
            _ => return None,
        }
    }
    if digits > 0 {
        words
            .get_mut(n..n + 2)?
            .copy_from_slice(&(word as u16).to_be_bytes());
        n += 2;
    }
    match gap {
        Some(gap) if n < 16 => {
            words.copy_within(gap..n, 16 - (n - gap));
            words[gap..16 - (n - gap)].fill(0);
        }
        None if n == 16 => {}
        _ => return None,
    }
    Some(Net {
        v6: true,
        bits,
        addr: u128::from_be_bytes(words),
    })
}
