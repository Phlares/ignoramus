//! What `rules::powers` says the declared values lead to.
mod common;

use common::{Arms, EVEN, Lender, Planned, borrower};
use evidence::Tail;
use evidence::claim::{Bound, Statistic};
use evidence::power::{
    CAP, Plan, Staged, StagedStratum, Stratum, clusters_needed, simulate, staged,
};
use evidence::rng::Rng;
use ignorarium::diag::Severity;
use ignorarium::rules::{
    self, CheckCtx, Consequence, Cost, Forecast, GroupShare, MarginShare, Power, Ranges, Shown,
    Size, SpreadSizes,
};
use ignorarium::seed::seed;
use serde_json::{Value, json};
use std::sync::OnceLock;
use tempfile::TempDir;

/// The base plan: H1 over `EVEN`'s two strata, with 40 and 45 confirmation clusters.
fn base() -> Value {
    plan_of(EVEN, 3, &[40, 45], 0)
}

/// `base` in a box whose lender measured `EVEN`, computed once.
fn even() -> &'static (Power, Consequence) {
    static EVEN_CASE: OnceLock<(Power, Consequence)> = OnceLock::new();
    EVEN_CASE.get_or_init(|| in_box(&base(), Lender::of(EVEN).in_memory()))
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
    let (p, c) = even();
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
    let arms: Arms = &[
        EVEN[0],
        ("article", &[&[[0.0, -2.25], [2.0, 0.75]] as &[_]; 4]),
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
    let (code, article) = (alone(table(20, 2.0)), alone(table(30, 4.5)));
    assert!(code > 0.0 && article > 0.0, "{code} {article}");
    let each: Vec<f64> = c.per_group.groups.iter().map(|g| is(&g.power)).collect();
    assert_eq!(each, [code, article]);
}

#[test]
fn the_lenders_mean_has_a_t_interval_on_its_clusters() {
    let c = &even().1;
    let picks: Vec<_> = c.at_lender.iter().map(|a| a.pick.as_deref()).collect();
    assert_eq!(picks, [Some("arm-a"), Some("arm-b")]);
    // The half-width is 3.182446305284263 x 1 / sqrt(4).
    let g = &c.at_lender[0].groups[0];
    assert_eq!((&*g.stratum, g.pooled, g.clusters), ("code", false, 4));
    near(g.mean.low, -4.591_223_152_642_131);
    near(g.mean.at, -3.0);
    near(g.mean.high, -1.4087768473578686);
    near(c.at_lender[0].groups[1].mean.at, 1.0);
    near(c.at_lender[1].groups[1].mean.at, -0.75);
}

