//! What `rules::powers` says the declared values lead to.
mod common;

use common::{Arms, EVEN, Lender, Planned, borrower};
use evidence::Tail;
use evidence::claim::{Bound, Statistic};
use evidence::power::{Plan, Stratum, simulate};
use evidence::rng::Rng;
use ignorarium::rules::{self, CheckCtx, Consequence, Power, Shown};
use ignorarium::seed::seed;
use serde_json::{Value, json};
use tempfile::TempDir;

/// The base plan: H1 over `EVEN`'s two strata, with 40 and 45 confirmation clusters.
fn base() -> Value {
    plan_of(EVEN, 3, &[40, 45], 0)
}

fn plan_of<const N: usize>(
    arms: Arms<N>,
    selection: usize,
    first: &[usize],
    reserve: usize,
) -> Value {
    borrower(
        TempDir::new().unwrap().path(),
        arms,
        selection,
        first,
        reserve,
    )
}

/// H1's power and consequence, for `plan` in box `b`.
fn in_box(plan: &Value, b: Planned) -> (Power, Consequence) {
    let dir = TempDir::new().unwrap();
    let ctx = CheckCtx {
        records: Box::new(b),
        ..CheckCtx::empty(dir.path())
    };
    let mut all = rules::powers(plan, &ctx);
    assert_eq!(all.len(), 1, "{all:?}");
    let (power, _, consequence) = all.remove(0);
    (power, consequence)
}

fn of(plan: &Value, lender: &Lender) -> Consequence {
    in_box(plan, lender.in_memory()).1
}

/// `plan` with field `key` of H1 set to `v`.
fn hyp(mut plan: Value, key: &str, v: Value) -> Value {
    plan["question"]["hypotheses"][0][key] = v;
    plan
}

fn is<T: Copy + std::fmt::Debug>(x: &Shown<T>) -> T {
    match x {
        Shown::Is(x) => *x,
        other => panic!("{other:?}"),
    }
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9, "{a} {b}");
}

#[test]
fn each_stratum_has_its_own_power_and_the_joint_is_near_their_product() {
    let (p, c) = in_box(&base(), Lender::of(EVEN).in_memory());
    assert_eq!(c.per_group.target, 0.8f64.powf(0.5));
    let names: Vec<&str> = c.per_group.groups.iter().map(|g| &*g.stratum).collect();
    assert_eq!(names, ["code", "article"]);
    let each: Vec<f64> = c.per_group.groups.iter().map(|g| is(&g.power)).collect();
    assert!(each.iter().all(|x| (0.5..0.98).contains(x)), "{each:?}");
    assert!(each[0] < each[1], "{each:?}");
    // About four simulation errors.
    assert!(
        (each[0] * each[1] - p.power).abs() < 0.045,
        "{each:?} {p:?}"
    );
}

#[test]
fn one_group_alone_is_the_gates_power_to_the_bit() {
    let arms = &EVEN[..1];
    for (first, reserve) in [(40, 0), (20, 40)] {
        let plan = plan_of(arms, 3, &[first], reserve);
        let (p, c) = in_box(&plan, Lender::of(arms).in_memory());
        assert_eq!(p.resized, reserve > 0);
        assert!(p.power > 0.0, "{p:?}");
        assert_eq!(c.per_group.target, 0.8);
        assert_eq!(c.per_group.groups[0].power, Shown::Is(p.power));
    }
}

#[test]
fn a_stratum_of_a_resize_study_keeps_its_target_and_its_table() {
    // The cut to one stratum still sizes for 0.8^(1/2) with that stratum's own table.
    use evidence::power::{Staged, StagedStratum, staged};
    let arms: Arms = &[
        EVEN[0],
        ("article", &[&[[-2.0, -4.0], [4.0, 2.5]] as &[_]; 4]),
    ];
    let plan = plan_of(arms, 3, &[20, 30], 60);
    let c = of(&plan, &Lender::of(arms));
    let table = |first: usize, var: f64| Staged {
        stat: Statistic::Mean { lo: -4.0, hi: 4.0 },
        bounds: vec![Bound {
            tail: Tail::Lower,
            margin: 0.0,
        }],
        strata: vec![StagedStratum {
            first: vec![2; first],
            reserve: vec![2; 60],
            sd: var.sqrt(),
            icc: 0.0,
            unit_mean: -1.0,
            size_at: -1.0,
        }],
        level: 0.005,
        target_each: 0.8f64.powf(0.5),
    };
    let alone = |plan: Staged| staged(&plan, 4000, seed(&[0; 32], "power/H1")).unwrap();
    let (code, article) = (alone(table(20, 2.0)), alone(table(30, 21.125)));
    assert!(code > 0.0 && code != article, "{code} {article}");
    let each: Vec<f64> = c.per_group.groups.iter().map(|g| is(&g.power)).collect();
    assert_eq!(each, [code, article]);
}

