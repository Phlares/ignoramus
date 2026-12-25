//! What the values a plan declares lead to, for one hypothesis the power gate simulates.
//! `check --json` and `review` print it. It sizes nothing, and no rule reads it.
use super::named::{Lent, Simulation, cut, decimals, fault, in_group, shown};
use evidence::{Error, quantile};
use serde::Serialize;

/// The level of every interval, two-sided.
pub const INTERVAL: f64 = 0.95;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Consequence {
    pub per_group: PerGroup,
    /// One per contrast the hypothesis stands for, in the order of the candidates.
    pub at_lender: Vec<AtLender>,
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
            Err(e) => Shown::LeftOut { left_out: fault(e) },
        }
    }
}

impl<T> Shown<T> {
    /// The value by `print`, or `not shown (<why>)`.
    fn text(&self, print: impl Fn(&T) -> String) -> String {
        match self {
            Shown::Is(x) => print(x),
            Shown::LeftOut { left_out } => format!("not shown ({left_out})"),
        }
    }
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

/// The consequence of what the gate simulated in `s`.
pub(super) fn of(s: &Simulation) -> Consequence {
    let contrasts = s.loan.groups.first().map_or(0, |g| g.lent.len());
    Consequence {
        per_group: per_group(s),
        at_lender: (0..contrasts).map(|c| at_lender(s, c)).collect(),
    }
}

/// The stratum as output prints it, `""` for the pooled group.
fn name(stratum: &str) -> String {
    match stratum {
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
        pick: (s.loan.groups[0].lent[c].pick.as_deref()).map(|p| shown(p).to_string()),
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
            "Power per stratum, target {:.2} each: {}.",
            cut(self.target),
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
    fn a_number_prints_with_four_significant_digits() {
        let printed = [-4.59122, 1.0, -0.0, 0.59122, 12345.6, 0.00012346].map(digits);
        assert_eq!(
            printed,
            ["-4.591", "1", "0", "0.5912", "12350", "0.0001235"]
        );
    }
}
