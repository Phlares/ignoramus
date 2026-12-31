//! Quantiles of Student's t, chi-square and F, by bisection on their distribution functions.
use crate::Error;
use std::f64::consts::TAU;

/// The p-quantile of Student's t on `df` degrees of freedom.
pub fn t(p: f64, df: f64) -> Result<f64, Error> {
    validate(p, &[df])?;
    // T^2 has the F distribution on (1, df), and T is symmetric about 0.
    let within = (2.0 * p - 1.0).abs();
    if within == 0.0 {
        return Ok(0.0);
    }
    Ok(f(within, 1.0, df)?.sqrt().copysign(p - 0.5))
}

/// The p-quantile of chi-square on `df` degrees of freedom.
pub fn chi_square(p: f64, df: f64) -> Result<f64, Error> {
    validate(p, &[df])?;
    let below = |x: f64| gamma_p(df / 2.0, x / 2.0) < p;
    let mut hi = df;
    while below(hi) {
        hi *= 2.0;
    }
    Ok(bisect(0.0, hi, below))
}

/// The p-quantile of F on (`d1`, `d2`) degrees of freedom.
pub fn f(p: f64, d1: f64, d2: f64) -> Result<f64, Error> {
    validate(p, &[d1, d2])?;
    // d1 F / (d1 F + d2) has the beta distribution on (d1 / 2, d2 / 2).
    let x = bisect(0.0, 1.0, |x| beta_i(d1 / 2.0, d2 / 2.0, x) < p);
    Ok(d2 * x / (d1 * (1.0 - x)))
}

fn validate(p: f64, counts: &[f64]) -> Result<(), Error> {
    if !(p > 0.0 && p < 1.0) {
        return Err(Error::Parameter("p"));
    }
    if !counts.iter().all(|&d| d.is_finite() && d > 0.0) {
        return Err(Error::Parameter("df"));
    }
    Ok(())
}

/// The point of `[lo, hi]` where `below` turns from true to false, to the last bit.
fn bisect(mut lo: f64, mut hi: f64, below: impl Fn(f64) -> bool) -> f64 {
    loop {
        let mid = lo + (hi - lo) / 2.0;
        if mid <= lo || mid >= hi {
            return mid;
        }
        if below(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
}

/// ln Γ(x) for x > 0: Lanczos's approximation with g = 7 and nine coefficients.
fn ln_gamma(x: f64) -> f64 {
    const C: [f64; 8] = [
        676.5203681218851,
        -1259.1392167224028,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507343278686905,
        -0.13857109526572012,
        9.984_369_578_019_572e-6,
        1.5056327351493116e-7,
    ];
    let sum = (1..).zip(C).fold(0.999_999_999_999_809_9, |sum, (i, c)| {
        sum + c / (x - 1.0 + f64::from(i))
    });
    let w = x + 6.5;
    0.5 * TAU.ln() + (x - 0.5) * w.ln() - w + sum.ln()
}

/// The continued fraction b0 + a1 / (b1 + a2 / (b2 + ...)) by Lentz's method, for the pairs
/// (a, b) that `term` gives at 1, 2, ....
fn fraction(b0: f64, term: impl Fn(f64) -> (f64, f64)) -> f64 {
    const TINY: f64 = 1e-300;
    let off_zero = |x: f64| if x.abs() < TINY { TINY } else { x };
    let mut value = off_zero(b0);
    let (mut c, mut d) = (value, 0.0);
    for i in 1..100_000 {
        let (a, b) = term(f64::from(i));
        d = 1.0 / off_zero(b + a * d);
        c = off_zero(b + a / c);
        value *= c * d;
        if (c * d - 1.0).abs() < f64::EPSILON {
            break;
        }
    }
    value
}

/// The regularised lower incomplete gamma function P(a, x).
fn gamma_p(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let front = (a * x.ln() - x - ln_gamma(a)).exp();
    if x < a + 1.0 {
        let (mut term, mut sum, mut n) = (1.0 / a, 1.0 / a, a);
        while term > sum * f64::EPSILON {
            n += 1.0;
            term *= x / n;
            sum += term;
        }
        front * sum
    } else {
        1.0 - front / fraction(x + 1.0 - a, |i| (i * (a - i), x + 2.0 * i + 1.0 - a))
    }
}

/// The regularised incomplete beta function I_x(a, b).
fn beta_i(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    // The fraction converges fast below the mean; the other side is its mirror image.
    if x > (a + 1.0) / (a + b + 2.0) {
        return 1.0 - beta_i(b, a, 1.0 - x);
    }
    let ln_beta = ln_gamma(a) + ln_gamma(b) - ln_gamma(a + b);
    let front = (a * x.ln() + b * (-x).ln_1p() - ln_beta).exp() / a;
    let term = |i: f64| {
        let m = (i / 2.0).floor();
        let top = if i % 2.0 == 0.0 {
            m * (b - m) / ((a + i - 1.0) * (a + i))
        } else {
            -(a + m) * (a + b + m) / ((a + i - 1.0) * (a + i))
        };
        (top * x, 1.0)
    };
    front / fraction(1.0, term)
}
