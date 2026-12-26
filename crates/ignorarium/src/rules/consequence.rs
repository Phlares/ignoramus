//! What the values a plan declares lead to, for one hypothesis the power gate simulates.
//! `check --json` and `review` print it. It sizes nothing, and no rule reads it.
use super::named::{
    Lent, LentGroup, Simulation, clusters_of, cut, decimals, fault, finished, group_name,
    groups_read, in_group, outcome_of, planned_units, shown, study_ref,
};
use super::{BasisEntry, CAP, CheckCtx, Taken, basis_values};
use crate::analysis::best;
use crate::derived::Estimate;
use crate::scan::{builtin, scan_str};
use crate::seed::seed;
use crate::spec::model::{Direction, SelectionRule};
use evidence::claim::{Statistic, clipped};
use evidence::power::mean_sd;
use evidence::rng::Rng;
use evidence::{Error, quantile};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The level of every interval, two-sided.
pub const INTERVAL: f64 = 0.95;

/// The shares of the distance from the margins to the declared range's ends at which a range
/// row sizes.
pub const RANGES: [f64; 4] = [1.0, 0.75, 0.5, 0.25];

/// The resamples of a selection forecast.
pub const RESAMPLES: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Consequence {
    pub per_group: PerGroup,
    /// One per contrast the hypothesis stands for, in the order of the candidates.
    pub at_lender: Vec<AtLender>,
    /// `None` for a quantile claim, which has no range.
    pub range: Option<Ranges>,
    pub spread: Vec<Spread>,
    /// `None` when the claim's basis names no study and hypothesis that measured a control.
    pub margin: Option<Shown<Vec<MarginShare>>>,
    /// `None` when the contrast does not name `selected`.
    pub selection: Option<Shown<Forecast>>,
}

/// A number, or why it is left out.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Shown<T> {
    Is(T),
    LeftOut { left_out: String },
}

impl<T> From<Result<T, Error>> for Shown<T> {
    fn from(found: Result<T, Error>) -> Shown<T> {
        match found {
            Ok(x) => Shown::Is(x),
            Err(e) => Shown::left_out(fault(e)),
        }
    }
}

impl<T> Shown<T> {
    fn left_out(why: impl Into<String>) -> Shown<T> {
        Shown::LeftOut {
            left_out: why.into(),
        }
    }

    /// The value by `print`, or `not shown (<why>)`.
    fn text(&self, print: impl Fn(&T) -> String) -> String {
        match self {
            Shown::Is(x) => print(x),
            Shown::LeftOut { left_out } => not_shown("", left_out),
        }
    }
}

/// `not shown<at> (<why>)`. A reason that is a sentence loses its full stop.
fn not_shown(at: &str, why: &str) -> String {
    format!("not shown{at} ({})", why.trim_end_matches('.'))
}

/// A value at the low end of an interval, at the estimate and at the high end.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ends<T> {
    pub low: T,
    pub at: T,
    pub high: T,
}

impl<T> Ends<T> {
    fn map<U>(&self, f: impl Fn(&T) -> U) -> Ends<U> {
        Ends {
            low: f(&self.low),
            at: f(&self.at),
            high: f(&self.high),
        }
    }
}

/// The power of each group on its own, against the power each needs for the target in all.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerGroup {
    pub target: f64,
    pub groups: Vec<GroupPower>,
}

/// A group is named as [`super::Power`] names it: `""` for the pooled group.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupPower {
    pub stratum: String,
    pub power: Shown<f64>,
}

/// The chance that the plan passes when the truth of every group is what the lending study
/// measured for one contrast, and when it is each end of that mean's interval.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AtLender {
    /// The candidate taken as the pick; `None` for a contrast that names no pick.
    pub pick: Option<String>,
    pub groups: Vec<LenderMean>,
    pub power: Ends<Shown<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LenderMean {
    pub stratum: String,
    /// The mean comes from the lender's pooled estimate, for a group that is a stratum.
    pub pooled: bool,
    pub clusters: u64,
    pub mean: Ends<f64>,
}

/// A count of clusters.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Size {
    Clusters(u32),
    /// `>16384`: the search ended at [`CAP`].
    Past(String),
}

impl Size {
    /// The count a search found, `None` when it reached [`CAP`].
    pub fn of(found: Option<u32>) -> Size {
        found.map_or_else(|| Size::Past(format!(">{CAP}")), Size::Clusters)
    }