#[test]
fn a_pick_past_the_margin_in_one_stratum_has_no_chance() {
    // arm-a passes easily in code (-3) and sits past the margin in article (1).
    let c = &even().1;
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

fn ranges(c: &Consequence) -> &Ranges {
    c.range.as_ref().expect("a mean claim")
}

fn sizes(c: &Consequence, group: usize) -> &SpreadSizes {
    c.spread[group].sizes.as_ref().expect("a mean claim")
}

#[test]
fn range_rows_scale_both_ends_toward_the_margins() {
    let plan = hyp(base(), "claim", json!({ "within": [-1.0, 1.0] }));
    let plan = hyp(plan, "statistic", json!({ "mean": [-9.0, 5.0] }));
    let c = of(&hyp(plan, "power_at", json!(0.0)), &Lender::of(EVEN));
    let r = ranges(&c);
    assert_eq!((r.least_margin, r.greatest_margin), (-1.0, 1.0));
    let ends: Vec<_> = r.rows.iter().map(|r| (r.lo, r.hi)).collect();
    assert_eq!(ends, [(-9.0, 5.0), (-7.0, 4.0), (-5.0, 3.0), (-3.0, 2.0)]);
    let away: Vec<_> = r
        .rows
        .iter()
        .map(|r| (r.fraction, r.above, r.below))
        .collect();
    let want = [
        (1.0, 4.0, 8.0),
        (0.75, 3.0, 6.0),
        (0.5, 2.0, 4.0),
        (0.25, 1.0, 2.0),
    ];
    assert_eq!(away, want);
}

#[test]
fn a_row_that_does_not_hold_power_at_is_left_out() {
    // At 0.25 the range is [-1, 1], and `power_at` is its end.
    let c = &even().1;
    let held = |c| -> Vec<f64> { ranges(c).rows.iter().map(|r| r.fraction).collect() };
    assert_eq!(held(c), [1.0, 0.75, 0.5]);
    // The same at its upper end.
    let above = hyp(base(), "claim", json!({ "above": 0.0 }));
    let c = of(&hyp(above, "power_at", json!(1.0)), &Lender::of(EVEN));
    assert_eq!(held(&c), [1.0, 0.75, 0.5]);
}

#[test]
fn a_row_counts_the_lender_values_it_clips() {
    let c = &even().1;
    let counts = |row: usize| -> Vec<_> {
        let groups = &ranges(c).rows[row].groups;
        (groups.iter())
            .map(|g| (&*g.stratum, g.under, g.over, g.values))
            .collect()
    };
    // Row 0.5 is [-2, 2]: in code the four units at -4 lie under it, those at -2 on its end.
    assert_eq!(counts(0), [("code", 0, 0, 16), ("article", 0, 0, 16)]);
    assert_eq!(counts(2), [("code", 4, 0, 16), ("article", 0, 0, 16)]);
    let mut raised = EVEN.to_vec();
    raised[1].1 = &[&[[3.0, -1.75], [2.0, 0.25]] as &[_]; 4];
    let c = of(&base(), &Lender::of(&raised));
    let g = &ranges(&c).rows[2].groups[1];
    assert_eq!((g.under, g.over), (0, 4));
}

/// The count one stratum needs at -1 when its cluster means have sd `sd`, for 0.8^(1/2).
fn needed(sd: f64, half_range: f64, label: &str) -> Shown<Size> {
    let plan = Plan {
        stat: Statistic::Mean {
            lo: -half_range,
            hi: half_range,
        },
        bounds: vec![Bound {
            tail: Tail::Lower,
            margin: 0.0,
        }],
        strata: vec![Stratum {
            sizes: vec![2],
            sd,
            icc: 1.0,
            unit_mean: -1.0,
        }],
        level: 0.005,
    };
    let n = clusters_needed(&plan, 0.8f64.powf(0.5), 4000, seed(&[0; 32], label), CAP);
    Shown::Is(Size::Clusters(n.unwrap().unwrap()))
}

#[test]
fn a_size_is_the_search_on_that_one_stratum() {
    let c = &even().1;
    let size = |row: usize, group: usize| ranges(c).rows[row].groups[group].size.clone();
    assert_eq!(size(0, 0), needed(1.0, 4.0, "size/H1/range/code/1"));
    assert_eq!(size(1, 1), needed(1.0, 3.0, "size/H1/range/article/0.75"));
    let s = sizes(c, 0);
    assert_eq!(s.clusters.at, needed(1.0, 4.0, "size/H1/spread/code/at"));
    assert_eq!(
        s.clusters.low,
        needed(s.cluster_sd.low, 4.0, "size/H1/spread/code/low")
    );
    assert_eq!(
        s.clusters.high,
        needed(s.cluster_sd.high, 4.0, "size/H1/spread/code/high")
    );
}

fn count(s: &Shown<Size>) -> u32 {
    match s {
        Shown::Is(Size::Clusters(n)) => *n,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_narrower_range_needs_no_more_clusters() {
    let c = &even().1;
    let per_row: Vec<u32> = (ranges(c).rows.iter())
        .map(|r| count(&r.groups[0].size))
        .collect();
    assert!(per_row.windows(2).all(|w| w[1] <= w[0]), "{per_row:?}");
    assert!(per_row[2] < per_row[0], "{per_row:?}");
}

#[test]
fn a_size_past_the_cap_prints_as_needed_does() {
    // Two clusters in reserve: a re-size meets no z floor, so the gate simulates this plan.
    // The range ends just past `power_at`, so only the declared one is a row.
    let arms: Arms = &[("code", &[&[[0.0, 0.5], [2.0, 2.5]] as &[_]; 4])];
    let plan = hyp(plan_of(arms, 3, &[4], 2), "power_at", json!(-0.01));
    let plan = hyp(plan, "statistic", json!({ "mean": [-0.0105, 4.0] }));
    // The higher the target, the fewer replicates show that a count misses it.
    let mut plan = plan;
    plan["design"]["power"] = json!(0.99);
    let c = of(&plan, &Lender::of(arms));
    let [row] = &ranges(&c).rows[..] else {
        panic!("{c:?}")
    };
    assert_eq!(row.groups[0].size, Shown::Is(Size::Past(">16384".into())));
}

/// One stratum of 5 clusters of 4 units for both arms, whose stored estimates are set to `var`
/// and `icc`. The values stay inside every range, so the record stands.
fn five(var: f64, icc: f64) -> Lender {
    let arms: Arms = &[(
        "code",
        &[&[[-1.0, -1.0], [-0.5, -0.5], [0.5, 0.5], [1.0, 1.0]] as &[_]; 5],
    )];
    let mut lender = Lender::of(arms);
    for e in lender.estimates() {
        (e["var"], e["icc"]) = (json!(var), json!(icc));
    }
    lender
}

fn one_stratum() -> Value {
    plan_of(&EVEN[..1], 3, &[40], 0)
}

#[test]
fn the_spread_has_the_row_seven_intervals() {
    let icc = |icc: f64| {
        let c = of(&one_stratum(), &five(0.04, icc));
        let e = &sizes(&c, 0).icc;
        near(e.at, icc);
        (e.low, e.high)
    };
    let (low, high) = icc(0.0);
    assert_eq!(low, 0.0);
    near(high, 0.6568450331897397);
    let (low, high) = icc(0.7028);
    near(low, 0.3042588970351249);
    near(high, 0.9572367833725453);
    // The plan's clusters give 2 units, so with icc 0 a cluster mean has variance var / 2.
    let c = of(&one_stratum(), &five(2.0 * 0.02456 * 0.02456, 0.0));
    let sd = &sizes(&c, 0).cluster_sd;
    near(sd.at, 0.02456);
    near(sd.low, 0.0147147098971345);
    near(sd.high, 0.07057452637296105);
}

#[test]
fn an_icc_of_one_gives_one_at_both_ends() {
    let c = of(&one_stratum(), &five(0.04, 1.0));
    let e = &sizes(&c, 0).icc;
    assert_eq!((e.low, e.at, e.high), (1.0, 1.0, 1.0));
    for part in [json!(c.spread), json!(c.at_lender), json!(c.range)] {
        assert!(!part.to_string().contains("null"), "{part}");
    }
}

#[test]
fn a_lender_whose_clusters_agree_exactly_has_finite_intervals() {
    let c = &even().1;
    for part in [json!(c.spread), json!(c.at_lender), json!(c.range)] {
        assert!(!part.to_string().contains("null"), "{part}");
    }
    let s = sizes(c, 0);
    assert_eq!((s.icc.low, s.icc.at), (0.0, 0.0));
    assert!(s.icc.high > 0.0 && s.icc.high < 1.0, "{s:?}");
    assert!(count(&s.clusters.low) < count(&s.clusters.at), "{s:?}");
    assert!(count(&s.clusters.at) < count(&s.clusters.high), "{s:?}");
}

#[test]
fn a_spread_names_the_contrast_the_gate_kept() {
    // arm-b is the noisier arm, and arm-a's own estimate in code is taken out: the group
    // consulted the pooled estimate, the kept pair did not come from it.
    let arms: Arms = &[
        ("code", &[&[[-1.0, -2.25], [0.0, 0.75]] as &[_]; 4]),
        ("article", &[&[[-1.0, -2.25], [0.0, 0.75]] as &[_]; 4]),
    ];
    let mut lender = Lender::of(arms);
    let own = |e: &Value| e["hypothesis"] == "A" && e["stratum"] == "code";
    lender
        .bodies
        .retain(|(kind, e)| *kind != "estimate" || !own(e));
    lender
        .bodies
        .iter_mut()
        .find(|(k, _)| *k == "analysis")
        .unwrap()
        .1["estimates"] = json!(5);
    let c = of(&base(), &lender);
    assert!(c.at_lender[0].groups[0].pooled);
    let code = &c.spread[0];
    for from in [&code.sd, &code.icc] {
        assert_eq!(
            (from.pick.as_deref(), from.pooled, from.clusters),
            (Some("arm-b"), false, 4)
        );
    }
}

#[test]
fn a_quantile_claim_names_lenders_and_no_size() {
    let mut lender = Lender::of(EVEN);
    for e in lender.estimates() {
        let a = e["hypothesis"] == "A";
        e["var"] = json!(if a { 9.0 } else { 1.0 });
        e["icc"] = json!(if a { 0.1 } else { 0.4 });
    }
    let plan = hyp(base(), "statistic", json!({ "quantile": 0.5 }));
    let c = of(&plan, &lender);
    assert_eq!(c.range, None);
    let code = &c.spread[0];
    assert_eq!(code.sizes, None);
    assert_eq!(code.sd.pick.as_deref(), Some("arm-a"));
    assert_eq!(code.icc.pick.as_deref(), Some("arm-b"));

    // On a tie, the first listed.
    for e in lender.estimates() {
        (e["var"], e["icc"]) = (json!(4.0), json!(0.2));
    }
    let code = &of(&plan, &lender).spread[0];
    assert_eq!(code.sd.pick.as_deref(), Some("arm-a"));
    assert_eq!(code.icc.pick.as_deref(), Some("arm-a"));
}

/// A data entry for H1's claim that names hypothesis H1 of study `control`.
fn control_entry() -> Value {
    json!({
        "of": "question.hypotheses.H1.claim", "kind": "data", "source": "A measured cost.",
        "date": "2026-10-29", "from": "control", "hypothesis": "H1",
    })
}

/// The control's estimate of arm-a in `stratum`, paired as `base` pairs: mean 1.
fn cost(stratum: &str) -> Value {
    let mut e = common::estimate(&[("arm-a", 1.0, json!({}))], stratum, 4.0, Some(0.1));
    e["key"]["paired"] = json!("difference");
    e
}

type Log = Result<Vec<ignorarium::records::Record>, String>;

fn costs(estimates: Vec<Value>) -> Log {
    Ok(common::records_for("control", &common::finished(estimates)))
}

/// The margin print of `base` with `claim` and `entry`, beside the records of `control`.
fn margin(claim: Value, entry: Value, control: Option<Log>) -> Option<Shown<Vec<MarginShare>>> {
    let mut plan = hyp(base(), "claim", claim);
    plan["basis"] = json!([entry]);
    let mut b = Lender::of(EVEN).in_memory();
    b.studies.0.extend(control.map(|log| ("control", log)));
    in_box(&plan, b).1.margin
}

fn shares(m: Option<Shown<Vec<MarginShare>>>) -> Vec<MarginShare> {
    match m {
        Some(Shown::Is(all)) => all,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_margin_prints_as_a_share_of_the_named_controls_cost() {
    // The control's own H2 is another cost, which the entry does not name.
    let mut other = cost("code");
    (other["hypothesis"], other["mean"]) = (json!("H2"), json!(3.0));
    let log = costs(vec![cost("code"), cost("article"), other]);
    let all = shares(margin(json!({ "below": 0.5 }), control_entry(), Some(log)));
    let [m] = &all[..] else { panic!("{all:?}") };
    assert_eq!(m.margin, 0.5);
    let names: Vec<&str> = m.groups.iter().map(|g| &*g.stratum).collect();
    assert_eq!(names, ["code", "article"]);
    for g in &m.groups {
        let want = Cost {
            cost: 1.0,
            clusters: 4,
            pooled: false,
            share: 0.5,
        };
        assert_eq!(g.cost, Shown::Is(want));
    }
}

#[test]
fn a_within_claim_has_a_share_per_margin() {
    let mut half = cost("code");
    half["mean"] = json!(0.5);
    let log = costs(vec![half, cost("article")]);
    let mut plan = hyp(base(), "claim", json!({ "within": [-1.0, 1.5] }));
    plan["basis"] = json!([control_entry()]);
    let mut b = Lender::of(EVEN).in_memory();
    b.studies.0.push(("control", log));
    let all = shares(in_box(&hyp(plan, "power_at", json!(0.0)), b).1.margin);
    let of = |m: &MarginShare| -> Vec<f64> {
        let share = |g: &GroupShare| match &g.cost {
            Shown::Is(c) => c.share,
            other => panic!("{other:?}"),
        };
        m.groups.iter().map(share).collect()
    };
    assert_eq!(
        all.iter().map(|m| m.margin).collect::<Vec<_>>(),
        [-1.0, 1.5]
    );
    assert_eq!(of(&all[0]), [-2.0, -1.0]);
    assert_eq!(of(&all[1]), [3.0, 1.5]);
}

#[test]
fn a_stratum_without_its_own_cost_takes_the_pooled_one() {
    let mut pooled = cost("");
    pooled["mean"] = json!(2.0);
    let log = costs(vec![cost("code"), pooled]);
    let all = shares(margin(json!({ "below": 0.5 }), control_entry(), Some(log)));
    let [code, article] = &all[0].groups[..] else {
        panic!("{all:?}")
    };
    let own = Cost {
        cost: 1.0,
        clusters: 4,
        pooled: false,
        share: 0.5,
    };
    assert_eq!(code.cost, Shown::Is(own));
    let lent = Cost {
        cost: 2.0,
        clusters: 4,
        pooled: true,
        share: 0.25,
    };
    assert_eq!(article.cost, Shown::Is(lent));
}

fn left_out<T>(why: &str) -> Shown<T> {
    Shown::LeftOut {
        left_out: why.into(),
    }
}

#[test]
fn an_unfinished_or_absent_control_prints_the_reason_and_no_number() {
    let below = || json!({ "below": 0.5 });
    let open = common::records_for("control", &common::finished(vec![cost("code")])[..1]);
    let why = "Waits on study control, which is not finished.";
    assert_eq!(
        margin(below(), control_entry(), Some(Ok(open))),
        Some(left_out(why))
    );
    let why = "Waits on study control, which is not registered.";
    assert_eq!(margin(below(), control_entry(), None), Some(left_out(why)));
}

#[test]
fn a_control_that_cannot_be_read_as_a_cost_says_why() {
    let below = || json!({ "below": 0.5 });
    let whole = |entry: Value, log: Log| margin(below(), entry, Some(log));
    let why = "The box cannot read the records of study control: broken line 2.";
    let log = Err("broken line 2".into());
    assert_eq!(whole(control_entry(), log), Some(left_out(why)));
    let mut own = control_entry();
    own["from"] = json!("my-study");
    let why = "The entry's from names no other study.";
    assert_eq!(whole(own, costs(vec![cost("code")])), Some(left_out(why)));
    // A study id that the secret scan reads as a phone number.
    let mut phone = control_entry();
    phone["from"] = json!("438-555-1234");
    let why = "The secret scan withholds the entry's from.";
    assert_eq!(whole(phone, costs(vec![cost("code")])), Some(left_out(why)));

    let groups = |entry: Value, estimates: Vec<Value>| -> Vec<Shown<Cost>> {
        let all = shares(whole(entry, costs(estimates)));
        all[0].groups.iter().map(|g| g.cost.clone()).collect()
    };
    let mut percent = cost("article");
    percent["key"]["paired"] = json!("percent");
    let other = "Study control measured that hypothesis on another measure or pairing.";
    let two = "Study control has 2 estimates of the hypothesis the entry names in stratum code.";
    let mut again = cost("code");
    again["key_hash"] = json!("ab".repeat(32));
    assert_eq!(
        groups(control_entry(), vec![cost("code"), again, percent]),
        [left_out(two), left_out(other)]
    );
    let mut free = cost("code");
    free["mean"] = json!(0.0);
    let none = "Study control has no estimate of the hypothesis the entry names in stratum article or the pooled group.";
    assert_eq!(
        groups(control_entry(), vec![free]),
        [left_out("The control's cost is 0."), left_out(none)]
    );
}

#[test]
fn an_entry_of_another_kind_or_without_from_prints_no_share() {
    assert_eq!(even().1.margin, None);
    let mut argued = control_entry();
    argued["kind"] = json!("argument");
    let mut bare = control_entry();
    bare.as_object_mut().unwrap().remove("from");
    for entry in [argued, bare] {
        let log = costs(vec![cost("code"), cost("article")]);
        assert_eq!(margin(json!({ "below": 0.5 }), entry, Some(log)), None);
    }
}

fn forecast(c: &Consequence) -> &Forecast {
    match &c.selection {
        Some(Shown::Is(f)) => f,
        other => panic!("{other:?}"),
    }
}

fn wins<'a>(f: &'a Forecast, rule: &str) -> Vec<(&'a str, f64)> {
    let r = f.rules.iter().find(|r| r.rule == rule).unwrap();
    r.wins.iter().map(|w| (&*w.pick, w.share)).collect()
}

fn passes(f: &Forecast, rule: &str) -> f64 {
    is(&f.rules.iter().find(|r| r.rule == rule).unwrap().passes)
}

/// The pass chance at the lender's mean with `pick`.
fn at_mean(c: &Consequence, pick: &str) -> f64 {
    let a = c.at_lender.iter().find(|a| a.pick.as_deref() == Some(pick));
    is(&a.unwrap().power.at)
}

#[test]
fn the_two_rules_part_when_the_best_mean_has_the_worst_stratum() {
    // Pooled, arm-a has mean -1 and arm-b -0.75; in article arm-a has 1. Every resample of
    // equal clusters is the same.
    let c = &even().1;
    let f = forecast(c);
    assert_eq!(f.resamples, 10_000);
    assert_eq!(wins(f, "best-mean"), [("arm-a", 1.0), ("arm-b", 0.0)]);
    assert_eq!(wins(f, "worst-stratum"), [("arm-a", 0.0), ("arm-b", 1.0)]);
    assert_eq!(passes(f, "best-mean"), at_mean(c, "arm-a"));
    assert_eq!(passes(f, "worst-stratum"), at_mean(c, "arm-b"));
    assert!(passes(f, "worst-stratum") > 0.0);
    let s = &f.strata[0];
    assert_eq!(
        (&*s.stratum, s.lender_clusters, s.plan_clusters),
        ("code", 4, 3)
    );
    assert_eq!(
        (s.lender_units_per_cluster, s.plan_units_per_cluster),
        (2.0, 2.0)
    );
}

/// Two clusters of one stratum: arm-a is better by 1 in the first and worse by 1 in the second.
const SPLIT: Arms = &[(
    "code",
    &[&[[-2.0, -1.0], [-1.0, 0.0]], &[[-1.0, -2.0], [0.0, -1.0]]],
)];

#[test]
fn a_share_counts_resamples_and_a_tie_goes_to_the_first_listed() {
    // Two draws of the two clusters: arm-a wins on (1, 1) and on both ties, 3 of 4.
    let c = of(&plan_of(SPLIT, 2, &[40], 0), &Lender::of(SPLIT));
    let f = forecast(&c);
    let [(_, a), (_, b)] = wins(f, "best-mean")[..] else {
        panic!("{f:?}")
    };
    // Three simulation errors.
    assert!((a - 0.75).abs() < 0.013, "{a}");
    // The draws are those of the seed the spec hash and the label give.
    let mut rng = Rng::from_seed(seed(&[0; 32], "selection-forecast/H1"));
    let lost = (0..10_000).filter(|_| {
        let draws = [rng.below(2), rng.below(2)];
        draws == [1, 1]
    });
    assert_eq!(b, lost.count() as f64 / 10_000.0);
    near(a + b, 1.0);
    let want = a * at_mean(&c, "arm-a") + b * at_mean(&c, "arm-b");
    near(passes(f, "best-mean"), want);
    // With one stratum both rules pick alike.
    assert_eq!(wins(f, "worst-stratum"), wins(f, "best-mean"));
    // The same spec gives the same forecast.
    assert_eq!(
        c.selection,
        of(&plan_of(SPLIT, 2, &[40], 0), &Lender::of(SPLIT)).selection
    );
}

#[test]
fn a_metric_where_higher_is_better_turns_both_rules() {
    let mut plan = base();
    plan["outcomes"][0]["direction"] = json!("higher");
    let c = of(&plan, &Lender::of(EVEN));
    let f = forecast(&c);
    // The worst stratum is now the lowest: -3 for arm-a, -0.75 for arm-b.
    assert_eq!(wins(f, "best-mean"), [("arm-a", 0.0), ("arm-b", 1.0)]);
    assert_eq!(wins(f, "worst-stratum"), [("arm-a", 0.0), ("arm-b", 1.0)]);
}

#[test]
fn a_forecast_it_cannot_compute_says_why() {
    let why = |plan: &Value, arms: Arms| of(plan, &Lender::of(arms)).selection;
    let quantile = hyp(base(), "statistic", json!({ "quantile": 0.5 }));
    let reason = "The claim is not on a mean, so the gate reads no unit values.";
    assert_eq!(why(&quantile, EVEN), Some(left_out(reason)));

    let mut other = base();
    let mut second = other["outcomes"][0].clone();
    second["id"] = json!("other");
    other["outcomes"].as_array_mut().unwrap().push(second);
    other["design"]["selection"]["metric"] = json!("other");
    let reason = "The selection metric is not this hypothesis's outcome.";
    assert_eq!(why(&other, EVEN), Some(left_out(reason)));

    const NONE: f64 = f64::NAN;
    let apart: Arms = &[(
        "code",
        &[&[[-1.0, NONE], [0.0, NONE], [NONE, -1.0], [NONE, 0.0]] as &[_]; 4],
    )];
    let reason =
        "Study pilot stores no unit with a value under every candidate's name in stratum code.";
    assert_eq!(
        why(&plan_of(apart, 3, &[40], 0), apart),
        Some(left_out(reason))
    );

    let reason = "The plan has no selection cluster.";
    let none = plan_of(&EVEN[..1], 0, &[40], 0);
    assert_eq!(why(&none, &EVEN[..1]), Some(left_out(reason)));
}

#[test]
fn a_plan_without_a_selected_contrast_has_no_forecast() {
    let mut plan = hyp(
        plan_of(&EVEN[..1], 3, &[40], 0),
        "contrast",
        json!({ "arm-a": 1.0 }),
    );
    plan["design"]["confirmation"]["conditions"] = json!(["selected", "arm-a"]);
    let c = of(&plan, &Lender::of(&EVEN[..1]));
    assert_eq!(c.selection, None);
    assert_eq!(c.at_lender[0].pick, None);
}

/// The (code, path, severity) of each W-SEL-001 on `plan`.
fn pooled_warnings(plan: &Value) -> Vec<(String, Severity)> {
    let dir = TempDir::new().unwrap();
    let ctx = CheckCtx {
        records: Box::new(Lender::of(EVEN).in_memory()),
        ..CheckCtx::empty(dir.path())
    };
    (rules::check_named(plan, rules::builtin(), &ctx).into_iter())
        .filter(|d| d.code == "W-SEL-001")
        .map(|d| (d.path, d.severity))
        .collect()
}

#[test]
fn a_pooling_rule_warns_at_a_claim_over_two_strata() {
    let want = (
        "question.hypotheses[0].contrast".to_string(),
        Severity::Warning,
    );
    assert_eq!(pooled_warnings(&base()), [want]);
}

#[test]
fn nothing_else_warns() {
    let mut claimless = base();
    let h = claimless["question"]["hypotheses"][0]
        .as_object_mut()
        .unwrap();
    h.remove("claim").unwrap();
    let mut other_rule = base();
    other_rule["design"]["selection"]["rule"] = json!("worst-stratum");
    for plan in [
        hyp(base(), "strata", json!(["code"])),
        hyp(base(), "strata", json!(["code", "code"])),
        hyp(base(), "strata", json!([])),
        hyp(base(), "contrast", json!({ "arm-a": 1.0 })),
        claimless,
        other_rule,
    ] {
        assert_eq!(pooled_warnings(&plan), [], "{plan}");
    }
}
