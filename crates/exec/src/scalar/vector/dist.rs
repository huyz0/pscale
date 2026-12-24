//! Loops over the elements of one vector or of two, which the compiler makes SIMD of. The bytes
//! need not be aligned, and both arguments are of one length.
//!
//! The sums are of `real`s, as pgvector's are, in 32 lanes: pgvector's compiler picks others, so the
//! last bits may differ from its results where a sum is not exact.

/// Lanes of one register, and how many registers a sum takes: enough that each addition need not
/// wait for the one before.
const WIDTH: usize = 8;
const REGISTERS: usize = 4;
const BLOCK: usize = WIDTH * REGISTERS * 4;

type Lanes = [f32; WIDTH];

#[inline(always)]
fn load(b: &[u8; WIDTH * 4]) -> Lanes {
    let b = b.as_chunks::<4>().0;
    std::array::from_fn(|i| f32::from_le_bytes(b[i]))
}

/// `N` sums over two vectors: `lanes` adds a register of each to them, and `one` an element of each,
/// one after another, for those that fill no register: so short vectors are summed as pgvector does.
#[inline(always)]
fn sums<const N: usize>(
    a: &[u8],
    b: &[u8],
    lanes: impl Fn(&mut [Lanes; N], Lanes, Lanes),
    one: impl Fn(&mut [f32; N], f32, f32),
) -> [f32; N] {
    let mut all = [[[0f32; WIDTH]; N]; REGISTERS];
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<BLOCK>(), b.as_chunks::<BLOCK>());
    for (a, b) in a.iter().zip(b) {
        let (a, b) = (a.as_chunks::<{ WIDTH * 4 }>().0, b.as_chunks().0);
        for (r, sum) in all.iter_mut().enumerate() {
            lanes(sum, load(&a[r]), load(&b[r]));
        }
    }
    let [mut sum, rest @ ..] = all;
    for other in rest {
        for (sum, other) in sum.iter_mut().zip(other) {
            for (s, o) in sum.iter_mut().zip(other) {
                *s += o;
            }
        }
    }
    let ((a, a_rest), (b, b_rest)) = (
        a_rest.as_chunks::<{ WIDTH * 4 }>(),
        b_rest.as_chunks::<{ WIDTH * 4 }>(),
    );
    for (a, b) in a.iter().zip(b) {
        lanes(&mut sum, load(a), load(b));
    }
    let mut sum = sum.map(|lanes| lanes.iter().sum());
    let (a, b) = (a_rest.as_chunks::<4>().0, b_rest.as_chunks::<4>().0);
    for (a, b) in a.iter().zip(b) {
        one(&mut sum, f32::from_le_bytes(*a), f32::from_le_bytes(*b));
    }
    sum
}

/// Adds the products of the lanes of `a` and `b` to `sum`.
#[inline(always)]
fn add_products(sum: &mut Lanes, a: Lanes, b: Lanes) {
    for i in 0..WIDTH {
        sum[i] = a[i].mul_add(b[i], sum[i]);
    }
}

/// The square of the distance.
pub fn l2_squared(a: &[u8], b: &[u8]) -> f32 {
    let lanes = |[sum]: &mut [Lanes; 1], a: Lanes, b: Lanes| {
        let d = std::array::from_fn(|i| a[i] - b[i]);
        add_products(sum, d, d);
    };
    let [sum] = sums(a, b, lanes, |[sum], a, b| {
        *sum = (a - b).mul_add(a - b, *sum);
    });
    sum
}

/// The inner product.
pub fn inner(a: &[u8], b: &[u8]) -> f32 {
    let lanes = |[sum]: &mut [Lanes; 1], a: Lanes, b: Lanes| add_products(sum, a, b);
    let [sum] = sums(a, b, lanes, |[sum], a, b| *sum = a.mul_add(b, *sum));
    sum
}

/// The inner products of `a` and `b`, of `a` with itself and of `b` with itself.
pub fn products(a: &[u8], b: &[u8]) -> (f32, f32, f32) {
    let lanes = |[ab, aa, bb]: &mut [Lanes; 3], a: Lanes, b: Lanes| {
        add_products(ab, a, b);
        add_products(aa, a, a);
        add_products(bb, b, b);
    };
    let [ab, aa, bb] = sums(a, b, lanes, |[ab, aa, bb], a, b| {
        *ab = a.mul_add(b, *ab);
        *aa = a.mul_add(a, *aa);
        *bb = b.mul_add(b, *bb);
    });
    (ab, aa, bb)
}

/// The sum of the differences.
pub fn l1(a: &[u8], b: &[u8]) -> f32 {
    let lanes = |[sum]: &mut [Lanes; 1], a: Lanes, b: Lanes| {
        for i in 0..WIDTH {
            sum[i] += (a[i] - b[i]).abs();
        }
    };
    let [sum] = sums(a, b, lanes, |[sum], a, b| *sum += (a - b).abs());
    sum
}

/// The sum of the squares, in double precision.
pub fn square_sum(a: &[u8]) -> f64 {
    let (chunks, rest) = a.as_chunks::<{ WIDTH * 4 }>();
    let mut sum = [0f64; WIDTH];
    for v in chunks.iter().map(load) {
        for i in 0..WIDTH {
            sum[i] += f64::from(v[i]) * f64::from(v[i]);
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
    let blocks = a.chunks(BLOCK).zip(b.chunks(BLOCK));
    blocks.into_iter().all(|(a, b)| {
        let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
        a.iter().zip(b).fold(true, |same, (a, b)| {
            same & (f32::from_le_bytes(*a) == f32::from_le_bytes(*b))
        })
    })
}