    fn text(&self) -> String {
        match self {
            Size::Clusters(n) => n.to_string(),
            Size::Past(past) => past.clone(),
        }
    }
}

/// The size each group needs when the statistic's range ends nearer the margins.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ranges {
    pub least_margin: f64,
    pub greatest_margin: f64,
    /// One per share of [`RANGES`] whose range holds `power_at` strictly inside.
    pub rows: Vec<RangeRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RangeRow {
    pub fraction: f64,
    pub lo: f64,
    pub hi: f64,
    /// From the greatest margin to `hi`.
    pub above: f64,
    /// From the least margin to `lo`.
    pub below: f64,
    pub groups: Vec<RangeGroup>,
}

/// The size at the gate's own spread, and how many of the lender's unit values, over every
/// contrast, lie under and over the range.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RangeGroup {
    pub stratum: String,
    pub size: Shown<Size>,
    pub under: u64,
    pub over: u64,
    pub values: u64,
}

/// The estimate a borrowed number came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LentBy {
    pub pick: Option<String>,
    pub pooled: bool,
    pub clusters: u64,
}

/// Where the sd and the icc of one group came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Spread {
    pub stratum: String,
    pub sd: LentBy,
    pub icc: LentBy,
    /// `None` for a quantile claim: a size rests on one observation per cluster, which a
    /// quantile does not give.
    pub sizes: Option<SpreadSizes>,
}

/// The borrowed icc and the sd of a cluster mean at the plan's cluster sizes, each with its
/// interval, and the size the group needs over the interval of that sd.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpreadSizes {
    pub icc: Ends<f64>,
    pub cluster_sd: Ends<f64>,
    pub clusters: Ends<Shown<Size>>,
}

/// One margin of the claim against what a control costs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarginShare {
    pub margin: f64,
    pub groups: Vec<GroupShare>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupShare {
    pub stratum: String,
    pub cost: Shown<Cost>,
}

/// A control's cost: the mean of its estimate in the group. `share` is the margin over it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cost {
    pub cost: f64,
    pub clusters: u64,
    /// The cost is the pooled estimate's, for a group that is a stratum.
    pub pooled: bool,
    pub share: f64,
}

/// What a selection stage would pick if its clusters were drawn, with replacement and stratum
/// by stratum, from the lender's, per rule on the same resamples.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Forecast {
    pub resamples: u32,
    pub strata: Vec<ForecastStratum>,
    pub rules: Vec<RuleForecast>,
}

/// A stratum of the plan's selection clusters. The lender's units are those with a value for
/// every candidate; units per cluster are means over the clusters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ForecastStratum {
    pub stratum: String,
    pub lender_clusters: u64,
    pub lender_units_per_cluster: f64,
    pub plan_clusters: u64,
    pub plan_units_per_cluster: f64,
}

/// `passes`: over the candidates, the share of resamples each wins times the plan's chance to
/// pass when the truth is the lender's mean for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleForecast {
    pub rule: String,
    pub wins: Vec<Win>,
    pub passes: Shown<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Win {
    pub pick: String,
    pub share: f64,
}

/// The consequence of what the gate simulated for hypothesis `h` of `spec` in `s`.
pub(super) fn of(spec: &Value, h: &Value, ctx: &CheckCtx, s: &Simulation) -> Consequence {
    let contrasts = s.loan.groups.first().map_or(0, |g| g.lent.len());
    let id = h.get("id").and_then(Value::as_str).unwrap_or_default();
    let size = |i: usize, sd: f64, stat: Statistic, label: String| -> Shown<Size> {
        let seed = seed(&ctx.spec_hash, &format!("size/{id}/{label}"));
        s.size(i, sd, stat, seed).map(Size::of).into()
    };
    let at_lender: Vec<AtLender> = (0..contrasts).map(|c| at_lender(s, c)).collect();
    Consequence {
        per_group: per_group(s),
        selection: selection(spec, h, ctx, s, &at_lender),
        at_lender,
        range: ranges(s, &size),
        spread: (s.loan.groups.iter().enumerate())
            .map(|(i, g)| spread(s, i, g, &size))
            .collect(),
        margin: margin(spec, h, ctx, s),
    }
}

/// The clusters of one stratum of a resample: each lender cluster as its count of units and,
/// per candidate, the sum of their values, and the number of draws.
struct Drawn {
    clusters: Vec<(f64, Vec<f64>)>,
    draws: usize,
}

