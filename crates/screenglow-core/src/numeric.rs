//! Floating-point helpers whose results match the Python reference bit for bit.
//!
//! The reference computes distances with `math.hypot` and `math.dist`, which use CPython's
//! compensated `vector_norm` rather than a naive square root of a sum. Nearest-pixel
//! tie-breaks and strict radius tests in the spatial bake depend on those exact values, so
//! the same algorithm is reproduced here.

/// Euclidean norm of the given components, computed like CPython 3.12 `math.hypot`.
pub fn hypot(components: &[f64]) -> f64 {
    let mut max = 0.0_f64;
    let mut found_nan = false;
    let mut values = [0.0_f64; 4];
    let mut heap = Vec::new();
    let buffer: &mut [f64] = if components.len() <= values.len() {
        &mut values[..components.len()]
    } else {
        heap.resize(components.len(), 0.0);
        &mut heap
    };
    for (slot, value) in buffer.iter_mut().zip(components) {
        let magnitude = value.abs();
        found_nan |= magnitude.is_nan();
        if magnitude > max {
            max = magnitude;
        }
        *slot = magnitude;
    }
    vector_norm(buffer, max, found_nan)
}

/// Distance between two points, computed like CPython 3.12 `math.dist`.
pub fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    hypot(&[a[0] - b[0], a[1] - b[1], a[2] - b[2]])
}

/// Sum of floats as computed by CPython 3.12 `sum()` with its default integer start.
///
/// The first float is taken exactly and the rest are added with Neumaier compensation.
pub fn py_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut values = values.into_iter();
    let Some(first) = values.next() else {
        return 0.0;
    };
    // The integer start converts the first float exactly (and turns -0.0 into 0.0).
    let mut total = 0.0 + first;
    let mut compensation = 0.0_f64;
    for value in values {
        let next = total + value;
        if total.abs() >= value.abs() {
            compensation += (total - next) + value;
        } else {
            compensation += (value - next) + total;
        }
        total = next;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

/// Python's float modulo: the result takes the sign of the divisor.
pub fn py_mod(value: f64, divisor: f64) -> f64 {
    let remainder = value % divisor;
    if remainder == 0.0 {
        0.0_f64.copysign(divisor)
    } else if (remainder < 0.0) != (divisor < 0.0) {
        remainder + divisor
    } else {
        remainder
    }
}

/// Python's `round()` to an integer-valued float: ties go to the even neighbor.
pub fn round_half_even(value: f64) -> f64 {
    value.round_ties_even()
}

/// Rounds a channel value like Python `round()` and saturates it into a byte.
pub fn channel_u8(value: f64) -> u8 {
    let rounded = round_half_even(value);
    if rounded.is_nan() || rounded <= 0.0 {
        0
    } else if rounded >= 255.0 {
        u8::MAX
    } else {
        // The value is integral and inside 1..=254 here.
        u8::try_from(trunc_i64(rounded)).unwrap_or(u8::MAX)
    }
}

/// Truncates toward zero like Python `int()` on a finite float, saturating at the `i64` range.
pub fn trunc_i64(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    let truncated = value.trunc();
    if truncated >= 9.223_372_036_854_775e18 {
        i64::MAX
    } else if truncated <= -9.223_372_036_854_775e18 {
        i64::MIN
    } else {
        // In range and integral, so the conversion is exact.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the value is integral and inside the i64 range"
        )]
        let result = truncated as i64;
        result
    }
}

/// Converts a non-negative integral float index to `usize`, clamping negatives and NaN to zero.
pub fn index_from_f64(value: f64) -> usize {
    usize::try_from(trunc_i64(value)).unwrap_or(0)
}

/// Lossless product of two floats as a high part and its rounding error.
fn dl_mul(x: f64, y: f64) -> (f64, f64) {
    let high = x * y;
    let low = x.mul_add(y, -high);
    (high, low)
}

/// Lossless sum of two floats when `|a| >= |b|`.
fn dl_fast_sum(a: f64, b: f64) -> (f64, f64) {
    let high = a + b;
    let low = (a - high) + b;
    (high, low)
}

