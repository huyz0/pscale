//! Loops over the elements of one vector or of two, which the compiler makes SIMD of. The bytes
//! need not be aligned, and both arguments are of one length.
//!
//! The sums are of `real`s, as pgvector's are, in 32 lanes: pgvector's compiler picks others. So the last bits
//! may differ from its results where a sum is not exact, and where a sum of some elements is past the
//! largest `real`, one may be infinite and the other NaN.

/// The lanes of a register.
const WIDTH: usize = 8;

/// Adds the elements of `a` and `b`, `W` of each, to the first `W` lanes of `N` sums.
#[inline(always)]
fn step<const W: usize, const LANES: usize, const N: usize>(
    sums: &mut [[f32; LANES]; N],
    (a, b): (&[u8], &[u8]),
    add: impl Fn([f32; N], f32, f32) -> [f32; N],
) {
    let load = |v: &[u8]| -> [f32; W] {
        let v = v.as_chunks::<4>().0;
        std::array::from_fn(|i| f32::from_le_bytes(v[i]))
    };
    let (a, b) = (load(a), load(b));
    for i in 0..W {
        let sum = add(std::array::from_fn(|n| sums[n][i]), a[i], b[i]);
        for n in 0..N {
            sums[n][i] = sum[n];
        }
    }
}

/// The registers of each sum added up to one. A call, as is [`total`]: where the compiler sees how the
/// lanes are added up in the end, it takes registers of two and four lanes for the loop too, at half
/// the speed.
#[inline(never)]
fn narrow<const LANES: usize, const N: usize>(
    sums: &[[f32; LANES]; N],
    out: &mut [[f32; WIDTH]; N],
) {
    for (out, sum) in out.iter_mut().zip(sums) {
        for register in sum.as_chunks::<WIDTH>().0 {
            for (lane, v) in out.iter_mut().zip(register) {
                *lane += v;
            }
        }
    }
}

/// The lanes of each sum added up.
#[inline(never)]
fn total<const N: usize>(sums: &[[f32; WIDTH]; N]) -> [f32; N] {
    let mut totals = [0f32; N];
    for (total, [a, b, c, d, e, f, g, h]) in totals.iter_mut().zip(sums) {
        *total = ((a + e) + (c + g)) + ((b + f) + (d + h));
    }
    totals
}

/// `N` sums over two vectors, to which `add` adds an element of each. Those that fill no register go
/// one after another, so short vectors are summed as pgvector does.
///
/// A sum has `LANES` lanes in blocks of `BLOCK` bytes, so many registers that an addition need not
/// wait for the one before.
#[inline(always)]
fn sums<const LANES: usize, const BLOCK: usize, const N: usize>(
    a: &[u8],
    b: &[u8],
    add: impl Fn([f32; N], f32, f32) -> [f32; N] + Copy,
) -> [f32; N] {
    const { assert!(BLOCK == LANES * 4) };
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<BLOCK>(), b.as_chunks::<BLOCK>());
    let mut lanes = [[0f32; LANES]; N];
    for (a, b) in a.iter().zip(b) {
        step::<LANES, LANES, N>(&mut lanes, (a, b), add);
    }
    let ((a, a_rest), (b, b_rest)) = (
        a_rest.as_chunks::<{ WIDTH * 4 }>(),
        b_rest.as_chunks::<{ WIDTH * 4 }>(),
    );
    for (a, b) in a.iter().zip(b) {
        step::<WIDTH, LANES, N>(&mut lanes, (a, b), add);
    }
    let rest = a_rest
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b_rest.as_chunks::<4>().0);
    let mut register = [[0f32; WIDTH]; N];
    narrow(&lanes, &mut register);
    rest.fold(total(&register), |sum, (a, b)| {
        add(sum, f32::from_le_bytes(*a), f32::from_le_bytes(*b))
    })
}

/// The square of the distance.
pub fn l2_squared(a: &[u8], b: &[u8]) -> f32 {
    let [sum] = sums::<32, 128, 1>(a, b, |[sum], a, b| [(a - b).mul_add(a - b, sum)]);
    sum
}

/// The inner product.
pub fn inner(a: &[u8], b: &[u8]) -> f32 {
    let [sum] = sums::<32, 128, 1>(a, b, |[sum], a, b| [a.mul_add(b, sum)]);
    sum
}

/// The inner products of `a` and `b`, and of `a` with itself: as [`inner`] gives them.
pub fn products(a: &[u8], b: &[u8]) -> (f32, f32) {
    let [ab, aa] = sums::<32, 128, 2>(a, b, |[ab, aa], a, b| [a.mul_add(b, ab), a.mul_add(a, aa)]);
    (ab, aa)
}

/// [`products`], and that of `b` with itself.
pub fn products_of_both(a: &[u8], b: &[u8]) -> (f32, f32, f32) {
    let [ab, aa, bb] = sums::<32, 128, 3>(a, b, |[ab, aa, bb], a, b| {
        [a.mul_add(b, ab), a.mul_add(a, aa), b.mul_add(b, bb)]
    });
    (ab, aa, bb)
}

/// The sum of the differences.
pub fn l1(a: &[u8], b: &[u8]) -> f32 {
    let [sum] = sums::<32, 128, 1>(a, b, |[sum], a, b| [sum + (a - b).abs()]);
    sum
}

/// The sum of the squares, in double precision.
pub fn square_sum(a: &[u8]) -> f64 {
    let (chunks, rest) = a.as_chunks::<{ WIDTH * 4 }>();
    let mut sum = [0f64; WIDTH];
    for v in chunks {
        for (sum, v) in sum.iter_mut().zip(v.as_chunks::<4>().0) {
            let v = f64::from(f32::from_le_bytes(*v));
            *sum += v * v;
        }
    }
    let rest = rest.as_chunks::<4>().0.iter();
    rest.map(|b| f64::from(f32::from_le_bytes(*b)))
        .fold(sum.iter().sum(), |sum, v| sum + v * v)
}

/// Whether no element is infinite or NaN.
pub fn all_finite(a: &[u8]) -> bool {
    const EXPONENT: u32 = 0x7f80_0000;
    let each = a.as_chunks::<4>().0.iter();
    // Without an early end, so that it is one loop over registers.
    each.fold(true, |ok, b| {
        ok & (u32::from_le_bytes(*b) & EXPONENT != EXPONENT)
    })
}

/// Whether all elements are the same.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    let blocks = a.chunks(128).zip(b.chunks(128));
    blocks.into_iter().all(|(a, b)| {
        let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
        a.iter().zip(b).fold(true, |same, (a, b)| {
            same & (f32::from_le_bytes(*a) == f32::from_le_bytes(*b))
        })
    })
}