fn selection(
    spec: &Value,
    h: &Value,
    ctx: &CheckCtx,
    s: &Simulation,
    at_lender: &[AtLender],
) -> Option<Shown<Forecast>> {
    // The candidates as the plan names them: a name in `at_lender` may be withheld.
    let candidates: Vec<&str> = (s.loan.groups.first()?.lent.iter())
        .map(|l| l.pick.as_deref())
        .collect::<Option<_>>()?;
    let Some(source) = &s.loan.source else {
        return Some(Shown::left_out(
            "The claim is not on a mean, so the gate reads no unit values.",
        ));
    };
    let outcome = outcome_of(spec, h)?;
    if spec["design"]["selection"]["metric"] != json!(outcome.id) {
        return Some(Shown::left_out(
            "The selection metric is not this hypothesis's outcome.",
        ));
    }
    let planned = clusters_of(spec, ctx, "selection", planned_units(spec));
    let mut names: Vec<&str> = vec![];
    for (stratum, _) in &planned {
        if !names.contains(stratum) {
            names.push(stratum);
        }
    }
    if names.is_empty() {
        return Some(Shown::left_out("The plan has no selection cluster."));
    }
    let (mut strata, mut drawn) = (vec![], vec![]);
    for stratum in names {
        let lender = source.complete_units(&outcome.id, &candidates, stratum);
        if lender.is_empty() {
            return Some(Shown::left_out(format!(
                "Study {} stores no unit with a value under every candidate's name in {}.",
                s.loan.from,
                group_name(stratum)
            )));
        }
        let plan: Vec<u32> = (planned.iter())
            .filter(|(s, _)| *s == stratum)
            .map(|&(_, units)| units)
            .collect();
        let mean = |units: f64, clusters: usize| units / clusters as f64;
        strata.push(ForecastStratum {
            stratum: name(stratum),
            lender_clusters: lender.len() as u64,
            lender_units_per_cluster: mean(
                lender.iter().map(|c| c.len() as f64).sum(),
                lender.len(),
            ),
            plan_clusters: plan.len() as u64,
            plan_units_per_cluster: mean(plan.iter().map(|&u| f64::from(u)).sum(), plan.len()),
        });
        let sums = |units: &Vec<Vec<f64>>| {
            let sum = |c: usize| units.iter().map(|u| u[c]).sum();
            (units.len() as f64, (0..candidates.len()).map(sum).collect())
        };
        drawn.push(Drawn {
            clusters: lender.iter().map(sums).collect(),
            draws: plan.len(),
        });
    }
    let id = h.get("id").and_then(Value::as_str).unwrap_or_default();
    let mut rng = Rng::from_seed(seed(&ctx.spec_hash, &format!("selection-forecast/{id}")));
    let mut wins = [vec![0u32; candidates.len()], vec![0u32; candidates.len()]];
    for _ in 0..RESAMPLES {
        for (won, pick) in wins
            .iter_mut()
            .zip(picks(&drawn, outcome.direction, &mut rng))
        {
            won[pick] += 1;
        }
    }
    let rules = (["best-mean", "worst-stratum"].into_iter().zip(wins)).map(|(rule, won)| {
        let share = |n: &u32| f64::from(*n) / f64::from(RESAMPLES);
        let passes = (won.iter().zip(at_lender))
            .filter(|(n, _)| **n > 0)
            .try_fold(0.0, |sum, (n, a)| match &a.power.at {
                Shown::Is(p) => Ok(sum + share(n) * p),
                left => Err(left.clone()),
            });
        RuleForecast {
            rule: rule.into(),
            wins: (won.iter().zip(&candidates))
                .map(|(n, pick)| Win {
                    pick: name(pick),
                    share: share(n),
                })
                .collect(),
            passes: passes.map_or_else(|left| left, Shown::Is),
        }
    });
    Some(Shown::Is(Forecast {
        resamples: RESAMPLES,
        strata,
        rules: rules.collect(),
    }))
}