#[test]
fn the_lenders_mean_has_a_t_interval_on_its_clusters() {
    let c = of(&base(), &Lender::of(EVEN));
    let picks: Vec<_> = c.at_lender.iter().map(|a| a.pick.as_deref()).collect();
    assert_eq!(picks, [Some("arm-a"), Some("arm-b")]);
    // The half-width is 3.182446305284263 x 1 / sqrt(4).
    let g = &c.at_lender[0].groups[0];
    assert_eq!((&*g.stratum, g.pooled, g.clusters), ("code", false, 4));
    near(g.mean.low, -4.5912231526421314);
    near(g.mean.at, -3.0);
    near(g.mean.high, -1.4087768473578686);
    near(c.at_lender[0].groups[1].mean.at, 1.0);
    near(c.at_lender[1].groups[1].mean.at, -0.75);
}

#[test]
fn a_pick_past_the_margin_in_one_stratum_has_no_chance() {
    // arm-a passes easily in code (-3) and sits past the margin in article (1).
    let c = of(&base(), &Lender::of(EVEN));
    let [a, b] = &c.at_lender[..] else {
        panic!("{c:?}")
    };
    assert_eq!(a.power.at, Shown::Is(0.0));
    assert!(is(&b.power.at) > 0.0, "{b:?}");
    // With every mean at its low end the claim is easier, at the high end harder.
    assert!(is(&a.power.low) > 0.0, "{a:?}");
    assert!(is(&b.power.low) > is(&b.power.at), "{b:?}");
    assert_eq!(b.power.high, Shown::Is(0.0));
}

#[test]
fn a_loan_from_the_pooled_group_says_so_per_contrast() {
    let mut lender = Lender::of(EVEN);
    // arm-b (hypothesis B) is left with its pooled estimate.
    lender
        .bodies
        .retain(|(kind, e)| *kind != "estimate" || e["hypothesis"] != "B" || e["stratum"] == "");
    let left = lender.estimates().count();
    let analysis = lender.bodies.iter_mut().find(|(k, _)| *k == "analysis");
    analysis.unwrap().1["estimates"] = json!(left);
    let c = of(&base(), &lender);
    let from = |i: usize| -> Vec<(bool, u64)> {
        (c.at_lender[i].groups.iter())
            .map(|g| (g.pooled, g.clusters))
            .collect()
    };
    assert_eq!(from(0), [(false, 4), (false, 4)]);
    assert_eq!(from(1), [(true, 8), (true, 8)]);
}

/// One stratum where both arms measured one text far above the rest.
const OUTLIER: Arms = &[(
    "code",
    &[
        &[[1.0, 1.0], [3.0, 3.0]],
        &[[2.0, 2.0], [-2.0, -2.0]],
        &[[4.0, 4.0], [0.0, 0.0]],
        &[[200.0, 200.0], [180.0, 180.0]],
    ],
)];

#[test]
fn a_clipped_loan_takes_its_mean_and_spread_from_the_refit() {
    let plan = hyp(plan_of(OUTLIER, 3, &[40], 0), "power_at", json!(-30.0));
    let plan = hyp(plan, "statistic", json!({ "mean": [-50.0, 50.0] }));
    let c = of(&plan, &Lender::of(OUTLIER));
    // The cluster means are 2, 0, 2 and 50 (each unit of the last text counts as 50).
    let means = [2.0, 0.0, 2.0, 50.0];
    let var = means.iter().map(|m| (m - 13.5f64).powi(2)).sum::<f64>() / 3.0;
    let half = 3.182446305284263 * (var / 4.0).sqrt();
    let mean = &c.at_lender[0].groups[0].mean;
    near(mean.at, 13.5);
    near(mean.low, 13.5 - half);
    near(mean.high, 13.5 + half);
}

#[test]
fn a_quantile_claim_puts_the_units_mean_at_the_lenders_mean() {
    let plan = hyp(base(), "statistic", json!({ "quantile": 0.5 }));
    let plan = hyp(plan, "power_at", json!(-3.0));
    let c = of(&plan, &Lender::of(EVEN));
    let by_hand = |means: [f64; 2]| {
        let strata = (means.into_iter().zip([40, 45]))
            .map(|(unit_mean, n)| Stratum {
                sizes: vec![2; n],
                sd: 2f64.sqrt(),
                icc: 0.0,
                unit_mean,
            })
            .collect();
        let plan = Plan {
            stat: Statistic::Quantile(0.5),
            bounds: vec![Bound {
                tail: Tail::Lower,
                margin: 0.0,
            }],
            strata,
            level: 0.005,
        };
        simulate(&plan, 4000, &mut Rng::from_seed(seed(&[0; 32], "power/H1"))).unwrap()
    };
    let b = by_hand([-0.75, -0.75]);
    assert!(b > 0.0 && b < 1.0, "{b}");
    assert_eq!(c.at_lender[1].power.at, Shown::Is(b));
    assert_eq!(c.at_lender[0].power.at, Shown::Is(by_hand([-3.0, 1.0])));
}