/// Splits a finite non-zero float into a mantissa in [0.5, 1) and a power-of-two exponent.
fn frexp_exponent(value: f64) -> i32 {
    let bits = value.to_bits();
    let biased = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    if biased == 0 {
        // Subnormal: normalize by scaling with 2^64 first.
        return frexp_exponent(value * f64::from_bits(0x43f0_0000_0000_0000)) - 64;
    }
    biased - 1022
}

fn ldexp_one(exponent: i32) -> f64 {
    // 2^exponent; split the exponent when the result or the factor leaves the normal range.
    if let Ok(biased @ 1..=2046) = u64::try_from(exponent + 1023) {
        f64::from_bits(biased << 52)
    } else {
        let half = exponent / 2;
        ldexp_one(half) * ldexp_one(exponent - half)
    }
}

fn vector_norm(values: &mut [f64], max: f64, found_nan: bool) -> f64 {
    if max.is_infinite() {
        return max;
    }
    if found_nan {
        return f64::NAN;
    }
    if max == 0.0 || values.len() <= 1 {
        return max;
    }
    let max_e = frexp_exponent(max);
    if max_e < -1023 {
        for value in values.iter_mut() {
            *value /= f64::MIN_POSITIVE;
        }
        return f64::MIN_POSITIVE * vector_norm(values, max / f64::MIN_POSITIVE, found_nan);
    }
    let scale = ldexp_one(-max_e);
    let mut csum = 1.0_f64;
    let mut frac1 = 0.0_f64;
    let mut frac2 = 0.0_f64;
    for value in values.iter() {
        let x = value * scale;
        let (square, square_low) = dl_mul(x, x);
        let (sum, sum_low) = dl_fast_sum(csum, square);
        csum = sum;
        frac1 += square_low;
        frac2 += sum_low;
    }
    let mut h = (csum - 1.0 + (frac1 + frac2)).sqrt();
    let (product, product_low) = dl_mul(-h, h);
    let (sum, sum_low) = dl_fast_sum(csum, product);
    csum = sum;
    frac1 += product_low;
    frac2 += sum_low;
    let x = csum - 1.0 + (frac1 + frac2);
    h += x / (2.0 * h);
    h / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypot_matches_simple_cases() {
        assert_eq!(hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(hypot(&[-3.0, 4.0, 0.0]), 5.0);
        assert_eq!(hypot(&[2.0]), 2.0);
        assert_eq!(hypot(&[]), 0.0);
        assert!(hypot(&[f64::NAN, 1.0]).is_nan());
        assert_eq!(hypot(&[f64::INFINITY, f64::NAN]), f64::INFINITY);
    }

    #[test]
    fn compensated_math_handles_large_and_subnormal_inputs() {
        let tiny = f64::from_bits(1);
        assert_eq!(hypot(&[tiny, tiny]), tiny);
        assert_eq!(hypot(&[f64::MAX, f64::MAX]), f64::INFINITY);
        assert!((hypot(&[3e300, 4e300]) / 5e300 - 1.0).abs() < 1e-15);
        assert_eq!(py_sum([1e16, 1.0, -1e16]), 1.0);
    }

    #[test]
    fn python_modulo_and_rounding() {
        assert_eq!(py_mod(-1.0, 3.0), 2.0);
        assert_eq!(py_mod(-1e-20, 1.0), 1.0);
        assert_eq!(py_mod(7.5, 2.0), 1.5);
        assert_eq!(round_half_even(2.5), 2.0);
        assert_eq!(round_half_even(3.5), 4.0);
        assert_eq!(channel_u8(127.5), 128);
        assert_eq!(channel_u8(126.5), 126);
        assert_eq!(channel_u8(300.0), 255);
        assert_eq!(channel_u8(-4.0), 0);
        assert_eq!(trunc_i64(-1.7), -1);
        assert_eq!(index_from_f64(-0.5), 0);
    }
}