/// One resample: the candidate with the best mean over all its units, and the one whose worst
/// stratum mean is best.
fn picks(strata: &[Drawn], direction: Direction, rng: &mut Rng) -> [usize; 2] {
    let candidates = strata[0].clusters[0].1.len();
    // Per stratum, the units drawn and their sum per candidate.
    let drawn: Vec<(f64, Vec<f64>)> = (strata.iter())
        .map(|s| {
            let mut all = (0.0, vec![0.0; candidates]);
            for _ in 0..s.draws {
                let (units, sums) = &s.clusters[rng.below(s.clusters.len() as u64) as usize];
                all.0 += units;
                for (sum, x) in all.1.iter_mut().zip(sums) {
                    *sum += x;
                }
            }
            all
        })
        .collect();
    let worse = match direction {
        Direction::Lower => Direction::Higher,
        Direction::Higher => Direction::Lower,
    };
    let units: f64 = drawn.iter().map(|d| d.0).sum();
    let pooled = |c: usize| drawn.iter().map(|d| d.1[c]).sum::<f64>() / units;
    let worst = |c: usize| {
        let means: Vec<f64> = drawn.iter().map(|d| d.1[c] / d.0).collect();
        best(&means, worse).map_or(f64::NAN, |i| means[i])
    };
    [&pooled as &dyn Fn(usize) -> f64, &worst].map(|value| {
        let means: Vec<f64> = (0..candidates).map(value).collect();
        best(&means, direction).unwrap_or_default()
    })
}

/// The margins as shares of the cost the claim's basis names, when it is `data` with a study and
/// a hypothesis.
fn margin(
    spec: &Value,
    h: &Value,
    ctx: &CheckCtx,
    s: &Simulation,
) -> Option<Shown<Vec<MarginShare>>> {
    let of = format!("question.hypotheses.{}.claim", h.get("id")?.as_str()?);
    let BasisEntry {
        kind,
        from: Some(from),
        hypothesis: Some(hypothesis),
        ..
    } = (basis_values(spec).into_iter().find(|b| b.of == of)?).entry?
    else {
        return None;
    };
    if kind != "data" {
        return None;
    }
    let reference = json!({ "from": from });
    let Some(from) = study_ref(spec, &reference) else {
        return Some(Shown::left_out("The entry's from names no other study."));
    };
    if !scan_str(from, builtin()).is_empty() {
        return Some(Shown::left_out(
            "The secret scan withholds the entry's from.",
        ));
    }
    let study = match finished(ctx, from) {
        Taken::Found(study) => study,
        Taken::Pending(why) | Taken::Refused(why) => return Some(Shown::left_out(why)),
    };
    let outcome = outcome_of(spec, h)?;
    let measured: Vec<Estimate> = (study.results.iter().filter_map(Estimate::of))
        .filter(|e| e.hypothesis == hypothesis)
        .collect();
    let cost = |stratum: &str| -> Result<(bool, &Estimate), String> {
        let found = [stratum, ""].into_iter().find_map(|group| {
            let all: Vec<_> = measured.iter().filter(|e| e.stratum == group).collect();
            (!all.is_empty()).then_some((group, all))
        });
        let Some((group, all)) = found else {
            return Err(format!(
                "Study {from} has no estimate of the hypothesis the entry names in {}.",
                groups_read(stratum)
            ));
        };
        let [e] = all[..] else {
            return Err(format!(
                "Study {from} has {} estimates of the hypothesis the entry names in {}.",
                all.len(),
                group_name(group)
            ));
        };
        if e.key["measure"] != json!(outcome.measure) || e.key["paired"] != json!(outcome.paired) {
            return Err(format!(
                "Study {from} measured that hypothesis on another measure or pairing."
            ));
        }
        if e.mean == 0.0 {
            return Err("The control's cost is 0.".into());
        }
        Ok((group != stratum, e))
    };
    let share = |margin: f64| {
        let groups = s.loan.groups.iter().map(|g| GroupShare {
            stratum: name(&g.input.stratum),
            cost: match cost(&g.input.stratum) {
                Err(why) => Shown::left_out(why),
                Ok((pooled, e)) => Shown::Is(Cost {
                    cost: e.mean,
                    clusters: e.clusters,
                    pooled,
                    share: margin / e.mean,
                }),
            },
        });
        MarginShare {
            margin,
            groups: groups.collect(),
        }
    };
    Some(Shown::Is(
        s.shape().0.iter().map(|b| share(b.margin)).collect(),
    ))
}

/// The size of group `i` for cluster means of an sd read by a statistic, on the seed of a
/// label.
type Sizing<'a> = &'a dyn Fn(usize, f64, Statistic, String) -> Shown<Size>;

/// The sd of a cluster mean of group `i`, as the gate sizes with it.
fn cluster_sd(s: &Simulation, i: usize) -> f64 {
    let g = &s.groups[i];
    mean_sd(g.sd, g.icc, &g.clusters)
}

