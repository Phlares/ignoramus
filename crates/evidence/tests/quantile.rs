use evidence::Error;
use evidence::quantile::{chi_square, f, t};

fn near(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-8 * b.abs(), "{a} {b}");
}

#[test]
fn quantiles_match_reference_values() {
    // scipy 1.16.3, 2026-12-24.
    for (df, want) in [
        (1.0, 12.706204736432095),
        (3.0, 3.182446305284263),
        (4.0, 2.7764451051977987),
        (7.0, 2.3646242515927844),
        (302.0, 1.9678502273657266),
    ] {
        near(t(0.975, df).unwrap(), want);
        near(t(0.025, df).unwrap(), -want);
    }
    near(t(0.2, 5.0).unwrap(), -0.9195437802363254);
    for (df, lo, hi) in [
        (1.0, 0.0009820691171752557, 5.023886187314888),
        (3.0, 0.2157952826238978, 9.348403604496148),
        (4.0, 0.48441855708793, 11.143286781877796),
        (302.0, 255.75247132199382, 352.034332194149),
    ] {
        near(chi_square(0.025, df).unwrap(), lo);
        near(chi_square(0.975, df).unwrap(), hi);
    }
    for (a, b, lo, hi) in [
        (1.0, 1.0, 0.0015437125086741326, 647.7890114778446),
        (3.0, 4.0, 0.0662208724679359, 9.979198532243881),
        (4.0, 15.0, 0.11551957991003839, 3.8042713418410115),
        (302.0, 909.0, 0.8280457744856212, 1.1972861779811947),
    ] {
        near(f(0.025, a, b).unwrap(), lo);
        near(f(0.975, a, b).unwrap(), hi);
    }
    assert_eq!(t(0.5, 4.0), Ok(0.0));
}

#[test]
fn a_quantile_refuses_a_bad_level_or_count() {
    for p in [0.0, 1.0, -0.1, f64::NAN] {
        assert_eq!(t(p, 4.0), Err(Error::Parameter("p")));
        assert_eq!(chi_square(p, 4.0), Err(Error::Parameter("p")));
        assert_eq!(f(p, 4.0, 15.0), Err(Error::Parameter("p")));
    }
    for df in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(t(0.9, df), Err(Error::Parameter("df")));
        assert_eq!(chi_square(0.9, df), Err(Error::Parameter("df")));
        assert_eq!(f(0.9, 4.0, df), Err(Error::Parameter("df")));
        assert_eq!(f(0.9, df, 4.0), Err(Error::Parameter("df")));
    }
}