fn ranges(s: &Simulation, size: Sizing) -> Option<Ranges> {
    let Statistic::Mean { lo, hi } = s.stat() else {
        return None;
    };
    let margins = || s.shape().0.iter().map(|b| b.margin);
    let least = margins().fold(f64::INFINITY, f64::min);
    let greatest = margins().fold(f64::NEG_INFINITY, f64::max);
    let row = |fraction: f64| {
        // At share 1 each end is the declared one to the bit.
        let toward = |margin: f64, end: f64| (1.0 - fraction) * margin + fraction * end;
        let (lo, hi) = (toward(least, lo), toward(greatest, hi));
        let stat = Statistic::Mean { lo, hi };
        let groups = s.loan.groups.iter().enumerate().map(|(i, g)| {
            let values: Vec<f64> = g.lent.iter().flat_map(|l| l.values.clone()).collect();
            let (under, over) = clipped(&stat, &values).unwrap_or_default();
            let label = format!("range/{}/{fraction}", g.input.stratum);
            RangeGroup {
                stratum: name(&g.input.stratum),
                size: size(i, cluster_sd(s, i), stat, label),
                under,
                over,
                values: values.len() as u64,
            }
        });
        (lo < s.at && s.at < hi).then(|| RangeRow {
            fraction,
            lo,
            hi,
            above: hi - greatest,
            below: least - lo,
            groups: groups.collect(),
        })
    };
    Some(Ranges {
        least_margin: least,
        greatest_margin: greatest,
        rows: RANGES.into_iter().filter_map(row).collect(),
    })
}

fn spread(s: &Simulation, i: usize, g: &LentGroup, size: Sizing) -> Spread {
    let by = |l: &Lent| LentBy {
        pick: l.pick.as_deref().map(name),
        pooled: l.pooled,
        clusters: l.clusters,
    };
    let kept = &g.lent[g.sd_from];
    let sizes = || {
        let cluster_sd = sd_interval(kept, cluster_sd(s, i));
        let at = |sd: f64, end: &str| {
            let label = format!("spread/{}/{end}", g.input.stratum);
            size(i, sd, s.stat(), label)
        };
        SpreadSizes {
            icc: icc_interval(kept),
            clusters: Ends {
                low: at(cluster_sd.low, "low"),
                at: at(cluster_sd.at, "at"),
                high: at(cluster_sd.high, "high"),
            },
            cluster_sd,
        }
    };
    Spread {
        stratum: name(&g.input.stratum),
        sd: by(kept),
        icc: by(&g.lent[g.icc_from]),
        sizes: matches!(s.stat(), Statistic::Mean { .. }).then(sizes),
    }
}

/// A stratum or a candidate as output prints it; the pooled group stays `""`.
fn name(of: &str) -> String {
    match of {
        "" => String::new(),
        s => shown(s).into(),
    }
}

fn per_group(s: &Simulation) -> PerGroup {
    let groups = (s.groups.iter().enumerate())
        .map(|(i, g)| GroupPower {
            stratum: name(&g.stratum),
            power: s.chance(&[s.units_at(i, s.at)]).into(),
        })
        .collect();
    PerGroup {
        target: s.target_each(),
        groups,
    }
}

/// Contrast `c`: its mean in each group, and the plan's chance with every group's units there.
fn at_lender(s: &Simulation, c: usize) -> AtLender {
    let groups: Vec<LenderMean> = (s.loan.groups.iter())
        .map(|g| {
            let lent = &g.lent[c];
            LenderMean {
                stratum: name(&g.input.stratum),
                pooled: lent.pooled,
                clusters: lent.clusters,
                mean: mean_interval(lent),
            }
        })
        .collect();
    let chance = |end: fn(&Ends<f64>) -> f64| {
        let units: Vec<_> = (groups.iter().enumerate())
            .map(|(i, g)| (i, end(&g.mean)))
            .collect();
        s.chance(&units).into()
    };
    AtLender {
        pick: s.loan.groups[0].lent[c].pick.as_deref().map(name),
        power: Ends {
            low: chance(|m| m.low),
            at: chance(|m| m.at),
            high: chance(|m| m.high),
        },
        groups,
    }
}

/// The units per cluster of an estimate, a mean over its clusters.
fn units_per_cluster(l: &Lent) -> f64 {
    l.units as f64 / l.clusters as f64
}

/// The mean of the estimate's cluster means with its t interval on clusters - 1 degrees of
/// freedom. One cluster bounds nothing: its interval has no finite end.
fn mean_interval(l: &Lent) -> Ends<f64> {
    let k = l.clusters as f64;
    let sd = (l.var * (l.icc + (1.0 - l.icc) / units_per_cluster(l))).sqrt();
    let t = quantile::t((1.0 + INTERVAL) / 2.0, k - 1.0).unwrap_or(f64::INFINITY);
    let half = t * sd / k.sqrt();
    Ends {
        low: l.mean - half,
        at: l.mean,
        high: l.mean + half,
    }
}

/// The estimate's icc with the exact F interval of the one-way normal model, floored at 0. With
/// no degree of freedom it bounds nothing: 0 to 1.
fn icc_interval(l: &Lent) -> Ends<f64> {
    let (k, m) = (l.clusters as f64, units_per_cluster(l));
    let own = 1.0 - l.icc;
    let end = |p: f64, open: f64| {
        quantile::f(p, k - 1.0, l.units as f64 - k).map_or(open, |q| {
            // (F / q - 1) / (F / q + m - 1) with F = 1 + m icc / own, times own q / own q.
            let f = own + m * l.icc;
            ((f - own * q) / (f + (m - 1.0) * own * q)).max(0.0)
        })
    };
    Ends {
        low: end((1.0 + INTERVAL) / 2.0, 0.0),
        at: l.icc,
        high: end((1.0 - INTERVAL) / 2.0, 1.0),
    }
}

/// `sd`, a sd that rests on the estimate's clusters, with its chi-square interval on
/// clusters - 1 degrees of freedom. One cluster bounds nothing.
fn sd_interval(l: &Lent, sd: f64) -> Ends<f64> {
    let df = l.clusters as f64 - 1.0;
    let end =
        |p: f64, open: f64| quantile::chi_square(p, df).map_or(open, |q| sd * (df / q).sqrt());
    Ends {
        low: end((1.0 + INTERVAL) / 2.0, 0.0),
        at: sd,
        high: end((1.0 - INTERVAL) / 2.0, f64::INFINITY),
    }
}

/// `x` with four significant digits: -4.5912 is `-4.591`, 1 is `1`.
fn digits(x: f64) -> String {
    let rounded: f64 = format!("{x:.3e}").parse().unwrap_or(x);
    // A sum with 0 turns -0 into 0.
    (rounded + 0.0).to_string()
}

fn power_text(p: &Shown<f64>) -> String {
    p.text(|&p| format!("{:.2}", cut(p)))
}

/// `[low, high]`.
fn between(e: &Ends<f64>) -> String {
    format!("[{}, {}]", digits(e.low), digits(e.high))
}

/// `4 clusters`, and that they are the pooled estimate's when `pooled`.
fn lenders(clusters: u64, pooled: bool) -> String {
    let from = if pooled {
        ", from the pooled estimate"
    } else {
        ""
    };
    format!("{clusters} clusters{from}")
}

impl Consequence {
    /// The lines `review` prints under the hypothesis, whose `design.power` is `target`.
    pub fn lines(&self, target: f64) -> Vec<String> {
        std::iter::once(self.per_group.line(target))
            .chain(self.at_lender.iter().map(|a| a.line(target)))
            .chain(self.range.iter().flat_map(Ranges::lines))
            .chain(self.spread.iter().map(Spread::line))
            .chain(self.margin.iter().flat_map(margin_lines))
            .chain(self.selection.iter().map(forecast_line))
            .collect()
    }
}

impl PerGroup {
    fn line(&self, target: f64) -> String {
        if let [g] = &self.groups[..] {
            let (group, power) = (in_group(&g.stratum), power_text(&g.power));
            return format!("Power in {group} {power}, target {}.", decimals(target));
        }
        let each: Vec<String> = (self.groups.iter())
            .map(|g| format!("{} {}", g.stratum, power_text(&g.power)))
            .collect();
        format!(
            "Power per stratum, target {} each: {}.",
            digits(self.target),
            each.join(", ")
        )
    }
}

impl AtLender {
    fn line(&self, target: f64) -> String {
        let pick = (self.pick.as_ref()).map_or(String::new(), |p| format!(", {p} as the pick"));
        let power = self.power.map(power_text);
        let means: Vec<String> = (self.groups.iter())
            .map(|g| {
                format!(
                    "{} {} {}, {}",
                    in_group(&g.stratum),
                    digits(g.mean.at),
                    between(&g.mean),
                    lenders(g.clusters, g.pooled)
                )
            })
            .collect();
        format!(
            "At the lender's estimate{pick}: power {}; {} with every mean at its low end, {} at its high end; the target is {}. Mean, 95% interval: {}.",
            power.at,
            power.low,
            power.high,
            decimals(target),
            means.join("; ")
        )
    }
}

impl Ranges {
    fn lines(&self) -> Vec<String> {
        let (above, below) = if self.least_margin == self.greatest_margin {
            ("above the margin", "below")
        } else {
            ("above the upper margin", "below the lower margin")
        };
        let line = |r: &RangeRow| {
            let noun = |i: usize, noun: &'static str| if i == 0 { noun } else { "" };
            let sizes: Vec<String> = (r.groups.iter().enumerate())
                .map(|(i, g)| {
                    let size = g.size.text(|n| n.text() + noun(i, " clusters"));
                    format!("{size} in {}", in_group(&g.stratum))
                })
                .collect();
            let clips: Vec<String> = (r.groups.iter().enumerate())
                .map(|(i, g)| {
                    let clipped = g.under + g.over;
                    let of = noun(i, " lender values");
                    format!("{clipped} of {}{of} in {}", g.values, in_group(&g.stratum))
                })
                .collect();
            let then = match r.groups.iter().any(|g| g.under + g.over > 0) {
                false => "",
                true if r.fraction == 1.0 => " The gate's spread is that of the clipped values.",
                true => " This range clips; the spread would be smaller after a refit.",
            };
            format!(
                "Range [{}, {}], {} {above} and {} {below}: {}; clips {}.{then}",
                digits(r.lo),
                digits(r.hi),
                digits(r.above),
                digits(r.below),
                sizes.join(", "),
                clips.join(", ")
            )
        };
        self.rows.iter().map(line).collect()
    }
}

/// The forecast, with a list under it: one line per rule and the bias of both.
fn forecast_line(forecast: &Shown<Forecast>) -> String {
    let f = match forecast {
        Shown::Is(f) => f,
        Shown::LeftOut { left_out } => {
            return format!("Selection forecast: {}.", not_shown("", left_out));
        }
    };
    let strata: Vec<String> = (f.strata.iter())
        .map(|s| {
            format!(
                "{}: {} of {}, {} units each, the plan takes {}",
                in_group(&s.stratum),
                s.plan_clusters,
                s.lender_clusters,
                digits(s.lender_units_per_cluster),
                digits(s.plan_units_per_cluster)
            )
        })
        .collect();
    let mut lines = vec![format!(
        "Selection forecast, {} resamples of the lender's clusters ({}):",
        f.resamples,
        strata.join("; ")
    )];
    for r in &f.rules {
        let wins: Vec<String> = (r.wins.iter())
            .map(|w| format!("{} {:.2}", w.pick, cut(w.share)))
            .collect();
        let passes = match &r.passes {
            Shown::Is(p) => format!("its pick passes with chance {:.2}", cut(*p)),
            Shown::LeftOut { left_out } => {
                format!("its pick's chance is {}", not_shown("", left_out))
            }
        };
        let no_rule = match SelectionRule::deserialize(json!(r.rule)) {
            Ok(_) => "",
            Err(_) => " The plan cannot ask for this rule.",
        };
        lines.push(format!(
            "{} picks {}; {passes}.{no_rule}",
            r.rule,
            wins.join(", ")
        ));
    }
    lines.push(
        "The same lender values choose the pick and give its chance, so both chances lean high."
            .into(),
    );
    lines.join("\n    - ")
}

fn margin_lines(margins: &Shown<Vec<MarginShare>>) -> Vec<String> {
    match margins {
        Shown::Is(all) => all.iter().map(MarginShare::line).collect(),
        Shown::LeftOut { left_out } => vec![format!(
            "The margin as a share of the control's cost: {}.",
            not_shown("", left_out)
        )],
    }
}

impl MarginShare {
    fn line(&self) -> String {
        // The first share names what it is a share of.
        let mut of = " of the control's cost";
        let each: Vec<String> = (self.groups.iter())
            .map(|g| {
                let group = in_group(&g.stratum);
                match &g.cost {
                    Shown::Is(c) => format!(
                        "{}{} in {group} (cost {}, {})",
                        digits(c.share),
                        std::mem::take(&mut of),
                        digits(c.cost),
                        lenders(c.clusters, c.pooled)
                    ),
                    Shown::LeftOut { left_out } => not_shown(&format!(" in {group}"), left_out),
                }
            })
            .collect();
        format!("Margin {}: {}.", digits(self.margin), each.join(", "))
    }
}

impl LentBy {
    /// `arm-a (4 clusters)`, or `4 clusters` for a contrast that names no pick.
    fn text(&self) -> String {
        let clusters = lenders(self.clusters, self.pooled);
        match &self.pick {
            Some(p) => format!("{p} ({clusters})"),
            None => clusters,
        }
    }
}

impl Spread {
    fn line(&self) -> String {
        let from = if self.sd == self.icc {
            format!("sd and icc from {}", self.sd.text())
        } else {
            format!("sd from {}, icc from {}", self.sd.text(), self.icc.text())
        };
        let sizes = self.sizes.as_ref().map_or(String::new(), |s| {
            let n = s.clusters.map(|n| n.text(Size::text));
            format!(
                " icc {} {}; sd of a cluster mean {} {}; clusters needed at the low end, the estimate and the high end: {}, {}, {}.",
                digits(s.icc.at),
                between(&s.icc),
                digits(s.cluster_sd.at),
                between(&s.cluster_sd),
                n.low,
                n.at,
                n.high
            )
        });
        format!("Spread in {}: {from}.{sizes}", in_group(&self.stratum))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_is_a_reason() {
        let left = Shown::from(Err::<f64, _>(Error::Parameter("work")));
        let why = "it would draw more than 2000 million values";
        assert_eq!(
            serde_json::to_value(&left).unwrap(),
            serde_json::json!({ "left_out": why })
        );
        assert_eq!(power_text(&left), format!("not shown ({why})"));
        assert_eq!(
            serde_json::to_value(Shown::from(Ok(0.5))).unwrap(),
            serde_json::json!(0.5)
        );
    }

    #[test]
    fn the_worst_stratum_is_by_mean_where_strata_differ_in_size() {
        // One unit in the first stratum, ten in the second. Per stratum the first candidate has
        // means 3 and 0, the second 0 and 1.
        let one = |units: f64, sums: [f64; 2]| Drawn {
            clusters: vec![(units, sums.to_vec())],
            draws: 1,
        };
        let strata = [one(1.0, [3.0, 0.0]), one(10.0, [0.0, 10.0])];
        let mut rng = Rng::from_seed([0; 32]);
        assert_eq!(picks(&strata, Direction::Lower, &mut rng), [0, 1]);
    }

    #[test]
    fn a_range_line_counts_the_values_clipped_at_both_ends() {
        let group = RangeGroup {
            stratum: "code".into(),
            size: Shown::Is(Size::Clusters(12)),
            under: 1,
            over: 2,
            values: 8,
        };
        let row = RangeRow {
            fraction: 0.5,
            lo: -1.0,
            hi: 1.0,
            above: 1.0,
            below: 1.0,
            groups: vec![group],
        };
        let ranges = Ranges {
            least_margin: 0.0,
            greatest_margin: 0.0,
            rows: vec![row],
        };
        let line = &ranges.lines()[0];
        assert!(
            line.contains("; clips 3 of 8 lender values in code."),
            "{line}"
        );
    }

    #[test]
    fn a_number_prints_with_four_significant_digits() {
        let printed = [-4.59122, 1.0, -0.0, 0.59122, 12345.6, 0.00012346].map(digits);
        assert_eq!(
            printed,
            ["-4.591", "1", "0", "0.5912", "12350", "0.0001235"]
        );
    }

    #[test]
    fn a_share_left_out_names_its_group() {
        let group = |stratum: &str, cost: Shown<Cost>| GroupShare {
            stratum: stratum.into(),
            cost,
        };
        let left_out = "The control's cost is 0.".into();
        let cost = Cost {
            cost: 2.0,
            clusters: 4,
            pooled: false,
            share: 0.25,
        };
        let m = MarginShare {
            margin: 0.5,
            groups: vec![
                group("code", Shown::LeftOut { left_out }),
                group("", Shown::Is(cost)),
            ],
        };
        assert_eq!(
            m.line(),
            "Margin 0.5: not shown in code (The control's cost is 0), 0.25 of the control's cost in the pooled group (cost 2, 4 clusters)."
        );
    }
}
