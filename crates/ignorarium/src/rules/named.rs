//! The cross-field checks. A rule row names one (`check = "named:<name>"`); its
//! `when` gates it like a generic rule. Each check gets the row's target pattern,
//! selects its nodes with it, and reports only at those nodes. A check skips what
//! is missing or mistyped: the generic rules report that.
use super::consequence::{self, Consequence};
use super::generic::{applies, diagnostic, join, join_key, plain_key, safe_key, select};
use super::{BoxRecords, Check, NoRecords, REPLICATES, Rule, has_format, is_study_id};
use crate::analysis::Source;
use crate::backend::PINNED_LEVEL;
use crate::derived::{
    ANALYSIS, Alpha, Analysis, Carried, Estimate, GatePrediction, Inputs, Instrument,
    PredictedGroup, Selection, StudyState, Verdict, contrast_key,
};
use crate::diag::{Diagnostic, printable};
use crate::family::{self as fam, MemberSpec};
use crate::inputs::{self, Found, input_path};
use crate::payload::{self, PayloadError};
use crate::power::{required_clusters, z};
use crate::prior::{PriorUse, Seen, same_data};
use crate::records::{self, Record};
use crate::schedule::{self, ROW_CAP};
use crate::seed::seed;
use crate::spec::model::{
    Claim, Outcome, Replicates, SELECTED, Scalar, SelectionRule, Spec, StatisticSpec,
};
use crate::store::{Store, is_digest};
use crate::stream::{self, LogName};
use evidence::claim::{Bound, Statistic};
pub use evidence::power::CAP;
use evidence::power::{
    Plan, Staged, StagedStratum, Stratum, Tables, WORK, clusters_needed, mean_sd, resize_count,
    simulate, staged_on, tables,
};
use evidence::rng::Rng;
use evidence::{Error, Tail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct CheckCtx {
    /// The study root. Every file the checks read lives under this folder.
    pub root: PathBuf,
    pub prior: Box<dyn PriorUse>,
    /// The highest isolation level this machine offers.
    pub machine_max_level: u8,
    /// The spec text the loader parsed, for checks that read comments.
    pub spec_text: String,
    pub records: Box<dyn BoxRecords>,
    /// The content store inputs resolve from first.
    pub store: Store,
    /// The hash the register record and the schedule hold for this spec. It seeds the power
    /// gate, so every check of one spec gives the same power.
    pub spec_hash: [u8; 32],
    /// What the power gate found, so the power report shows the simulation the rules ran.
    pub gates: Gates,
    /// The payload folder's tree hash, once read: see `payload_hash`.
    pub payload: OnceCell<Result<String, PayloadError>>,
    /// One entry per element of the spec's `family.members`, as `family::load` read it;
    /// empty for a spec without `[family]`.
    pub members: Vec<Result<MemberSpec, String>>,
    /// The study ids of the family this spec is checked under, as `family::check` sets them
    /// for a member: its root and every member. Empty for any other check.
    pub family_ids: Vec<String>,
}

impl CheckCtx {
    /// A context with no prior use and no records, for the folder `root`.
    pub fn empty(root: &Path) -> CheckCtx {
        CheckCtx {
            root: root.to_path_buf(),
            prior: Box::new(crate::prior::NoPriorUse),
            machine_max_level: 2,
            spec_text: String::new(),
            records: Box::new(NoRecords),
            store: Store {
                root: root.join("store"),
            },
            spec_hash: [0; 32],
            gates: Gates::default(),
            payload: OnceCell::new(),
            members: vec![],
            family_ids: vec![],
        }
    }

    /// The tree hash of the payload folder under `root`, read the first time a check asks for
    /// it. Every rule of one check, and the `register` that freezes the hash, compare that one
    /// hash, even when the folder changes meanwhile.
    pub fn payload_hash(&self) -> &Result<String, PayloadError> {
        self.payload
            .get_or_init(|| payload::tree_hash(&self.root.join(payload::DIR)))
    }
}

/// Where a check fired, and text for the end of the rule's problem sentence.
struct Hit {
    path: String,
    detail: Option<String>,
}

fn hit(path: impl Into<String>) -> Hit {
    Hit {
        path: path.into(),
        detail: None,
    }
}

/// Spec, context, and the target pattern of the rule row that runs it.
type NamedFn = fn(&Value, &CheckCtx, &str) -> Vec<Hit>;

const NAMED: &[(&str, NamedFn)] = &[
    ("label-allowed-for-mode", label_allowed),
    ("power-at-side", power_at_side),
    ("power-met", power_met),
    ("stream-level", stream_level),
    ("estimates-from-record", estimates_from_record),
    ("reference-finished", reference_finished),
    ("reference-not-self", reference_not_self),
    ("replicates-done", replicates_done),
    ("replicates-passed", replicates_passed),
    ("replicates-confirmatory", replicates_confirmatory),
    ("estimates-same-code", estimates_same_code),
    ("deviation-borrowed", deviation_borrowed),
    ("confirmation-disjoint", confirmation_disjoint),
    ("data-fresh", data_fresh),
    ("from-selection", from_selection),
    ("family-confirmatory", family_confirmatory),
    ("family-members", family_members),
    ("family-pinned", family_pinned),
    ("family-selection", family_selection),
    ("family-room", family_room),
    ("family-lock", family_lock),
    ("units-declared", units_declared),
    ("row-cap", row_cap),
    ("selection-stage", selection_stage),
    ("selection-pooled", selection_pooled),
    ("reserve-declared", reserve_declared),
    ("reserve-pinned", reserve_pinned),
    ("reserve-strata", reserve_strata),
    ("resize-tested", resize_tested),
    ("condition-declared", condition_declared),
    ("param-shape", param_shape),
    ("claim-required", claim_required),
    ("hypothesis-shape", hypothesis_shape),
    ("hypothesis-strata", hypothesis_strata),
    (BASIS_STATED, basis_stated),
    ("basis-entry", basis_entry),
    ("alpha-shares", alpha_shares),
    ("budget-present", budget_present),
    ("route-valid", route_valid),
    ("follow-on-exists", follow_on_exists),
    ("follow-on-shares", follow_on_shares),
    ("depth-cap", depth_cap),
    ("seed-sets-disjoint", seed_sets_disjoint),
    ("trigger-declared", trigger_declared),
    ("spawn-operator-declared", spawn_operator_declared),
    ("spawn-value-fits", spawn_value_fits),
    ("acts-on-declared", acts_on_declared),
    ("triggers-need-selection", triggers_need_selection),
    ("triggers-declared", triggers_declared),
    ("child-declared-once", child_declared_once),
    ("isolation-reachable", isolation_reachable),
    ("input-path-safe", input_path_safe),
    ("input-path-nested", input_path_nested),
    ("input-hash-matches", input_hash_matches),
    ("rule-base-matches", rule_base_matches),
    ("secret-scan", secret_scan),
    ("comment-scan", comment_scan),
];

fn lookup(name: &str) -> Option<NamedFn> {
    NAMED.iter().find(|(n, _)| *n == name).map(|(_, f)| *f)
}

pub(super) fn is_known(name: &str) -> bool {
    lookup(name).is_some()
}

/// Every violation of the named rules, in rule-file order.
pub fn check_named(spec: &Value, rules: &[Rule], ctx: &CheckCtx) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for rule in rules.iter().filter(|r| applies(r, spec)) {
        let Check::Named(name) = &rule.check else {
            continue;
        };
        let Some(run) = lookup(name) else { continue };
        for h in run(spec, ctx, &rule.path) {
            let problem = match h.detail {
                Some(d) => format!("{} {d}", rule.problem),
                None => rule.problem.clone(),
            };
            out.push(diagnostic(rule, h.path, problem));
        }
    }
    out
}

// ---- reading the spec: one path syntax, `select`'s ----

/// The existing nodes a pattern selects, with their concrete paths.
fn nodes<'a>(spec: &'a Value, pattern: &str) -> Vec<(String, &'a Value)> {
    select(spec, pattern)
        .into_iter()
        .filter_map(|(p, v)| Some((p, v?)))
        .collect()
}

fn val<'a>(spec: &'a Value, path: &str) -> Option<&'a Value> {
    nodes(spec, path).into_iter().next().map(|(_, v)| v)
}

fn text<'a>(spec: &'a Value, path: &str) -> Option<&'a str> {
    val(spec, path)?.as_str()
}

fn list<'a>(spec: &'a Value, path: &str) -> Option<&'a Vec<Value>> {
    val(spec, path)?.as_array()
}

fn texts<'a>(spec: &'a Value, pattern: &str) -> Vec<&'a str> {
    nodes(spec, pattern)
        .into_iter()
        .filter_map(|(_, v)| v.as_str())
        .collect()
}

/// One hit per selected node that satisfies `bad`.
fn flag(spec: &Value, pattern: &str, bad: impl Fn(&Value) -> bool) -> Vec<Hit> {
    nodes(spec, pattern)
        .into_iter()
        .filter(|(_, v)| bad(v))
        .map(|(p, _)| hit(p))
        .collect()
}

/// For a pattern `<parent>.<leaf>`: each selected parent as (leaf path, parent node, leaf
/// node), the leaf `None` where the parent lacks it.
fn children<'a>(spec: &'a Value, pattern: &str) -> Vec<(String, &'a Value, Option<&'a Value>)> {
    let (parent, leaf) = pattern.rsplit_once('.').unwrap_or(("", pattern));
    let parents = if parent.is_empty() {
        vec![(String::new(), spec)]
    } else {
        nodes(spec, parent)
    };
    parents
        .into_iter()
        .map(|(p, el)| (join(&p, leaf), el, el.get(leaf)))
        .collect()
}

/// One hit per leaf of `children`, present or not, that satisfies `bad` with its parent.
fn flag_child(
    spec: &Value,
    pattern: &str,
    bad: impl Fn(&Value, Option<&Value>) -> bool,
) -> Vec<Hit> {
    children(spec, pattern)
        .into_iter()
        .filter(|(_, parent, leaf)| bad(parent, *leaf))
        .map(|(p, _, _)| hit(p))
        .collect()
}

/// `children` with the leaf present.
fn with_parent<'a>(spec: &'a Value, pattern: &str) -> Vec<(String, &'a Value, &'a Value)> {
    children(spec, pattern)
        .into_iter()
        .filter_map(|(p, el, v)| Some((p, el, v?)))
        .collect()
}

/// For a pattern `<parent>.*`: each `*` key of each selected table, with its path. The key is
/// read from the table, since the path names an unsafe key `<key>`.
fn keys<'a>(spec: &'a Value, pattern: &str) -> Vec<(String, &'a str)> {
    let parent = pattern.strip_suffix(".*").unwrap_or(pattern);
    nodes(spec, parent)
        .into_iter()
        .filter_map(|(p, t)| Some((p, t.as_object()?)))
        .flat_map(|(p, m)| {
            m.keys()
                .filter(|k| plain_key(k))
                .map(move |k| (join_key(&p, k), k.as_str()))
        })
        .collect()
}

/// A hypothesis with a `claim`, well formed or not: E-HYP-003 judges its shape.
fn has_claim(hypothesis: &Value) -> bool {
    hypothesis.get("claim").is_some()
}

fn role(input: &Value) -> Option<&str> {
    input.get("role")?.as_str()
}

/// A selection, confirmation or reserve input: one cluster, with units, a stratum and fresh
/// data.
fn is_cluster(input: &Value) -> bool {
    matches!(role(input), Some("selection" | "confirmation" | "reserve"))
}

fn is_reserve(input: &Value) -> bool {
    role(input) == Some("reserve")
}

/// The input's `(exact, normalized)` hashes, from the store first; `None` when there is no
/// file to read or its path is unsafe.
fn input_hashes(ctx: &CheckCtx, input: &Value) -> Option<(String, String)> {
    inputs::hashes_of(&ctx.store, &ctx.root, input)
}

fn input_path_safe(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| {
        v.as_str()
            .is_some_and(|rel| input_path(&ctx.root, rel).is_none())
    })
}

/// An input whose path lies inside another input's path (`data/a` and `data/a/b`), or that
/// names an earlier input's file in another spelling (`data/a` and `data//a/`): empty segments
/// are skipped when a path is read. Two equal strings are E-UNQ-001's.
fn input_path_nested(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let all: Vec<(String, &str, Vec<&str>)> = nodes(spec, pat)
        .into_iter()
        .filter_map(|(p, v)| {
            let raw = v.as_str()?;
            Some((p, raw, raw.split('/').filter(|s| !s.is_empty()).collect()))
        })
        .collect();
    let within = |i: usize| {
        let (_, raw, inner) = &all[i];
        (all.iter().enumerate()).any(|(j, (_, other, outer))| {
            // Shorter, or as long and listed earlier.
            let before = (outer.len(), j) < (inner.len(), i);
            other != raw && !outer.is_empty() && before && inner.starts_with(outer)
        })
    };
    (0..all.len())
        .filter(|&i| within(i))
        .map(|i| hit(all[i].0.clone()))
        .collect()
}

fn input_hash_matches(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let mut out = vec![];
    for (path, input, sha) in with_parent(spec, pat) {
        let (Some(want), Some(rel)) = (sha.as_str(), input.get("path").and_then(Value::as_str))
        else {
            continue;
        };
        if want.is_empty() {
            continue;
        }
        match inputs::resolve(&ctx.store, &ctx.root, rel, want) {
            Found::Stored { .. } | Found::Unsafe => {}
            Found::File { exact, .. } if exact == want => {}
            Found::File { .. } | Found::Missing => out.push(hit(path)),
            Found::Damaged(why) => out.push(Hit {
                path,
                detail: Some(format!("The store entry for this pin is damaged: {why}.")),
            }),
        }
    }
    out
}

fn rule_base_matches(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| {
        v.as_str()
            .is_some_and(|s| !s.is_empty() && s != crate::identity::rules_sha256())
    })
}

fn follow_on_exists(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| {
        v.as_str()
            .and_then(|rel| input_path(&ctx.root, rel))
            .is_some_and(|p| !p.is_file())
    })
}

/// E-CNF-005: a confirmation or reserve input whose data an earlier plan-log entry used. For a
/// member of a registered family, `family::exempt` uses do not count. The family is read only
/// for data some entry used, so family records that cannot be read refuse only such data.
fn data_fresh(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let id = text(spec, "study.id").unwrap_or_default();
    let family = OnceCell::new();
    let earlier = |exact: &str, normalized: &str| -> Result<Option<String>, String> {
        let unread = |e: crate::prior::PriorError| format!("The plan log cannot be read: {e}.");
        let first = ctx.prior.used(exact, normalized).map_err(unread)?;
        if first.is_none() {
            return Ok(None);
        }
        let found = family.get_or_init(|| ctx.records.locked_family(id));
        let found =
            (found.as_ref()).map_err(|e| format!("The family records cannot be read: {e}."))?;
        // The plan log's leaf indexes say nothing about a family in another log.
        match found.as_ref().filter(|f| f.log == LogName::Plan.as_str()) {
            None => Ok(first),
            Some(f) => (ctx.prior)
                .used_where(exact, normalized, &|i| !fam::exempt(f, i))
                .map_err(unread),
        }
    };
    let mut out = vec![];
    for (path, input, _) in with_parent(spec, pat) {
        if !matches!(role(input), Some("confirmation" | "reserve")) {
            continue;
        }
        let Some((exact, normalized)) = input_hashes(ctx, input) else {
            continue;
        };
        let detail = match earlier(&exact, &normalized) {
            Ok(None) => continue,
            Ok(Some(id)) => format!("The earlier entry is {id}."),
            Err(why) => why,
        };
        out.push(Hit {
            path,
            detail: Some(detail),
        });
    }
    out
}

/// E-CNF-007 at each param that takes its condition from another study: a confirmation or
/// reserve input of this study holds the data of a selection input of that study, by exact or
/// normalized hash. A study that has not finished is W-REF-001's, and `register` waits for it.
fn from_selection(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let held: Vec<(String, (String, String))> = (nodes(spec, "inputs[*]").into_iter())
        .filter(|(_, i)| matches!(role(i), Some("confirmation" | "reserve")))
        .filter_map(|(p, i)| Some((p, input_hashes(ctx, i)?)))
        .collect();
    if held.is_empty() {
        return vec![];
    }
    (references(spec, pat).into_iter())
        .filter_map(|(path, from)| {
            let detail = match selection_data(ctx.records.as_ref(), &ctx.store, from) {
                Ok(None) => return None,
                Ok(Some(picked)) => {
                    let (input, selection) = *fam::shared(&held, &picked).first()?;
                    format!(
                        "Its input {input} holds the data of selection input {selection} of study {from}."
                    )
                }
                Err(why) => why,
            };
            Some(at(&path, detail))
        })
        .collect()
}

/// The data of each selection input of study `from` once it has finished, by its path in the
/// plan the box stored: the store's hashes of the digest its `inputs` record froze at its first
/// run. An input absent then holds no data. `None` while the study has not finished. Records,
/// a plan or a store copy that cannot be read are an error. `check` reads it through
/// E-CNF-007, and `run` for data that was absent at registration.
pub fn selection_data(
    records: &dyn BoxRecords,
    store: &Store,
    from: &str,
) -> Result<Option<fam::NamedData>, String> {
    let unread = |e: String| format!("The box cannot read the records of study {from}: {e}.");
    let all = records.study(from).map_err(unread)?;
    let closed = |log: &str, slot| records.stream_closed(log, from, slot);
    if !matches!(
        StudyState::of(all.clone(), closed).map_err(unread)?,
        StudyState::Finished(_)
    ) {
        return Ok(None);
    }
    let frozen = (all.iter().flatten().find_map(Inputs::of))
        .ok_or_else(|| format!("Study {from} recorded no inputs."))?;
    let plan = (records.spec(from).map_err(unread)?)
        .ok_or_else(|| format!("The box holds no plan of study {from}."))?;
    let plan = crate::spec::parse(&plan)
        .map_err(|e| format!("The plan of study {from} cannot be read: {e}."))?;
    let mut out = vec![];
    for (at, input) in nodes(&plan.value, "inputs[*]") {
        if role(input) != Some("selection") {
            continue;
        }
        let path = input.get("path").and_then(Value::as_str);
        let digest = (frozen.inputs.iter())
            .find(|(p, _)| Some(p.as_str()) == path)
            .ok_or_else(|| format!("The inputs record of study {from} lacks its {at}."))?;
        let Some(digest) = &digest.1 else {
            continue;
        };
        match inputs::stored(store, digest) {
            Some(Found::Stored { digest, meta }) => {
                out.push((at, (digest, meta.normalized_sha256)));
            }
            _ => {
                return Err(format!(
                    "The store holds no readable copy of the {at} of study {from}."
                ));
            }
        }
    }
    Ok(Some(out))
}

/// W-FAM-002 at each `follow_on[*].spec` of a confirmatory study: a confirmatory spec reachable
/// from it through `follow_on` routes, at any depth, holds confirmation or reserve data this
/// study holds, and is not one of this study's family members. Unreadable and unsafe specs are
/// E-END-002's and E-PTH-001's. Each spec is read once per route, so a cycle ends.
fn follow_on_shares(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let held = |value: &Value| {
        let hashes = inputs::spec_hashes(&ctx.store, &ctx.root, value);
        fam::data(value, &hashes, &["confirmation", "reserve"])
    };
    let mine = held(spec);
    let id = |v: &Value| {
        v.pointer("/study/id")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    // The ids of this study's family: its own `[family]`, the root's family a member check
    // passes in, or the registered lock. `None` when the records cannot be read.
    let family = OnceCell::new();
    let ids = || -> Option<&Vec<String>> {
        family
            .get_or_init(|| {
                let own: Vec<String> = id(spec).into_iter().collect();
                if spec.get("family").is_some() {
                    let members = ctx.members.iter().flatten();
                    return Some(
                        [
                            own,
                            members.filter_map(|m| Some(m.id()?.to_string())).collect(),
                        ]
                        .concat(),
                    );
                }
                if !ctx.family_ids.is_empty() {
                    return Some(ctx.family_ids.clone());
                }
                let found = own.first().map(|i| ctx.records.locked_family(i));
                match found {
                    Some(Err(_)) => None,
                    Some(Ok(Some(f))) => {
                        let members = f.lock.members.iter().map(|m| m.id.clone());
                        Some(std::iter::once(f.root.clone()).chain(members).collect())
                    }
                    _ => Some(own),
                }
            })
            .as_ref()
    };
    let mut out = vec![];
    for (path, first) in nodes(spec, pat) {
        let mut seen: Vec<PathBuf> = vec![];
        let mut todo: Vec<String> = first.as_str().map(str::to_string).into_iter().collect();
        let mut found = vec![];
        while let Some(rel) = todo.pop() {
            let Some(file) = input_path(&ctx.root, &rel) else {
                continue;
            };
            if seen.contains(&file) {
                continue;
            }
            seen.push(file.clone());
            let Some(next) = inputs::read_regular(&file).and_then(|b| crate::spec::parse(&b).ok())
            else {
                continue;
            };
            let routes = (nodes(&next.value, "scope.end_of_run.follow_on[*].spec").into_iter())
                .filter_map(|(_, v)| v.as_str().map(str::to_string));
            todo.extend(routes);
            let same = crate::spec::hash_bytes(&next.hash) == Some(ctx.spec_hash);
            let confirmatory =
                next.value.pointer("/study/mode") == Some(&Value::from("confirmatory"));
            if same || !confirmatory || fam::shared(&held(&next.value), &mine).is_empty() {
                continue;
            }
            // A family member shares data by design; unreadable records only silence the warning.
            if ids().is_some_and(|ids| id(&next.value).is_none_or(|i| !ids.contains(&i))) {
                found.push(rel);
            }
        }
        if !found.is_empty() {
            found.sort();
            out.push(at(
                &path,
                format!(
                    "Reachable from here, {} holds confirmation or reserve data this study holds. To keep both claims, list it in this study's [family] before this study registers: that locks every member and takes a plan stream slot for each now.",
                    printable(&found.join(", ")),
                ),
            ));
        }
    }
    out
}

// ---- families ----

/// A member's path, its `family.members` entry, and what `family::load` read for it.
type Entry<'s, 'a> = (String, &'s Value, &'a Result<MemberSpec, String>);

/// The members `pat` (`family.members[*]`) selects, each with what `ctx.members` read for
/// it; `None` when `ctx.members` does not hold one entry per member, as in a context built
/// without `family::load`. E-FAM-002 then fails closed at each member.
fn read<'a, 's>(spec: &'s Value, ctx: &'a CheckCtx, pat: &str) -> Option<Vec<Entry<'s, 'a>>> {
    let all = nodes(spec, pat);
    (all.len() == ctx.members.len()).then(|| {
        (all.into_iter().zip(&ctx.members))
            .map(|((path, entry), m)| (path, entry, m))
            .collect()
    })
}

/// Each member `pat` selects that `ctx.members` loaded and that is not nested, with its path.
fn loaded<'a>(spec: &Value, ctx: &'a CheckCtx, pat: &str) -> Vec<(String, &'a MemberSpec)> {
    (read(spec, ctx, pat).unwrap_or_default().into_iter())
        .filter_map(|(path, _, m)| Some((path, m.as_ref().ok().filter(|m| !m.nested())?)))
        .collect()
}

fn at(path: &str, detail: String) -> Hit {
    Hit {
        path: path.to_string(),
        detail: Some(detail),
    }
}

/// E-FAM-001. At `family`: the study is not confirmatory. At `family.members[*]`, in a
/// confirmatory study: a member is not confirmatory, or uses a different log.
fn family_confirmatory(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let mode = text(spec, "study.mode");
    if pat == "family" {
        return flag(spec, pat, |v| {
            v.is_object() && mode.is_some_and(|m| m != "confirmatory")
        });
    }
    if mode != Some("confirmatory") {
        return vec![];
    }
    let log = val(spec, "study.test_log").and_then(Value::as_bool);
    (loaded(spec, ctx, pat).into_iter())
        .filter_map(|(path, m)| {
            let study = &m.raw.value["study"];
            let why = if study["mode"].as_str().is_some_and(|m| m != "confirmatory") {
                "It is not confirmatory."
            } else if study["test_log"]
                .as_bool()
                .zip(log)
                .is_some_and(|(a, b)| a != b)
            {
                "Its study.test_log is not this study's."
            } else {
                return None;
            };
            Some(at(&path, why.into()))
        })
        .collect()
}

/// E-FAM-002: a member that cannot be read, has the id of this study or of an earlier member,
/// is registered, is locked in a registered family, declares its own family, or lies under
/// another study root. A box whose records cannot be read, and a context that did not read the
/// members, fail closed.
fn family_members(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    // A member path that is mistyped or unsafe is the generic rules' to report.
    let safe = |entry: &Value| entry.as_str().and_then(|rel| input_path(&ctx.root, rel));
    let Some(members) = read(spec, ctx, pat) else {
        let unread = "This check did not read the member specs.";
        return (nodes(spec, pat).into_iter())
            .filter(|(_, entry)| safe(entry).is_some())
            .map(|(path, _)| at(&path, unread.into()))
            .collect();
    };
    let own = text(spec, "study.id");
    let unread = |e: &String| format!("The box records cannot be read: {e}.");
    let mut ids: Vec<(String, &str)> = vec![];
    let mut out = vec![];
    for (path, entry, m) in members {
        let m = match m {
            Ok(m) => m,
            Err(why) => {
                out.extend(safe(entry).map(|_| at(&path, why.clone())));
                continue;
            }
        };
        let v = &m.raw.value;
        let mut why = vec![];
        if let Some(id) = v["study"]["id"].as_str() {
            if Some(id) == own {
                why.push("It is this study.".to_string());
            } else if let Some((first, _)) = ids.iter().find(|(_, x)| *x == id) {
                why.push(format!("It has the study id of {first}."));
            } else {
                let registered = ctx.records.study(id).map(|r| r.is_some());
                match (registered, ctx.records.locked_members()) {
                    (Err(e), _) => why.push(unread(&e)),
                    (Ok(true), _) => why.push("It is already registered.".into()),
                    (Ok(false), Err(e)) => why.push(unread(&e)),
                    (Ok(false), Ok(l)) if l.iter().any(|u| u == id) => {
                        why.push("It is already locked in a registered family.".into())
                    }
                    (Ok(false), Ok(_)) => {}
                }
            }
            ids.push((path.clone(), id));
        }
        if m.nested() {
            why.push("It declares a family of its own.".into());
        }
        if m.root != ctx.root {
            why.push("It lies under another study root.".into());
        }
        out.extend(why.into_iter().map(|w| at(&path, w)));
    }
    out
}

/// E-FAM-003. At `family`: a selection input of this study has no data at the study root or
/// in the store. At `family.members[*]`: an input of a member has no `sha256`, or its data is
/// neither at the study root nor in the store. A `sha256` of another type, and an unsafe path,
/// are other rules' to report.
fn family_pinned(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    if pat == "family" {
        let absent: Vec<String> = (nodes(spec, "inputs[*]").into_iter())
            .filter(|(_, i)| role(i) == Some("selection"))
            .filter(|(_, i)| {
                let path = i.get("path").and_then(Value::as_str);
                path.is_some_and(|rel| input_path(&ctx.root, rel).is_some())
                    && input_hashes(ctx, i).is_none()
            })
            .map(|(p, _)| p)
            .collect();
        if absent.is_empty() {
            return vec![];
        }
        let detail = format!(
            "These selection inputs of this study are neither at the study root nor in the store: {}.",
            absent.join(", ")
        );
        return (nodes(spec, pat).into_iter())
            .filter(|(_, v)| v.is_object())
            .map(|(path, _)| at(&path, detail.clone()))
            .collect();
    }
    let mut out = vec![];
    for (path, m) in loaded(spec, ctx, pat) {
        let (mut unpinned, mut absent) = (vec![], vec![]);
        for (input, i, h) in fam::inputs(&m.raw.value, &m.input_hashes) {
            match (i.get("sha256"), h) {
                (None, _) => unpinned.push(input),
                (Some(Value::String(s)), _) if s.is_empty() => unpinned.push(input),
                (Some(Value::String(_)), None) => absent.push(input),
                _ => {}
            }
        }
        let found = [
            (unpinned, "have no sha256"),
            (absent, "are neither at the study root nor in the store"),
        ];
        for (list, why) in found.into_iter().filter(|(l, _)| !l.is_empty()) {
            out.push(at(
                &path,
                format!("These inputs {why}: {}.", list.join(", ")),
            ));
        }
    }
    out
}

/// E-FAM-004: a member's confirmation or reserve input holds the data of a selection input of
/// this study or of another member. A member's own selection data is E-CNF-004's.
fn family_selection(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let members = loaded(spec, ctx, pat);
    let own: Vec<(String, (String, String))> = nodes(spec, "inputs[*]")
        .into_iter()
        .filter(|(_, i)| role(i) == Some("selection"))
        .filter_map(|(p, i)| Some((format!("{p} of this study"), input_hashes(ctx, i)?)))
        .collect();
    let picked: Vec<Vec<(String, (String, String))>> = (members.iter())
        .map(|(path, m)| {
            (fam::data(&m.raw.value, &m.input_hashes, &["selection"]).into_iter())
                .map(|(input, h)| (format!("{input} of {path}"), h))
                .collect()
        })
        .collect();
    let mut out = vec![];
    for (n, (path, m)) in members.iter().enumerate() {
        let others: Vec<_> = (own.iter().cloned())
            .chain(
                (picked.iter().enumerate())
                    .filter(|(k, _)| *k != n)
                    .flat_map(|(_, p)| p.clone()),
            )
            .collect();
        let held = fam::data(&m.raw.value, &m.input_hashes, &["confirmation", "reserve"]);
        for (input, selection) in fam::shared(&held, &others) {
            out.push(at(
                path,
                format!("Its input {input} holds the data of selection input {selection}."),
            ));
        }
    }
    out
}

/// The plan slots that must stay free after the one this plan would open, `members` more for
/// the family it declares: `family::keep` of the box's members not yet registered.
fn kept(spec: &Value, ctx: &CheckCtx, members: usize) -> Result<u64, String> {
    let own = text(spec, "study.id").unwrap_or_default();
    Ok(fam::keep(&ctx.records.unopened()?, own, members))
}

/// E-FAM-005 at `family` of a confirmatory plan in the plan log: the slot it would open leaves
/// fewer slots after it than its members and the slots already reserved need. A stream that
/// gives no level or cannot be read is E-STR-001's; box records that cannot be read fail
/// closed.
fn family_room(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(members) = list(spec, "family.members").map(Vec::len) else {
        return vec![];
    };
    let Ok(Some(a)) = granted(spec, ctx) else {
        return vec![];
    };
    if a.log != LogName::Plan.as_str() || a.level <= 0.0 {
        return vec![];
    }
    let detail = match kept(spec, ctx, members) {
        Ok(keep) if stream::leaves_room(a.slot, keep) => return vec![],
        Ok(keep) => format!(
            "Slot {} {} needed: {members} for this family's members and {} already reserved.",
            a.slot,
            stream::shortfall(a.slot, keep),
            keep - members as u64
        ),
        Err(e) => format!("The box records cannot be read: {e}."),
    };
    (nodes(spec, pat).into_iter())
        .map(|(path, _)| at(&path, detail.clone()))
        .collect()
}

/// E-FAM-006 at `study.id`: `differs_from_lock`.
fn family_lock(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    (nodes(spec, pat).into_iter())
        .filter(|(_, v)| v.is_string())
        .filter_map(|(path, _)| Some(at(&path, differs_from_lock(spec, ctx)?)))
        .collect()
}

/// For a study a registered root's lock lists, the first way its inputs, spec hash and payload
/// hash differ from the lock, and both ways forward; `None` when they match, for any other
/// study, and for a spec without a string `study.id`. Box records that cannot be read fail
/// closed. `check` runs it as E-FAM-006 on confirmatory plans, `register` on every plan.
pub fn differs_from_lock(spec: &Value, ctx: &CheckCtx) -> Option<String> {
    let id = text(spec, "study.id")?;
    match ctx.records.locked_family(id) {
        Err(e) => Some(format!("The box records cannot be read: {e}.")),
        Ok(found) => (found.iter())
            .flat_map(|f| f.lock.members.iter().filter(|m| m.id == id))
            .find_map(|m| unlike(spec, ctx, m))
            .map(|(what, d)| {
                format!(
                    "{d} Restore the locked {what}, or register the changed study under a new id as a non-member, where the freshness rule applies in full."
                )
            }),
    }
}

/// The first way `spec` differs from its lock entry `m`, as what to restore and a sentence:
/// an input's role, path or pin, then the spec hash, then the payload hash.
fn unlike(spec: &Value, ctx: &CheckCtx, m: &fam::Member) -> Option<(&'static str, String)> {
    let listed = list(spec, "inputs").map_or(&[][..], Vec::as_slice);
    for k in 0..listed.len().max(m.inputs.len()) {
        let differs = |d: String| Some(("input", d));
        let (now, locked) = match (listed.get(k), m.inputs.get(k)) {
            (Some(now), Some(locked)) => (now, locked),
            (Some(_), None) => return differs(format!("Its inputs[{k}] is not in the lock.")),
            (None, _) => return differs(format!("The lock holds inputs[{k}], which it lacks.")),
        };
        let role = json!(locked.role);
        let fields = [
            ("role", role.as_str().unwrap_or_default()),
            ("path", &locked.path),
            ("sha256", &locked.sha256),
        ];
        for (field, was) in fields {
            let is = now.get(field).and_then(Value::as_str).unwrap_or_default();
            if is != was {
                let (is, was) = (printable(is), printable(was));
                return differs(format!(
                    "Its inputs[{k}].{field} is {is}; the lock holds {was}."
                ));
            }
        }
    }
    if crate::spec::hash_bytes(&m.spec_hash) != Some(ctx.spec_hash) {
        let hash = hex::encode(ctx.spec_hash);
        let d = format!(
            "Its spec hash is sha256:{hash}; the lock holds {}.",
            printable(&m.spec_hash)
        );
        return Some(("spec", d));
    }
    match ctx.payload_hash() {
        Ok(h) if *h == m.payload => None,
        Ok(h) => Some((
            "payload",
            format!("Its payload hash is {h}; the lock holds {}.", m.payload),
        )),
        Err(e) => Some((
            "payload",
            format!("Its payload folder cannot be read: {e}."),
        )),
    }
}

// ---- design ----

fn label_allowed(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| v.as_str().is_some_and(|l| l != "signal"))
}

fn open_unit(x: f64) -> bool {
    x > 0.0 && x < 1.0
}

/// Replicates of each power simulation.
pub const REPS: u32 = 4000;

/// E-CNF-002, at each hypothesis with a claim that E-CNF-001, E-HYP-003 and E-HYP-004 accept
/// and whose estimates are found: `gate` must find the power the claim needs. An absent power
/// cannot be computed, so it fails closed; a mistyped or out-of-range one, or a units per
/// cluster below 1, is the generic rules', and a stream that gives no level is E-STR-001's.
fn power_met(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let claimed: Vec<(String, &Value)> = nodes(spec, pat)
        .into_iter()
        .filter(|(_, h)| has_claim(h))
        .collect();
    let design = match gate_design(spec, ctx) {
        Err(Absent) => {
            return claimed
                .into_iter()
                .map(|(path, _)| Hit {
                    path,
                    detail: Some("Cannot compute power: design.power is absent.".into()),
                })
                .collect();
        }
        Ok(None) => return vec![],
        Ok(Some(d)) => d,
    };
    let mut out = vec![];
    for (path, h) in claimed {
        let at = |detail: String| Hit {
            path: path.clone(),
            detail: Some(detail),
        };
        match ctx.gates.of(spec, &path, || gate(spec, ctx, h, design)) {
            None => {}
            Some(Gate::Floor(short)) => out.extend(short.into_iter().map(|(group, have, need)| {
                at(format!(
                    "{} has {have} of the {need} clusters the power gate needs.",
                    group_subject(&group)
                ))
            })),
            Some(Gate::Simulated(p, _)) if p.power >= p.target => {}
            Some(Gate::Simulated(p, _)) => out.push(at(p.sentence())),
            Some(Gate::Fault(why)) => out.push(at(format!("Cannot simulate power: {why}."))),
        }
    }
    out
}

/// The simulated power of one confirmatory hypothesis, as `check --json` and `review` show it.
#[derive(Debug, Clone, PartialEq)]
pub struct Power {
    /// The hypothesis id; `<name>` when it is not safe to print.
    pub hypothesis: String,
    pub power: f64,
    /// `design.power`.
    pub target: f64,
    /// The clusters of each group the claim is tested in, in the hypothesis's order: the
    /// stratum as `shown` prints it, `""` for the pooled group.
    pub clusters: Vec<(String, usize)>,
    /// When the power falls short: the smallest common count of clusters per group that
    /// reaches the target, or `None` when [`CAP`] do not. `None` too when the power reaches it.
    pub needed: Option<u32>,
    /// The power is the whole design's, re-size and reserve included; `clusters` counts the
    /// first batch, and `needed` is `None`.
    pub resized: bool,
}

impl Power {
    /// `Simulated power 0.62 with 26 clusters in code and 26 in article`, then what would pass.
    pub fn sentence(&self) -> String {
        let power = cut(self.power);
        let target = decimals(self.target);
        let passes = self.power >= self.target;
        if self.resized {
            let then = if passes { "; the target is " } else { " of " };
            return format!(
                "The whole design, re-size and reserve included, reaches power {power:.2}{then}{target}."
            );
        }
        let groups: Vec<String> = (self.clusters.iter().enumerate())
            .map(|(i, (stratum, n))| {
                let unit = match (i, n) {
                    (0, 1) => " cluster",
                    (0, _) => " clusters",
                    _ => "",
                };
                format!("{n}{unit} in {}", in_group(stratum))
            })
            .collect();
        let groups = and_list(&groups);
        let pooled = matches!(self.clusters.as_slice(), [(stratum, _)] if stratum.is_empty());
        let per = if pooled { "clusters" } else { "per stratum" };
        let then = match (passes, self.needed) {
            (true, _) => format!("the target is {target}"),
            (false, Some(n)) => format!("about {n} {per} reach {target}"),
            (false, None) => format!("{CAP} {per} do not reach {target}"),
        };
        format!("Simulated power {power:.2} with {groups}; {then}.")
    }
}

/// `power` cut to two decimals, so a power just short of the target never prints as the
/// target; the 1e-9 absorbs the rounding of k / REPS.
pub(super) fn cut(power: f64) -> f64 {
    (power * 100.0 + 1e-9).floor() / 100.0
}

/// The fractions of the way from `power_at` to a margin at which a power curve simulates.
pub const CURVE: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

/// The gate's power with the true value of the statistic `fraction` of the way from
/// `power_at` to the margin, at `mean`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurvePoint {
    pub fraction: f64,
    pub mean: f64,
    pub power: f64,
}

/// The gate's power on the way from `power_at` to one margin, at each of [`CURVE`]. It
/// describes the plan; no rule reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub margin: f64,
    pub points: Vec<CurvePoint>,
}

impl Curve {
    /// `toward margin 0: 0.64, 0.41, 0.20, 0.09, 0.03 at 0, 25, 50, 75 and 100%`.
    pub fn line(&self) -> String {
        let powers: Vec<String> = (self.points.iter())
            .map(|p| format!("{:.2}", cut(p.power)))
            .collect();
        let at: Vec<String> = (self.points.iter())
            .map(|p| (p.fraction * 100.0).to_string())
            .collect();
        format!(
            "toward margin {}: {} at {}%",
            self.margin,
            powers.join(", "),
            and_list(&at)
        )
    }
}

/// A hypothesis id as output may print it: one E-FMT-001 accepts and the secret scan passes,
/// else `<name>`.
fn shown_id(id: &str) -> &str {
    let clean = crate::scan::scan_str(id, crate::scan::builtin()).is_empty();
    if clean && has_format("question.hypotheses[*].id", id) {
        id
    } else {
        "<name>"
    }
}

/// A group as a sentence names it after "in": the stratum, or `the pooled group`.
pub(super) fn in_group(stratum: &str) -> &str {
    if stratum.is_empty() {
        "the pooled group"
    } else {
        stratum
    }
}

/// `x` with two decimals when they show it exactly, else in full: 0.8 is `0.80`, 0.999 `0.999`.
pub(super) fn decimals(x: f64) -> String {
    let two = format!("{x:.2}");
    if two.parse::<f64>() == Ok(x) {
        two
    } else {
        x.to_string()
    }
}

/// The simulated power of each confirmatory hypothesis the gate simulates, in order.
pub fn power(spec: &Value, ctx: &CheckCtx) -> Vec<Power> {
    (simulated(spec, ctx).into_iter())
        .map(|(_, p, _)| p)
        .collect()
}

/// The power of each confirmatory hypothesis the gate simulates, in order, with its power
/// curves, one per margin, and its consequence. A curve whose plan the simulation refuses at
/// some point is left out.
pub fn powers(spec: &Value, ctx: &CheckCtx) -> Vec<(Power, Vec<Curve>, Consequence)> {
    (simulated(spec, ctx).into_iter())
        .map(|(h, p, s)| (p, s.curves(), consequence::of(spec, h.1, ctx, &s)))
        .collect()
}

/// What the gate predicts for each confirmatory hypothesis it simulates, in order: what
/// `register` records of a confirmatory plan.
pub fn predictions(spec: &Value, ctx: &CheckCtx) -> Vec<GatePrediction> {
    (simulated(spec, ctx).into_iter())
        .map(|((hypothesis, _), p, s)| {
            let (bounds, level) = s.shape();
            GatePrediction {
                hypothesis,
                id: p.hypothesis,
                power: p.power,
                target: p.target,
                level,
                reps: REPS,
                alpha_share: s.share,
                power_at: s.at,
                margins: bounds.iter().map(|b| b.margin).collect(),
                resized: p.resized,
                needed: p.needed,
                curve: s.curves(),
                groups: s.groups,
            }
        })
        .collect()
}

/// Each confirmatory hypothesis the gate simulates, in order, at its path, with its power and
/// inputs.
fn simulated<'a>(spec: &'a Value, ctx: &CheckCtx) -> Vec<((String, &'a Value), Power, Simulation)> {
    let Ok(Some(design)) = gate_design(spec, ctx) else {
        return vec![];
    };
    if !confirmatory(spec) {
        return vec![];
    }
    nodes(spec, "question.hypotheses[*]")
        .into_iter()
        .filter(|(_, h)| has_claim(h))
        .filter_map(
            |(path, h)| match ctx.gates.of(spec, &path, || gate(spec, ctx, h, design))? {
                Gate::Simulated(p, s) => Some(((path, h), p, *s)),
                _ => None,
            },
        )
        .collect()
}

/// `design.power` is absent.
struct Absent;

/// The level the stream of the plan's log gives it, `design.power` and
/// `design.units_per_cluster`, when the gate can compute with them. `Ok(None)`: one is
/// mistyped or out of range, which the generic rules report, or the stream gives no level or
/// cannot be read, which E-STR-001 reports from the same read.
fn gate_design(spec: &Value, ctx: &CheckCtx) -> Result<Option<(f64, f64, u64)>, Absent> {
    let power = val(spec, "design.power").ok_or(Absent)?.as_f64();
    let per = val(spec, "design.units_per_cluster").and_then(Value::as_u64);
    let level = (granted(spec, ctx).ok().flatten())
        .map(|a| a.level)
        .filter(|l| *l > 0.0);
    Ok(match (level, power, per) {
        (Some(level), Some(power), Some(per)) if per >= 1 && open_unit(power) => {
            Some((level, power, per))
        }
        _ => None,
    })
}

/// The log a plan registers into, by `study.test_log`; `None` when that is not a bool.
fn stream_log(spec: &Value) -> Option<&'static str> {
    let test_log = val(spec, "study.test_log")?.as_bool()?;
    Some(LogName::of(test_log).as_str())
}

/// The slot and level the stream of a confirmatory plan's log would give it now. `Ok(None)`
/// for an exploratory plan or a `study.test_log` that is not a bool; `Err` when the stream
/// cannot be read or trusted.
pub fn granted(spec: &Value, ctx: &CheckCtx) -> Result<Option<Alpha>, String> {
    let Some(log) = stream_log(spec).filter(|_| confirmatory(spec)) else {
        return Ok(None);
    };
    let next = ctx.records.stream_next(log)?;
    Ok(Some(Alpha {
        log: log.into(),
        slot: next.slot,
        level: next.level,
    }))
}

/// E-STR-001 at `study.mode` of a confirmatory plan: the stream of its log gives level 0 (a
/// slot beyond the plan stream's last), or cannot be read or trusted, or a plan slot leaves
/// fewer slots after it than family members not yet registered need, the plan's own slot
/// apart when it is one of them. Box records that cannot be read fail closed.
fn stream_level(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let detail = match granted(spec, ctx) {
        Ok(None) => return vec![],
        Ok(Some(a)) if a.level > 0.0 && a.log != LogName::Plan.as_str() => return vec![],
        Ok(Some(a)) if a.level > 0.0 => match kept(spec, ctx, 0) {
            Ok(keep) if stream::leaves_room(a.slot, keep) => return vec![],
            Ok(keep) => format!(
                "Slot {} {} reserved for family members not yet registered.",
                a.slot,
                stream::shortfall(a.slot, keep)
            ),
            Err(e) => format!("The box records cannot be read: {e}."),
        },
        Ok(Some(a)) => format!(
            "Slot {} is beyond the {} slots of the {} stream.",
            a.slot,
            stream::M,
            a.log
        ),
        Err(e) => format!(
            "The {} stream cannot be read: {e}.",
            stream_log(spec).unwrap_or_default()
        ),
    };
    nodes(spec, pat)
        .into_iter()
        .map(|(path, _)| Hit {
            path,
            detail: Some(detail.clone()),
        })
        .collect()
}

/// What the power gate finds for one hypothesis.
#[derive(Clone)]
enum Gate {
    /// The z floor fails in these groups: (stratum, clusters, clusters a z-test needs).
    Floor(Vec<(String, u64, u64)>),
    Simulated(Power, Box<Simulation>),
    /// The simulation refused its plan; the text says why.
    Fault(String),
}

/// The plan the gate simulated, with or without a re-size; a re-size with its tables, which
/// serve the plan at every truth.
#[derive(Clone)]
enum Model {
    Fixed(Plan),
    Staged(Staged, Tables),
}

/// What the gate simulated with: the plan, whose level is the stream's x `alpha_share`, the
/// seed of its replicates, `alpha_share`, `power_at`, `design.power`, the groups as the plan
/// holds them, and what they borrowed, in the same order.
#[derive(Clone)]
pub(super) struct Simulation {
    model: Model,
    seed: [u8; 32],
    pub(super) share: f64,
    pub(super) at: f64,
    pub(super) target: f64,
    pub(super) groups: Vec<PredictedGroup>,
    pub(super) loan: Rc<Loan>,
}

impl Simulation {
    pub(super) fn stat(&self) -> Statistic {
        match &self.model {
            Model::Fixed(plan) => plan.stat,
            Model::Staged(plan, _) => plan.stat,
        }
    }

    /// The bounds the claim is tested at, and the level of each test.
    pub(super) fn shape(&self) -> (&[Bound], f64) {
        match &self.model {
            Model::Fixed(plan) => (&plan.bounds, plan.level),
            Model::Staged(plan, _) => (&plan.bounds, plan.level),
        }
    }

    /// The chance that the plan, cut to the groups `units` names, passes with the units of
    /// each about the mean given. It runs on the gate's own seed, so the plan uncut draws the
    /// same replicates at each truth. Only the units' mean moves: a re-size still sizes at
    /// `power_at`, a group keeps its target, and no count of clusters changes.
    pub(super) fn chance(&self, units: &[(usize, f64)]) -> Result<f64, Error> {
        match &self.model {
            Model::Fixed(plan) => {
                let strata = (units.iter())
                    .map(|&(i, unit_mean)| Stratum {
                        unit_mean,
                        ..plan.strata[i].clone()
                    })
                    .collect();
                let plan = Plan {
                    strata,
                    ..plan.clone()
                };
                simulate(&plan, REPS, &mut Rng::from_seed(self.seed))
            }
            Model::Staged(plan, tables) => {
                let strata = (units.iter())
                    .map(|&(i, unit_mean)| StagedStratum {
                        unit_mean,
                        ..plan.strata[i].clone()
                    })
                    .collect();
                let plan = Staged {
                    strata,
                    ..plan.clone()
                };
                let keep: Vec<usize> = units.iter().map(|&(i, _)| i).collect();
                staged_on(&plan, &tables.only(&keep), REPS, self.seed)
            }
        }
    }

    /// The mean of the units of group `i` that puts the statistic at `at`.
    pub(super) fn units_at(&self, i: usize, at: f64) -> (usize, f64) {
        (i, unit_mean(self.stat(), at, self.groups[i].sd))
    }

    /// The power with the true value of the statistic at `mean` in place of `power_at`.
    fn power_at(&self, mean: f64) -> Result<f64, Error> {
        let all: Vec<_> = (0..self.groups.len())
            .map(|i| self.units_at(i, mean))
            .collect();
        self.chance(&all)
    }

    /// The power each group needs on its own for `design.power` in all of them.
    pub(super) fn target_each(&self) -> f64 {
        self.target.powf(1.0 / self.groups.len() as f64)
    }

    /// The clusters group `i` needs at `power_at` for `target_each`, when its cluster
    /// observations have sd `s` and the test reads them by `stat`, a mean. Its confirmation
    /// clusters repeat in order up to the count; `None` when [`CAP`] do not reach it.
    pub(super) fn size(
        &self,
        i: usize,
        s: f64,
        stat: Statistic,
        seed: [u8; 32],
    ) -> Result<Option<u32>, Error> {
        let (bounds, level) = self.shape();
        let plan = Plan {
            stat,
            bounds: bounds.to_vec(),
            strata: vec![],
            level,
        };
        let sizes = &self.groups[i].clusters;
        resize_count(
            &plan,
            sizes,
            s,
            self.at,
            self.target_each(),
            REPS,
            seed,
            CAP,
        )
    }

    /// One [`Curve`] per margin, in the order of the claim's bounds.
    fn curves(&self) -> Vec<Curve> {
        (self.shape().0.iter())
            .filter_map(|b| {
                let points = (CURVE.iter())
                    .map(|&fraction| {
                        let mean = (1.0 - fraction) * self.at + fraction * b.margin;
                        let power = self.power_at(mean)?;
                        Ok(CurvePoint {
                            fraction,
                            mean,
                            power,
                        })
                    })
                    .collect::<Result<_, Error>>()
                    .ok()?;
                Some(Curve {
                    margin: b.margin,
                    points,
                })
            })
            .collect()
    }
}

/// Why the simulation refused its plan, as a diagnostic prints it.
pub(super) fn fault(e: Error) -> String {
    match e {
        Error::Parameter("work") => {
            format!(
                "it would draw more than {} million values",
                WORK / 1_000_000
            )
        }
        e => e.to_string(),
    }
}

/// The mean of the units that puts the statistic at `at`: `at` for a mean claim, `at` - sd
/// z(q) for a quantile claim, which puts the units' q-quantile at `at`.
fn unit_mean(stat: Statistic, at: f64, sd: f64) -> f64 {
    match stat {
        Statistic::Mean { .. } => at,
        Statistic::Quantile(q) => at - sd * z(q),
    }
}

/// The gate's findings by hypothesis path, for the one spec they came from. A finding is
/// computed once per spec and path; another spec starts the memo afresh.
#[derive(Default)]
pub struct Gates(RefCell<(Value, BTreeMap<String, Option<Gate>>)>);

impl Gates {
    /// The finding at `path` of `spec`, from `find` the first time it is asked for.
    fn of(&self, spec: &Value, path: &str, find: impl FnOnce() -> Option<Gate>) -> Option<Gate> {
        let found = {
            let mut memo = self.0.borrow_mut();
            if memo.0 != *spec {
                *memo = (spec.clone(), BTreeMap::new());
            }
            memo.1.get(path).cloned()
        };
        found.unwrap_or_else(|| {
            let g = find();
            self.0.borrow_mut().1.insert(path.into(), g.clone());
            g
        })
    }
}

/// The power gate of hypothesis `h`. It simulates the test the box runs (`evidence::claim`) at
/// the stream's level x `alpha_share`. In each group the claim is tested in, units have the
/// sd and icc of the group's estimate around a mean at `power_at` (a mean claim), or at
/// `power_at` - sd z(q), which puts the units' q-quantile at `power_at` (a quantile claim), over
/// the group's own clusters. The seed is `power/<id>` under the spec hash. A mean claim first
/// meets the one-sided z count for every bound: the box estimates the statistic as the
/// unweighted mean of the cluster means, so a cluster mean has sd `sd x sqrt(icc + (1 - icc) /
/// m)` on average, m the harmonic mean of the units the group's clusters give. A shortfall
/// there fails without simulating.
///
/// A study that re-sizes (`design.resize`) is simulated whole instead
/// (`evidence::power::staged`): a group's first batch is its confirmation clusters, its reserve
/// its reserve clusters in the order the re-size appends them, the units lie about `power_at`,
/// and the re-size sizes each of k groups at `power_at` for `design.power`^(1/k). It meets no z
/// floor, which assumes a fixed count of clusters.
///
/// `None` when a rule before it reports the hypothesis, a group has no cluster (E-HYP-002) or
/// a re-sized group no reserve cluster (E-RSV-002, E-RSV-004), or the re-size is mistyped or
/// names an unknown rule (the type rule's) or is on a quantile claim (E-RSV-005's).
fn gate(spec: &Value, ctx: &CheckCtx, h: &Value, design: (f64, f64, u64)) -> Option<Gate> {
    let (stream_level, target, per) = design;
    let sized = sizing(h)?;
    let resized = match val(spec, "design.resize") {
        None => false,
        Some(r)
            if r.get("rule").and_then(Value::as_str) == Some("blinded-once")
                && matches!(sized.stat, Statistic::Mean { .. }) =>
        {
            true
        }
        Some(_) => return None,
    };
    let loan = Rc::new(loan(spec, h, ctx)?.ok()?);
    let level = stream_level * sized.share;
    let confirmation = clusters_of(spec, ctx, "confirmation", per);
    let groups: Vec<(&StratumInput, Vec<u32>)> = (loan.groups.iter())
        .map(|g| (&g.input, units_in(&confirmation, &g.input.stratum)))
        .collect();
    if !resized && matches!(sized.stat, Statistic::Mean { .. }) {
        let short: Vec<(String, u64, u64)> = (groups.iter())
            .filter(|(_, sizes)| !sizes.is_empty())
            .filter_map(|(g, sizes)| {
                let have = sizes.len() as u64;
                let sd = mean_sd(g.sd, g.icc, sizes);
                let need = (sized.bounds.iter())
                    .map(|b| required_clusters(level, target, sd, (b.margin - sized.at).abs()))
                    .max()
                    .unwrap_or(0);
                (have < need).then(|| (g.stratum.clone(), have, need))
            })
            .collect();
        if !short.is_empty() {
            return Some(Gate::Floor(short));
        }
    }
    if groups.iter().any(|(_, sizes)| sizes.is_empty()) {
        return None;
    }
    let id = h.get("id").and_then(Value::as_str).unwrap_or_default();
    let seed = seed(&ctx.spec_hash, &format!("power/{id}"));
    let reserve = if resized {
        clusters_of(spec, ctx, "reserve", per)
    } else {
        vec![]
    };
    let predicted: Vec<PredictedGroup> = (groups.iter())
        .map(|(g, first)| PredictedGroup {
            stratum: g.stratum.clone(),
            sd: g.sd,
            icc: g.icc,
            from_pooled: g.pooled,
            clusters: first.clone(),
            reserve: units_in(&reserve, &g.stratum),
        })
        .collect();
    let found = if resized {
        let strata: Vec<StagedStratum> = (groups.iter())
            .map(|(g, first)| StagedStratum {
                first: first.clone(),
                reserve: units_in(&reserve, &g.stratum),
                sd: g.sd,
                icc: g.icc,
                unit_mean: unit_mean(sized.stat, sized.at, g.sd),
                size_at: sized.at,
            })
            .collect();
        if strata.iter().any(|s| s.reserve.is_empty()) {
            return None;
        }
        let plan = Staged {
            stat: sized.stat,
            bounds: sized.bounds,
            target_each: target.powf(1.0 / strata.len() as f64),
            strata,
            level,
        };
        tables(&plan, REPS, seed).and_then(|t| {
            let power = staged_on(&plan, &t, REPS, seed)?;
            Ok((power, None, Model::Staged(plan, t)))
        })
    } else {
        let strata = (groups.iter())
            .map(|(g, sizes)| Stratum {
                sizes: sizes.clone(),
                sd: g.sd,
                icc: g.icc,
                unit_mean: unit_mean(sized.stat, sized.at, g.sd),
            })
            .collect();
        let plan = Plan {
            stat: sized.stat,
            bounds: sized.bounds,
            strata,
            level,
        };
        simulate(&plan, REPS, &mut Rng::from_seed(seed)).and_then(|power| {
            let needed = if power < target {
                clusters_needed(&plan, target, REPS, seed, CAP)?
            } else {
                None
            };
            Ok((power, needed, Model::Fixed(plan)))
        })
    };
    Some(match found {
        Err(e) => Gate::Fault(fault(e)),
        Ok((power, needed, model)) => Gate::Simulated(
            Power {
                hypothesis: shown_id(id).to_string(),
                power,
                target,
                clusters: (groups.iter())
                    .map(|(g, sizes)| {
                        let pooled = g.stratum.is_empty();
                        let name = if pooled { "" } else { shown(&g.stratum) };
                        (name.to_string(), sizes.len())
                    })
                    .collect(),
                needed,
                resized,
            },
            Box::new(Simulation {
                model,
                seed,
                share: sized.share,
                at: sized.at,
                target,
                groups: predicted,
                loan: loan.clone(),
            }),
        ),
    })
}

/// What the power gate sizes a hypothesis at.
struct Sizing {
    stat: Statistic,
    bounds: Vec<Bound>,
    at: f64,
    share: f64,
}

/// `None` unless the claim and statistic are well formed with every margin inside the mean
/// range (E-HYP-003), `power_at` passes E-CNF-001 and `alpha_share` passes E-HYP-004.
fn sizing(h: &Value) -> Option<Sizing> {
    let claim = claim_of(h)?;
    let stat = statistic_of(h)?;
    let bounds = claim.bounds();
    let margins: Vec<f64> = bounds.iter().map(|b| b.margin).collect();
    if !inside_range(h, &margins) {
        return None;
    }
    let at = h
        .get("power_at")?
        .as_f64()
        .filter(|p| sized_at(h, &claim, *p))?;
    let share = h
        .get("alpha_share")?
        .as_f64()
        .filter(|x| share_in_range(*x))?;
    Some(Sizing {
        stat,
        bounds,
        at,
        share,
    })
}

/// The statistic of a hypothesis, when it is well formed.
fn statistic_of(h: &Value) -> Option<Statistic> {
    let statistic = h.get("statistic")?;
    mean_range(statistic)?.ok()?;
    let parsed: StatisticSpec = serde_json::from_value(statistic.clone()).ok()?;
    Some(parsed.to_evidence())
}

/// Every margin lies strictly inside the statistic's mean range, when it has one.
fn inside_range(h: &Value, margins: &[f64]) -> bool {
    match h.get("statistic").and_then(mean_range) {
        Some(Ok(Some((lo, hi)))) => margins.iter().all(|&m| lo < m && m < hi),
        _ => true,
    }
}

/// Each cluster of input role `of`, as its stratum and the units it gives: its declared units,
/// at most `per`. As in `analysis::distinct_clusters`, an input that holds the same data as an
/// earlier input of the role, in any stratum, is no cluster; an input whose data cannot be
/// read counts on its own. An input with no units is not counted: E-UNT-001 reports it.
/// Confirmation clusters come in spec order; reserve clusters in the order the schedule runs
/// them: by stratum, then pin, then path.
pub(super) fn clusters_of<'a>(
    spec: &'a Value,
    ctx: &CheckCtx,
    of: &str,
    per: u64,
) -> Vec<(&'a str, u32)> {
    let mut seen = Seen::default();
    let mut clusters = vec![];
    for (_, input) in nodes(spec, "inputs[*]") {
        if role(input) != Some(of) {
            continue;
        }
        let Some(units) = input
            .get("units")
            .and_then(Value::as_u64)
            .filter(|u| *u >= 1)
        else {
            continue;
        };
        if input_hashes(ctx, input).is_some_and(|h| !seen.insert(&h)) {
            continue;
        }
        let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default();
        let order = (of == "reserve").then(|| (field("sha256"), field("path")));
        let units = u32::try_from(units.min(per)).unwrap_or(u32::MAX);
        clusters.push((field("stratum"), order, units));
    }
    clusters.sort_by_key(|&(stratum, order, _)| order.map(|o| (stratum, o)));
    (clusters.into_iter())
        .map(|(stratum, _, units)| (stratum, units))
        .collect()
}

/// `design.units_per_cluster`; 1 when it is unusable.
pub(super) fn planned_units(spec: &Value) -> u64 {
    (val(spec, "design.units_per_cluster").and_then(Value::as_u64))
        .filter(|m| *m >= 1)
        .unwrap_or(1)
}

/// The units of each of `clusters` (`clusters_of`) in `stratum`; every one for the pooled
/// group `""`.
fn units_in(clusters: &[(&str, u32)], stratum: &str) -> Vec<u32> {
    (clusters.iter())
        .filter(|(s, _)| stratum.is_empty() || *s == stratum)
        .map(|&(_, units)| units)
        .collect()
}

/// The claim of a hypothesis, when it is well formed.
fn claim_of(h: &Value) -> Option<Claim> {
    let claim = h.get("claim")?;
    margins(claim)?.ok()?;
    serde_json::from_value(claim.clone()).ok()
}

/// `p` lies strictly on the claimed side of every bound, and inside the statistic's range of
/// a cluster mean when it has one.
fn sized_at(h: &Value, claim: &Claim, p: f64) -> bool {
    let side = claim.bounds().iter().all(|b| match b.tail {
        Tail::Lower => p < b.margin,
        Tail::Upper => p > b.margin,
        Tail::Both => false,
    });
    let inside = match h.get("statistic").and_then(mean_range) {
        Some(Ok(Some((lo, hi)))) => (lo..=hi).contains(&p),
        _ => true,
    };
    side && inside
}

/// E-CNF-001, at `<h>.power_at` of a hypothesis with a well-formed claim: absent, or not
/// where `sized_at` puts it. A mistyped value is the type rule's.
fn power_at_side(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    children(spec, pat)
        .into_iter()
        .filter(|(_, h, v)| {
            claim_of(h).is_some_and(|claim| match v {
                None => true,
                Some(v) => v.as_f64().is_some_and(|p| !sized_at(h, &claim, p)),
            })
        })
        .map(|(p, _, _)| hit(p))
        .collect()
}

// ---- values from earlier studies ----

/// What a confirmatory hypothesis takes from the study its `estimates` names.
#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    /// The study has not finished; the text says which way.
    Pending(String),
    /// No usable estimate; the text says why.
    Missing(String),
    /// One per group the hypothesis is tested in.
    Found(Vec<StratumInput>),
}

/// The sd and icc the power gate uses in one group: for a mean claim the pair of the contrast,
/// among those the hypothesis stands for, whose cluster mean has the largest sd (`mean_sd`)
/// over the group's clusters, for a quantile claim the largest of each, and the hashes of
/// every estimate record consulted. A negative
/// icc, which an analysis of variance can give, counts as 0, the larger and so safer value.
#[derive(Debug, Clone, PartialEq)]
pub struct StratumInput {
    /// `""` for the pooled group.
    pub stratum: String,
    pub sd: f64,
    pub icc: f64,
    /// The sd and icc come from the pooled estimate, because the stratum's own has no usable icc
    /// or the study has none for the stratum.
    pub pooled: bool,
    pub records: Vec<String>,
}

/// The sd and icc of hypothesis `h` (its index in `question.hypotheses`), from the study its
/// `estimates` names. That study must have finished. For each stratum the hypothesis lists
/// (the pooled group `""` when none) and each contrast it stands for (with `selected`, each
/// candidate of this plan's selection stage, with its params), the estimate with that
/// contrast's key and the stratum, else the pooled one. An estimate without an icc, or with
/// no variance above 0, is skipped. Several such estimates must agree. For a `mean = [lo, hi]`
/// statistic the pair is fitted again from the study's unit values in that group, each
/// clipped to [lo, hi] (`analysis::Source`), unless every one lies inside it; a stored plan or
/// record that cannot be read, or rows that do not give the clusters and units the estimate
/// counts or, when the clip moves a value, its variance and icc, make it missing. Over the
/// candidates of a mean claim, the one pair whose cluster mean has the largest sd at the units
/// the group's confirmation clusters give (`design.units_per_cluster` when it has none, 1
/// when that is unusable); ties keep the first. A quantile claim takes the largest sd and the
/// largest icc.
pub fn estimate_inputs(spec: &Value, h: usize, ctx: &CheckCtx) -> Lookup {
    estimates_of(spec, &spec["question"]["hypotheses"][h], ctx)
        .unwrap_or_else(|| Lookup::Missing("The hypothesis is not well formed.".into()))
}

/// What a plan takes from the study it names.
#[derive(Debug, Clone, PartialEq)]
pub enum Taken<T> {
    /// The study has not finished; the text says which way.
    Pending(String),
    /// The study cannot give it; the text says why.
    Refused(String),
    Found(T),
}

/// The condition a study selected, and the hash of the `selection` record it comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub selected: String,
    pub record: String,
}

/// The records of a finished study: all of them, and its results, which follow its analysis
/// record.
pub(super) struct Finished {
    all: Vec<Record>,
    pub(super) results: Vec<Record>,
}

/// The records of study `from` once it has finished.
pub(super) fn finished(ctx: &CheckCtx, from: &str) -> Taken<Finished> {
    let read = ctx.records.study(from).and_then(|all| {
        let state = StudyState::of(all.clone(), |log, slot| {
            ctx.records.stream_closed(log, from, slot)
        })?;
        Ok((all.unwrap_or_default(), state))
    });
    match read {
        Err(e) => Taken::Refused(format!(
            "The box cannot read the records of study {from}: {e}."
        )),
        Ok((_, StudyState::NotRegistered)) => Taken::Pending(waits(from, "not registered")),
        Ok((_, StudyState::NotFinished)) => Taken::Pending(waits(from, "not finished")),
        Ok((all, StudyState::Finished(results))) => Taken::Found(Finished { all, results }),
    }
}

/// The condition that study `from` selected, from its `selection` record. The study must have
/// finished.
pub fn selected_by(ctx: &CheckCtx, from: &str) -> Taken<Picked> {
    let study = match finished(ctx, from) {
        Taken::Found(study) => study,
        Taken::Pending(why) => return Taken::Pending(why),
        Taken::Refused(why) => return Taken::Refused(why),
    };
    let found = study.all.iter().find_map(|r| {
        let s = Selection::of(r)?;
        Some((s.selected, records::hash(r)))
    });
    match found {
        Some((selected, record)) => Taken::Found(Picked { selected, record }),
        None => Taken::Refused(format!("Study {from} recorded no selection.")),
    }
}

/// The original a replication repeats, once it is done: the hashes of its `done` record and of
/// its verdict record for the hypothesis.
#[derive(Debug, Clone, PartialEq)]
pub struct Original {
    pub done: String,
    pub verdict: String,
}

/// The original `r` names, for a plan in the test log when `test_log`. Pending while it is not
/// registered here or its log holds no `done` record. Refused when that record is not the one
/// `r` pins, when the original is in the test log and the plan is not, or when its first
/// verdict for the hypothesis is not `pass` on a `test`.
pub fn replicated(ctx: &CheckCtx, r: &Replicates, test_log: bool) -> Taken<Original> {
    let e = match ended(ctx, r) {
        Ok(found) => found,
        Err(taken) => return taken,
    };
    if e.done != r.done {
        return Taken::Refused(other_done(r, &e.done));
    }
    let done = e.done.clone();
    match backs(r, e, test_log) {
        Ok(verdict) => Taken::Found(Original { done, verdict }),
        Err(why) => Taken::Refused(why),
    }
}

/// An original whose log holds `done`: the hash of that record, whether its register record
/// names the test log, and its first verdict record for the hypothesis, with that record's hash.
struct Ended {
    done: String,
    test_log: bool,
    verdict: Option<(String, Verdict)>,
}

/// The original of `r` once its log holds `done`. `Err` is pending, or refused when the log
/// cannot be read.
fn ended(ctx: &CheckCtx, r: &Replicates) -> Result<Ended, Taken<Original>> {
    let id = r.study.as_str();
    let all = match ctx.records.study(id) {
        Err(e) => {
            let why = format!("The box cannot read the records of study {id}: {e}.");
            return Err(Taken::Refused(why));
        }
        Ok(None) => return Err(Taken::Pending(waits(id, "not registered"))),
        Ok(Some(all)) => all,
    };
    let done =
        crate::derived::first_done(&all).ok_or_else(|| Taken::Pending(waits(id, "not done")))?;
    let verdict = all.iter().find_map(|x| {
        let v = Verdict::of(x).filter(|v| v.hypothesis == r.hypothesis)?;
        Some((records::hash(x), v))
    });
    let log = all
        .iter()
        .find_map(crate::derived::Register::of)
        .map(|g| g.log);
    Ok(Ended {
        done: records::hash(done),
        test_log: log.as_deref() == Some(LogName::Test.as_str()),
        verdict,
    })
}

fn other_done(r: &Replicates, done: &str) -> String {
    format!("The done record of study {} has hash {done}.", r.study)
}

/// The hash of the verdict record of the original `e` when it can back a plan in the test log
/// (`test_log`) or not; else why not. A test-log original backs only a test-log plan.
fn backs(r: &Replicates, e: Ended, test_log: bool) -> Result<String, String> {
    if e.test_log && !test_log {
        return Err(format!(
            "Study {} is registered in the test log, which never counts, and this study is not.",
            r.study
        ));
    }
    passed(r, e.verdict)
}

/// The hash of the original's verdict record `v` for the hypothesis of `r` when it is `pass`
/// on a `test`; else why not.
fn passed(r: &Replicates, v: Option<(String, Verdict)>) -> Result<String, String> {
    let (s, h) = (&r.study, &r.hypothesis);
    match v {
        None => Err(format!("Study {s} holds no verdict for {h}.")),
        Some((hash, v)) if v.verdict == "pass" && v.basis == "test" => Ok(hash),
        Some((_, v)) => Err(format!(
            "Study {s}'s verdict for {h} is {}, on basis {}.",
            printable(&v.verdict),
            printable(&v.basis)
        )),
    }
}

/// The plan's `study.replicates`; `None` when it has none, or one that a generic rule or
/// E-REF-002 reports. Its ids have their formats, so a diagnostic may print them.
fn link(spec: &Value) -> Option<Replicates> {
    let r: Replicates = serde_json::from_value(val(spec, REPLICATES)?.clone()).ok()?;
    let formed = is_study_id(&r.study) && has_format("study.replicates.hypothesis", &r.hypothesis);
    (formed && Some(r.study.as_str()) != text(spec, "study.id")).then_some(r)
}

/// The plan registers into the test log.
pub fn in_test_log(spec: &Value) -> bool {
    val(spec, "study.test_log") == Some(&Value::Bool(true))
}

/// E-RPL-001, at `study.replicates`: the original is done, and its `done` record is not the
/// one the plan pins.
fn replicates_done(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(r) = link(spec) else { return vec![] };
    match ended(ctx, &r) {
        Ok(e) if e.done != r.done => vec![at(pat, other_done(&r, &e.done))],
        _ => vec![],
    }
}

/// E-RPL-002, at `study.replicates`: the original is done, and its verdict for the hypothesis
/// is not `pass` on a `test`; or its log cannot be read.
fn replicates_passed(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(r) = link(spec) else { return vec![] };
    let why = match ended(ctx, &r) {
        Ok(e) => backs(&r, e, in_test_log(spec)).err(),
        Err(Taken::Refused(why)) => Some(why),
        Err(_) => None,
    };
    why.map(|why| at(pat, why)).into_iter().collect()
}

/// E-RPL-003, at `study.replicates`: this study is not confirmatory, or has no hypothesis of
/// the original's hypothesis id with a claim. It reads no record.
fn replicates_confirmatory(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(r) = link(spec) else { return vec![] };
    let claimed = (nodes(spec, "question.hypotheses[*]").into_iter())
        .any(|(_, h)| h.get("id").and_then(Value::as_str) == Some(&r.hypothesis) && has_claim(h));
    let why = if !confirmatory(spec) {
        "This study is exploratory.".to_string()
    } else if !claimed {
        format!(
            "This study has no hypothesis {} with a claim.",
            r.hypothesis
        )
    } else {
        return vec![];
    };
    vec![at(pat, why)]
}

/// A contrast a hypothesis stands for: the candidate it takes as the pick, and its key hash.
struct Concrete<'a> {
    pick: Option<&'a str>,
    key: String,
}

/// What one contrast borrowed in one group: the clusters and units of the estimate, and its
/// mean, variance and icc, or those of its refit where the clip moved a value. An icc below 0
/// counts as 0.
pub(super) struct Lent {
    /// The candidate the contrast takes as the pick.
    pub(super) pick: Option<String>,
    /// The estimate is the pooled one, for a group that is a stratum.
    pub(super) pooled: bool,
    pub(super) mean: f64,
    pub(super) var: f64,
    pub(super) icc: f64,
    pub(super) clusters: u64,
    pub(super) units: u64,
    /// The unit values before the clip; empty for a quantile claim, which reads none.
    pub(super) values: Vec<f64>,
}

/// One group: the pair the gate sizes with, what each contrast lent, in the order of the
/// contrasts, and the places in `lent` that the sd and the icc came from.
pub(super) struct LentGroup {
    pub(super) input: StratumInput,
    pub(super) lent: Vec<Lent>,
    pub(super) sd_from: usize,
    pub(super) icc_from: usize,
}

/// What a hypothesis borrows from study `from`. `source` is there for a mean claim.
pub(super) struct Loan {
    pub(super) from: String,
    pub(super) groups: Vec<LentGroup>,
    pub(super) source: Option<Source>,
}

/// `estimate_inputs`, with `None` when a generic, shape or stage rule reports the hypothesis or
/// its reference, or a param reference leaves the contrast's key unknown, so the rules that read
/// estimates skip it. A study that has not finished is pending whatever the key.
fn estimates_of(spec: &Value, hyp: &Value, ctx: &CheckCtx) -> Option<Lookup> {
    Some(match loan(spec, hyp, ctx)? {
        Ok(loan) => Lookup::Found(loan.groups.into_iter().map(|g| g.input).collect()),
        Err(why) => why,
    })
}

/// `estimates_of` with all that each contrast lent. `Err` is never `Found`.
fn loan(spec: &Value, hyp: &Value, ctx: &CheckCtx) -> Option<Result<Loan, Lookup>> {
    let missing = |why: String| Some(Err(Lookup::Missing(why)));
    let Some(reference) = hyp.get("estimates") else {
        return missing("The hypothesis names no study.".into());
    };
    let from = study_ref(spec, reference)?;
    let statistic = hyp.get("statistic").and_then(mean_range);
    let study = match finished(ctx, from) {
        Taken::Refused(why) => return missing(why),
        Taken::Pending(why) => return Some(Err(Lookup::Pending(why))),
        Taken::Found(study) => study,
    };
    let contrasts = contrasts(spec, hyp, ctx)?;
    let groups = groups_of(hyp)?;
    let unreadable = |why: String| {
        missing(format!(
            "The box cannot read the unit values of study {from} again: {why}."
        ))
    };
    let source = match statistic {
        Some(Err(())) => return None,
        None | Some(Ok(None)) => None,
        Some(Ok(Some(clip))) => {
            let read = (ctx.records.spec(from))
                .and_then(|text| text.ok_or_else(|| "it holds no plan of the study".into()))
                .and_then(|text| Source::read(&text, &study.all, None));
            match read {
                Ok(source) => Some((source, clip)),
                Err(why) => return unreadable(why),
            }
        }
    };
    let estimates: Vec<(String, Estimate)> = (study.results.iter())
        .filter_map(|r| Some((records::hash(r), Estimate::of(r)?)))
        .collect();
    let per = planned_units(spec);
    let confirmation = clusters_of(spec, ctx, "confirmation", per);
    let quantile = matches!(statistic, Some(Ok(None)));
    let mut out = Vec::new();
    for stratum in groups {
        let mut sizes = units_in(&confirmation, stratum);
        if sizes.is_empty() {
            sizes.push(u32::try_from(per).unwrap_or(u32::MAX));
        }
        let spread = |(sd, icc): (f64, f64)| mean_sd(sd, icc, &sizes);
        let mut input = StratumInput {
            stratum: stratum.into(),
            sd: 0.0,
            icc: 0.0,
            pooled: false,
            records: vec![],
        };
        let (mut lent, mut sd_from, mut icc_from) = (vec![], 0, 0);
        for c in &contrasts {
            let pick = c
                .pick
                .map(|p| format!(" with {} as the pick", shown(p)))
                .unwrap_or_default();
            let matching = |group: &str| -> Vec<&(String, Estimate)> {
                (estimates.iter())
                    .filter(|(_, e)| e.key_hash == c.key && e.stratum == group)
                    .collect()
            };
            // The first group with an estimate that has an icc and a variance above 0.
            let found = [stratum, ""].into_iter().find_map(|group| {
                let usable: Vec<_> = (matching(group).into_iter())
                    .filter(|(_, e)| usable(e.var, e.icc).is_some())
                    .collect();
                (!usable.is_empty()).then_some((group, usable))
            });
            let Some((group, all)) = found else {
                if let Some(group) = [stratum, ""].into_iter().find(|g| !matching(g).is_empty()) {
                    return missing(format!(
                        "Study {from}'s estimate of this contrast{pick} in {} has no icc, or no variance above 0.",
                        group_name(group)
                    ));
                }
                return missing(format!(
                    "Study {from} has no estimate of this contrast{pick} in {}.",
                    groups_read(stratum)
                ));
            };
            let pooled = group != stratum;
            input.pooled |= pooled;
            let e = &all[0].1;
            if all.iter().any(|(_, x)| x.var != e.var || x.icc != e.icc) {
                return missing(format!(
                    "Study {from} holds {} estimates of this contrast{pick} in {}, with different variances or iccs.",
                    all.len(),
                    group_name(group)
                ));
            }
            let stored = (e.mean, e.var, e.icc.unwrap_or_default());
            let ((mean, var, icc), values) = match &source {
                None => (stored, vec![]),
                Some((s, clip)) => {
                    let r = match s.refit(&e.hypothesis, group, *clip) {
                        Ok(r) => r,
                        Err(why) => return unreadable(why),
                    };
                    // A clipped fit is lent only from the values the estimate was fitted from.
                    let raw = r.raw.as_ref().map(|f| (f.var, f.icc));
                    if (r.clusters, r.units) != (e.clusters, e.units)
                        || (r.clipped && raw != Some((e.var, e.icc)))
                    {
                        return missing(format!(
                            "Study {from}'s rows do not give back its estimate of this contrast{pick} in {}.",
                            group_name(group)
                        ));
                    }
                    let refitted = r.fit.and_then(|f| {
                        let (var, icc) = usable(f.var, f.icc)?;
                        Some((f.mean, var, icc))
                    });
                    if !r.clipped {
                        (stored, r.values)
                    } else if let Some(fit) = refitted {
                        (fit, r.values)
                    } else {
                        return missing(format!(
                            "Study {from}'s unit values of this contrast{pick} in {}, clipped to the statistic's range, give no icc, or no variance above 0. A range that every value lies past leaves no spread: widen it, or borrow from another study.",
                            group_name(group)
                        ));
                    }
                }
            };
            // Every usable pair spreads above 0, so the first candidate always replaces (0, 0).
            let icc = icc.max(0.0);
            let pair = (var.sqrt(), icc);
            let (sd_wins, icc_wins) = if quantile {
                (pair.0 > input.sd, pair.1 > input.icc)
            } else {
                let wider = spread(pair) > spread((input.sd, input.icc));
                (wider, wider)
            };
            if sd_wins {
                (input.sd, sd_from) = (pair.0, lent.len());
            }
            if icc_wins {
                (input.icc, icc_from) = (pair.1, lent.len());
            }
            lent.push(Lent {
                pick: c.pick.map(str::to_string),
                pooled,
                mean,
                var,
                icc,
                clusters: e.clusters,
                units: e.units,
                values,
            });
            input
                .records
                .extend(all.iter().map(|(hash, _)| hash.clone()));
        }
        out.push(LentGroup {
            input,
            lent,
            sd_from,
            icc_from,
        });
    }
    Some(Ok(Loan {
        from: from.into(),
        groups: out,
        source: source.map(|(s, _)| s),
    }))
}

/// A variance and icc the gate can size from: an icc, and a variance above 0.
fn usable(var: f64, icc: Option<f64>) -> Option<(f64, f64)> {
    icc.filter(|_| var > 0.0).map(|icc| (var, icc))
}

fn waits(study: &str, state: &str) -> String {
    format!("Waits on study {study}, which is {state}.")
}

/// A group as a diagnostic names it: `stratum <name>`, or `the pooled group`.
pub(super) fn group_name(stratum: &str) -> String {
    if stratum.is_empty() {
        "the pooled group".into()
    } else {
        format!("stratum {}", shown(stratum))
    }
}

/// The groups an estimate for `stratum` may come from, as a diagnostic names them.
pub(super) fn groups_read(stratum: &str) -> String {
    match stratum {
        "" => group_name(""),
        s => format!("{} or the pooled group", group_name(s)),
    }
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => items.concat(),
    }
}

/// `group_name` at the start of a sentence: `Stratum <name>`, or `The pooled group`.
fn group_subject(stratum: &str) -> String {
    let group = group_name(stratum);
    format!("{}{}", group[..1].to_ascii_uppercase(), &group[1..])
}

/// A name read from the spec, as a diagnostic may print it.
pub(super) fn shown(name: &str) -> &str {
    if safe_key(name) { name } else { "<name>" }
}

/// The study named by the reference at `path`, a concrete path as a diagnostic gives it
/// (`question.hypotheses[0].estimates`, `design.conditions[1].params.bits`).
pub fn waited_on<'a>(spec: &'a Value, path: &str) -> Option<&'a str> {
    let pointer = format!(
        "/{}",
        path.replace('[', ".").replace(']', "").replace('.', "/")
    );
    spec.pointer(&pointer)?.get("from")?.as_str()
}

/// The study an `estimates` table names. `None` when it is not a table, its `from` is not a
/// study id, or it names this study: the generic rules and E-REF-002 report those.
pub(super) fn study_ref<'a>(spec: &Value, reference: &'a Value) -> Option<&'a str> {
    let from = reference.get("from")?.as_str()?;
    (is_study_id(from) && Some(from) != text(spec, "study.id")).then_some(from)
}

/// The groups a hypothesis is tested in: each stratum it lists, or the pooled group `""`.
fn groups_of(hyp: &Value) -> Option<Vec<&str>> {
    let Some(strata) = hyp.get("strata") else {
        return Some(vec![""]);
    };
    let names: Vec<&str> = strata
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    Some(if names.is_empty() { vec![""] } else { names })
}

/// The outcome the hypothesis names.
pub(super) fn outcome_of(spec: &Value, hyp: &Value) -> Option<Outcome> {
    let id = hyp.get("outcome")?.as_str()?;
    (nodes(spec, "outcomes[*]").into_iter())
        .find(|(_, o)| o.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|(_, o)| serde_json::from_value(o.clone()).ok())
}

/// The contrasts a hypothesis stands for, each with its key, against the plan's reference
/// with its params: one, or with `selected` one per candidate of the selection stage. `None`
/// when the reference, its outcome, a weight, a term or a candidate is one that E-REF-001,
/// `hypothesis-shape`, `condition-declared` or `param-shape` refuses.
fn contrasts<'a>(spec: &'a Value, hyp: &'a Value, ctx: &CheckCtx) -> Option<Vec<Concrete<'a>>> {
    let outcome = outcome_of(spec, hyp)?;
    let reference = text(spec, "design.reference")?;
    let reference = (reference.to_string(), params_of(spec, ctx, reference)?);
    let repeats = match val(spec, "design.repeats") {
        None => 1,
        Some(r) => r.as_u64()?,
    };
    let terms_ok = names_for(spec, CONTRAST_KEYS)?;
    let terms: Vec<(&str, f64)> = hyp
        .get("contrast")?
        .as_object()?
        .iter()
        .map(|(k, w)| {
            let w = w.as_f64().filter(|w| *w != 0.0)?;
            terms_ok.may_name(k).then_some((k.as_str(), w))
        })
        .collect::<Option<_>>()?;
    if terms.is_empty() {
        return None;
    }
    let picks: Vec<Option<&str>> = if terms.iter().any(|(k, _)| *k == SELECTED) {
        let candidates_ok = names_for(spec, SELECTION_LIST)?;
        let list = list(spec, "design.selection.conditions")?;
        let candidates: Vec<&str> = list
            .iter()
            .map(|c| c.as_str().filter(|c| candidates_ok.may_name(c)))
            .collect::<Option<_>>()?;
        if candidates.is_empty() {
            return None;
        }
        candidates.into_iter().map(Some).collect()
    } else {
        vec![None]
    };
    picks
        .into_iter()
        .map(|pick| {
            let concrete = terms
                .iter()
                .map(|&(k, w)| {
                    let c = if k == SELECTED { pick? } else { k };
                    Some((c.to_string(), w, params_of(spec, ctx, c)?))
                })
                .collect::<Option<Vec<_>>>()?;
            let key = contrast_key(&outcome, repeats, &reference, &concrete).1;
            Some(Concrete { pick, key })
        })
        .collect()
}

/// The params of declared condition `id`: its `params` table with each reference replaced by the
/// condition its study selected, `{}` when it has none. `None` when no condition has the id, a
/// param is malformed, or a reference is pending or refused.
fn params_of(spec: &Value, ctx: &CheckCtx, id: &str) -> Option<Value> {
    let (_, condition) = nodes(spec, "design.conditions[*]")
        .into_iter()
        .find(|(_, c)| c.get("id").and_then(Value::as_str) == Some(id))?;
    let Some(params) = condition.get("params") else {
        return Some(json!({}));
    };
    let taken = params.as_object()?.iter().map(|(k, v)| {
        let value = match reference_of(v) {
            Some(from) => match selected_by(ctx, from) {
                Taken::Found(p) => json!(p.selected),
                _ => return None,
            },
            None => is_scalar(v).then(|| v.clone())?,
        };
        Some((k.clone(), value))
    });
    Some(Value::Object(taken.collect::<Option<_>>()?))
}

/// E-CNF-003, at `<h>.estimates` of a hypothesis with a claim: absent, or no usable estimate
/// in the finished study it names.
fn estimates_from_record(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    looked_up(spec, ctx, pat, |l| match l {
        Lookup::Missing(why) => Some(why),
        _ => None,
    })
}

/// W-REF-001, at `<h>.estimates` of a hypothesis with a claim: the study it names has not
/// finished. At `study.replicates`: the original is not done.
fn reference_finished(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    if pat == REPLICATES {
        return match link(spec).map(|r| ended(ctx, &r)) {
            Some(Err(Taken::Pending(why))) => vec![at(pat, why)],
            _ => vec![],
        };
    }
    if pat.ends_with(".estimates") {
        return looked_up(spec, ctx, pat, |l| match l {
            Lookup::Pending(why) => Some(why),
            _ => None,
        });
    }
    (references(spec, pat).into_iter())
        .filter_map(|(path, from)| match selected_by(ctx, from) {
            Taken::Pending(why) => Some(Hit {
                path,
                detail: Some(why),
            }),
            _ => None,
        })
        .collect()
}

/// The params of the tables `pat` selects that name another study, as (path, study): the key
/// must be one a diagnostic can print, and the study is not this one.
fn references<'a>(spec: &'a Value, pat: &str) -> Vec<(String, &'a str)> {
    let own = text(spec, "study.id");
    nodes(spec, pat.strip_suffix(".*").unwrap_or(pat))
        .into_iter()
        .filter_map(|(path, t)| Some((path, t.as_object()?)))
        .flat_map(|(path, t)| {
            (t.iter())
                .filter(|(k, _)| safe_key(k))
                .filter_map(move |(k, v)| Some((join(&path, k), reference_of(v)?)))
        })
        .filter(|(_, from)| is_study_id(from) && Some(*from) != own)
        .collect()
}

/// A hit with `pick`'s detail at each `<h>.estimates` of a hypothesis with a claim, in a
/// confirmatory study.
fn looked_up(
    spec: &Value,
    ctx: &CheckCtx,
    pat: &str,
    pick: impl Fn(Lookup) -> Option<String>,
) -> Vec<Hit> {
    if !confirmatory(spec) {
        return vec![];
    }
    children(spec, pat)
        .into_iter()
        .filter(|(_, h, _)| has_claim(h))
        .filter_map(|(path, h, _)| {
            Some(Hit {
                path,
                detail: Some(pick(estimates_of(spec, h, ctx)?)?),
            })
        })
        .collect()
}

fn confirmatory(spec: &Value) -> bool {
    text(spec, "study.mode") == Some("confirmatory")
}

// ---- the code of the studies estimates come from ----

/// A finished study a confirmatory hypothesis with a claim takes estimates from.
#[derive(Debug, Clone, PartialEq)]
pub struct Borrowed {
    pub study: String,
    /// The hash of the study's `analysis` record, which names its code.
    pub analysis: String,
    pub instrument: Instrument,
    /// The study's `analysis` record holds a determinism check that passed.
    pub recheck_passed: bool,
    /// The parts of the study's code this plan does not pin: a subset of `payload`,
    /// `environment`, `inputs`, in that order.
    pub differs: Vec<&'static str>,
}

/// The passed determinism check a plan that declares `pins.deterministic` takes instead of
/// running its own: that of the first study in `borrowed` whose check passed and whose payload
/// and environment the plan pins. The pins name what the study's rows ran, so the plan's rows
/// must run in its pinned environment too: `scope.min_isolation` is `PINNED_LEVEL` or more,
/// since a host without that level runs a plan at `min_isolation = 0` on its own root. Other
/// model or calibration inputs do not bar a carry: they are data the code reads, not the code.
pub fn carried(spec: &Value, ctx: &CheckCtx) -> Option<Carried> {
    let declared = val(spec, "pins.deterministic") == Some(&Value::Bool(true));
    let level = val(spec, "scope.min_isolation").and_then(Value::as_u64);
    if !declared || level.is_none_or(|l| l < u64::from(PINNED_LEVEL)) {
        return None;
    }
    (borrowed(spec, ctx).into_iter())
        .find(|b| b.recheck_passed && b.differs.iter().all(|p| *p == "inputs"))
        .map(|b| Carried {
            study: b.study,
            record: b.analysis,
        })
}

/// The studies the confirmatory hypotheses with a claim take estimates from, each once, first
/// mention first: the ones `register` freezes values from. A reference that is not a study id,
/// or names this study, names none.
fn sources(spec: &Value) -> Vec<&str> {
    let mut out = vec![];
    if !confirmatory(spec) {
        return out;
    }
    for (_, h) in nodes(spec, "question.hypotheses[*]") {
        let reference = h.get("estimates").filter(|_| has_claim(h));
        if let Some(from) = reference.and_then(|r| study_ref(spec, r))
            && !out.contains(&from)
        {
            out.push(from);
        }
    }
    out
}

/// One per study in `sources` that has finished, with the parts of its code this plan does
/// not pin. A study whose records cannot be read is E-CNF-003's.
pub fn borrowed(spec: &Value, ctx: &CheckCtx) -> Vec<Borrowed> {
    let finished: Vec<(&str, String, Analysis)> = (sources(spec).into_iter())
        .filter_map(|from| {
            let all = ctx.records.study(from).ok()??;
            let record = all.iter().find(|r| r.kind == ANALYSIS)?;
            let hash = records::hash(record);
            let analysis = Analysis::of(record)?;
            let state = StudyState::of(Some(all), |log, slot| {
                ctx.records.stream_closed(log, from, slot)
            });
            matches!(state, Ok(StudyState::Finished(_))).then_some((from, hash, analysis))
        })
        .collect();
    if finished.is_empty() {
        return vec![];
    }
    let pinned = Pinned::of(spec, ctx);
    (finished.into_iter())
        .map(|(study, hash, a)| Borrowed {
            study: study.into(),
            analysis: hash,
            differs: pinned.differs(&a.instrument),
            instrument: a.instrument,
            recheck_passed: a.recheck.is_some_and(|r| r.passed()),
        })
        .collect()
}

/// The code a plan pins: its payload, its environment, and its model and calibration inputs
/// as (path, role, pin).
struct Pinned {
    payload: String,
    environment: String,
    inputs: BTreeSet<(String, String, String)>,
}

impl Pinned {
    /// An empty `pins.payload` stands for the hash of the payload folder that `ctx` read,
    /// which `register` freezes; a folder that cannot be hashed pins nothing.
    fn of(spec: &Value, ctx: &CheckCtx) -> Pinned {
        let pin = |path: &str| {
            let p = text(spec, path).unwrap_or_default().trim();
            p.strip_prefix("sha256:").unwrap_or(p).to_string()
        };
        let mut payload = pin("pins.payload");
        if payload.is_empty() {
            payload = ctx.payload_hash().as_ref().cloned().unwrap_or_default();
        }
        let field = |i: &Value, k: &str| {
            let v = i.get(k).and_then(Value::as_str);
            v.unwrap_or_default().to_string()
        };
        let inputs = (nodes(spec, "inputs[*]").into_iter())
            .filter(|(_, i)| matches!(role(i), Some("model" | "calibration")))
            .map(|(_, i)| (field(i, "path"), field(i, "role"), field(i, "sha256")))
            .collect();
        Pinned {
            payload,
            environment: pin("pins.environment"),
            inputs,
        }
    }

    /// The parts of `theirs` this plan does not pin. A part is pinned by digests equal to the
    /// study's, so an empty pin pins nothing, and neither does a study's `host` or `""`
    /// environment: neither names one image.
    fn differs(&self, theirs: &Instrument) -> Vec<&'static str> {
        let same = |ours: &str, theirs: &str| is_digest(ours) && ours == theirs;
        let inputs = self.inputs.iter().all(|(_, _, pin)| is_digest(pin))
            && self.inputs == theirs.inputs.iter().cloned().collect();
        [
            ("payload", same(&self.payload, &theirs.payload)),
            ("environment", same(&self.environment, &theirs.environment)),
            ("inputs", inputs),
        ]
        .into_iter()
        .filter_map(|(part, pinned)| (!pinned).then_some(part))
        .collect()
    }
}

/// `Study <s> ran payload <hash>, environment <digest>; this plan differs in <parts>.`, with
/// the study's model and calibration inputs after the environment when they differ, so the
/// plan can pin them. A value the study recorded as `""` prints as `none`.
fn ran(b: &Borrowed) -> String {
    let shown = |x: &str| if x.is_empty() { "none" } else { x }.to_string();
    let listed: Vec<String> = (b.instrument.inputs.iter())
        .map(|(path, role, sha)| format!("{} ({role}, {})", printable(path), shown(sha)))
        .collect();
    let inputs = match (b.differs.contains(&"inputs"), listed.is_empty()) {
        (false, _) => String::new(),
        (true, true) => ", and no model or calibration input".into(),
        (true, false) => format!(", and model and calibration inputs {}", listed.join(", ")),
    };
    format!(
        "Study {} ran payload {}, environment {}{inputs}; this plan differs in {}.",
        b.study,
        shown(&b.instrument.payload),
        shown(&b.instrument.environment),
        b.differs.join(", ")
    )
}

/// E-REF-003, at `<h>.estimates` of a hypothesis with a claim in a confirmatory study: the
/// finished study it names ran code this plan does not pin, and no deviation names that
/// study.
fn estimates_same_code(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let found = borrowed(spec, ctx);
    let declared = texts(spec, "pins.deviations[*].from");
    (children(spec, pat).into_iter())
        .filter(|(_, h, _)| has_claim(h))
        .filter_map(|(path, _, reference)| {
            let from = study_ref(spec, reference?)?;
            let b = (found.iter()).find(|b| b.study == from && !b.differs.is_empty())?;
            (!declared.contains(&from)).then(|| Hit {
                path,
                detail: Some(ran(b)),
            })
        })
        .collect()
}

/// E-REF-003, at a deviation's `from`: a study id that no confirmatory hypothesis with a claim
/// takes estimates from. An exploratory study takes none, so it declares no deviation, and a
/// recorded deviation always means the box compared the code. A `from` that is not a study id
/// is the generic rules'.
fn deviation_borrowed(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let sources = sources(spec);
    (nodes(spec, pat).into_iter())
        .filter_map(|(path, v)| {
            let from = v
                .as_str()
                .filter(|f| is_study_id(f) && !sources.contains(f))?;
            Some(Hit {
                path,
                detail: Some(format!(
                    "Only a confirmatory hypothesis with a claim takes estimates, and none takes them from study {from}."
                )),
            })
        })
        .collect()
}

/// E-REF-002. At `<h>.estimates.from` of a confirmatory study: a reference names this study,
/// whose values do not exist until it runs. At a param's `.from`: the same, or the study it names
/// has finished and holds no selection.
fn reference_not_self(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    let own = text(spec, "study.id");
    let names_self = |v: &Value| v.as_str().is_some_and(|from| Some(from) == own);
    if pat.ends_with(".estimates.from") {
        return if confirmatory(spec) {
            flag(spec, pat, names_self)
        } else {
            vec![]
        };
    }
    let table = pat.strip_suffix(".from").unwrap_or(pat);
    let mut hits = flag(spec, pat, names_self);
    hits.extend(
        references(spec, table)
            .into_iter()
            .filter_map(|(path, from)| match selected_by(ctx, from) {
                Taken::Refused(why) => Some(Hit {
                    path: join(&path, "from"),
                    detail: Some(why),
                }),
                _ => None,
            }),
    );
    hits
}

/// At `inputs`: no confirmation input. At `inputs[*].<field>`: a confirmation or reserve input
/// holds the data of a selection or calibration input, or a reserve input that of a
/// confirmation input or of an earlier reserve input: the same exact hash, or the same
/// normalized hash (text that differs only in case and spacing). An empty normalized hash (not
/// UTF-8 text) matches nothing. The detail names the first such input in spec order. Applies
/// to a confirmatory plan and to any plan with a declared trigger, whose children are tested
/// on the confirmation data after the trigger decides on the selection data.
fn confirmation_disjoint(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    if !(confirmatory(spec) || has_declared_triggers(spec)) {
        return vec![];
    }
    if !pat.contains('.') {
        return flag(spec, pat, |v| {
            v.as_array()
                .is_some_and(|a| !a.iter().any(|i| role(i) == Some("confirmation")))
        });
    }
    let held: Vec<(String, &str, (String, String), &Value)> = nodes(spec, "inputs[*]")
        .into_iter()
        .filter_map(|(p, i)| match role(i)? {
            r @ ("selection" | "calibration" | "confirmation" | "reserve") => {
                Some((p, r, input_hashes(ctx, i)?, i))
            }
            _ => None,
        })
        .collect();
    with_parent(spec, pat)
        .into_iter()
        .filter(|(_, input, _)| matches!(role(input), Some("confirmation" | "reserve")))
        .filter_map(|(path, input, _)| {
            // `held` and `with_parent` borrow the same spec nodes, so the address finds the
            // input's own entry and its hashes; an input whose data was not read has none.
            let own = (held.iter()).position(|(_, _, _, i)| std::ptr::eq(*i, input))?;
            let h = &held[own].2;
            // Two confirmation inputs may hold one text. A reserve input holds the data of no
            // selection, calibration or confirmation input, nor of an earlier reserve input.
            let barred = |at: usize, r: &str| match (is_reserve(input), r) {
                (true, "reserve") => at < own,
                (true, _) => true,
                (false, "confirmation" | "reserve") => false,
                (false, _) => true,
            };
            let (other, r, _, _) = (held.iter().enumerate())
                .find(|(at, (_, r, s, _))| barred(*at, r) && same_data(s, h))?
                .1;
            Some(Hit {
                path,
                detail: Some(format!("It holds the data of {other}, a {r} input.")),
            })
        })
        .collect()
}

/// At `inputs`: no selection or confirmation input, so the schedule has no rows. At
/// `inputs[*].units`: a cluster input does not declare its units. At `inputs[*].stratum`: a
/// cluster input has no stratum, or `""`, while `design.stratum` names strata.
fn units_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some((_, field)) = pat.rsplit_once('.') else {
        let staged = |i: &Value| matches!(role(i), Some("selection" | "confirmation"));
        return flag(spec, pat, |v| {
            v.as_array().is_some_and(|a| !a.iter().any(staged))
        });
    };
    let strata = text(spec, "design.stratum").is_some_and(|s| !s.is_empty());
    children(spec, pat)
        .into_iter()
        .filter(|(_, input, v)| {
            is_cluster(input)
                && match field {
                    "units" => v.is_none(),
                    "stratum" => strata && v.is_none_or(|s| s.as_str() == Some("")),
                    _ => false,
                }
        })
        .map(|(path, _, _)| hit(path))
        .collect()
}

/// The conditions each unit of a cluster with this role runs: the reference and its stage's
/// list. With no selection stage, a selection input runs each declared condition but the
/// reference that a trigger's contrast names, as `schedule::expand` does. `None` when the role
/// has no stage: a calibration or model input, or a selection input with neither a stage nor
/// a declared trigger.
fn stage_size(spec: &Value, role: &str) -> Option<u64> {
    let size = match role {
        "selection" if val(spec, "design.selection").is_none() => {
            if !has_declared_triggers(spec) {
                return None;
            }
            let watched: BTreeSet<&str> = (keys(spec, TRIGGER_CONTRAST_KEYS).into_iter())
                .map(|(_, k)| k)
                .collect();
            let reference = text(spec, "design.reference");
            (texts(spec, "design.conditions[*].id").into_iter())
                .filter(|id| Some(*id) != reference && watched.contains(id))
                .count()
        }
        "selection" => list(spec, "design.selection.conditions")?.len(),
        "confirmation" | "reserve" => list(spec, "design.confirmation.conditions")?.len(),
        _ => return None,
    };
    Some(1 + size as u64)
}

/// The schedule would hold more than `ROW_CAP` rows: each cluster's units, up to the units per
/// cluster at the target, times the conditions its stage runs and, for a confirmation cluster,
/// the declared children, times the repeats. Counted before anything is built, so a typo
/// cannot exhaust the memory of `check`.
fn row_cap(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(repeats) = val(spec, "design.repeats").and_then(Value::as_u64) else {
        return vec![];
    };
    // A spec that does not parse builds no schedule, so its children add no row here.
    let children = Spec::from_value(spec).map_or(0, |s| schedule::children(&s).len() as u64);
    let conditions = |r: &str| {
        let spawned = if r == "confirmation" { children } else { 0 };
        Some(stage_size(spec, r)? + spawned)
    };
    let clusters: Vec<(u64, u64)> = nodes(spec, "inputs[*]")
        .into_iter()
        .filter_map(|(_, i)| Some((i.get("units")?.as_u64()?, conditions(role(i)?)?)))
        .collect();
    let mut out = vec![];
    for (path, per) in nodes(spec, pat) {
        let Some(per) = per.as_u64() else { continue };
        let rows = clusters
            .iter()
            .fold(0u128, |n, (units, size)| {
                n.saturating_add(u128::from((*units).min(per)) * u128::from(*size))
            })
            .saturating_mul(u128::from(repeats));
        if rows > u128::from(ROW_CAP) {
            out.push(Hit {
                path,
                detail: Some(format!("It would hold {rows} rows; the cap is {ROW_CAP}.")),
            });
        }
    }
    out
}

/// The stages, at each target (`condition-declared` checks the names the stages list):
/// - `design.selection`: a stage, and no selection input.
/// - `inputs[*].role`: a selection input, and no stage and no declared trigger. A declared trigger reads the
///   selection inputs without a stage.
/// - `design.selection.conditions`: fewer than two candidates.
/// - `design.selection.metric`: no outcome id.
/// - `design.conditions[*].id`: a condition named `selected`.
///
/// A mistyped stage counts as present.
fn selection_stage(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let staged = val(spec, "design.selection").is_some();
    let triggered = has_declared_triggers(spec);
    let has_input = |inputs: &Vec<Value>| inputs.iter().any(|i| role(i) == Some("selection"));
    match pat {
        "design.selection" => match list(spec, "inputs") {
            Some(inputs) if !has_input(inputs) => flag(spec, pat, Value::is_object),
            _ => vec![],
        },
        "inputs[*].role" => flag(spec, pat, |v| {
            !(staged || triggered) && v.as_str() == Some("selection")
        }),
        "design.selection.conditions" => {
            flag(spec, pat, |v| v.as_array().is_some_and(|a| a.len() < 2))
        }
        "design.selection.metric" => {
            let outcomes = texts(spec, "outcomes[*].id");
            flag(spec, pat, |v| {
                v.as_str().is_some_and(|m| !outcomes.contains(&m))
            })
        }
        "design.conditions[*].id" => flag(spec, pat, |v| v.as_str() == Some(SELECTED)),
        _ => vec![],
    }
}

/// W-SEL-001 at `<h>.contrast`: the hypothesis claims two or more strata on `selected`, and the
/// selection rule ranks the candidates over all strata at once.
fn selection_pooled(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let rule = serde_json::from_value(spec["design"]["selection"]["rule"].clone());
    let pools = match rule {
        Ok(SelectionRule::BestMean) => true,
        Err(_) => false,
    };
    flag_child(spec, pat, |h, contrast| {
        let strata: BTreeSet<&str> = groups_of(h).into_iter().flatten().collect();
        let selected = contrast.is_some_and(|c| c.get(SELECTED).is_some());
        pools && has_claim(h) && strata.len() >= 2 && selected
    })
}

// ---- reserve inputs and the re-size ----

/// E-RSV-001 at `inputs[*].role`: a reserve input, and no `design.resize`. E-RSV-002 at
/// `design.resize`: a re-size, and no reserve input. A mistyped re-size counts as present.
fn reserve_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    if pat == "design.resize" {
        return match list(spec, "inputs") {
            Some(inputs) if !inputs.iter().any(is_reserve) => flag(spec, pat, Value::is_object),
            _ => vec![],
        };
    }
    let resized = val(spec, "design.resize").is_some();
    flag(spec, pat, |v| !resized && v.as_str() == Some("reserve"))
}

/// E-RSV-003 at `inputs[*].sha256`: a reserve input with an empty pin. The reserve clusters
/// are taken in the order of their pins. A malformed pin is E-FMT-003's.
fn reserve_pinned(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    (with_parent(spec, pat).into_iter())
        .filter(|(_, input, sha)| is_reserve(input) && sha.as_str() == Some(""))
        .map(|(path, _, _)| hit(path))
        .collect()
}

/// E-RSV-004 at a re-size table, when some input is a reserve: a group a claim is tested in that
/// no reserve input holds, then a reserve stratum that no claim's group holds, each once, in
/// order of first mention. The pooled group `""` holds every reserve input, which must lie in
/// one stratum: the run appends reserve clusters stratum by stratum, so a pooled count spread
/// over strata would add the first stratum's clusters before any of the next. A mistyped
/// stratum is skipped.
fn reserve_strata(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(inputs) = list(spec, "inputs") else {
        return vec![];
    };
    let mut reserves: Vec<&str> = vec![];
    for s in (inputs.iter().filter(|i| is_reserve(i)))
        .filter_map(|i| i.get("stratum").map_or(Some(""), Value::as_str))
    {
        if !reserves.contains(&s) {
            reserves.push(s);
        }
    }
    if reserves.is_empty() {
        return vec![];
    }
    let mut claimed: Vec<&str> = vec![];
    for (_, h) in nodes(spec, "question.hypotheses[*]") {
        for g in groups_of(h).filter(|_| has_claim(h)).unwrap_or_default() {
            if !claimed.contains(&g) {
                claimed.push(g);
            }
        }
    }
    let mut details: Vec<String> = (claimed.iter())
        .filter(|g| !g.is_empty() && !reserves.contains(g))
        .map(|g| format!("{} has a claim and no reserve.", group_subject(g)))
        .collect();
    if !claimed.contains(&"") {
        details.extend(
            (reserves.iter())
                .filter(|s| !claimed.contains(s))
                .map(|s| format!("{} has a reserve and no claim.", group_subject(s))),
        );
    } else if reserves.len() > 1 {
        let names: Vec<String> = (reserves.iter())
            .map(|s| if s.is_empty() { "(none)" } else { shown(s) }.to_string())
            .collect();
        details.push(format!(
            "A pooled claim's reserve spans strata {}; list the strata in the claim, or keep its reserve in one stratum.",
            and_list(&names)
        ));
    }
    (nodes(spec, pat).into_iter())
        .filter(|(_, v)| v.is_object())
        .flat_map(|(path, _)| {
            (details.iter()).map(move |d| Hit {
                path: path.clone(),
                detail: Some(d.clone()),
            })
        })
        .collect()
}

/// E-RSV-005 at a re-size table: the study is exploratory, so it tests no claim, or a
/// hypothesis's claim reads a quantile, whose bounds read other observations than the one per
/// cluster the re-size reads.
fn resize_tested(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let quantile =
        |h: &Value| has_claim(h) && matches!(statistic_of(h), Some(Statistic::Quantile(_)));
    let detail = if text(spec, "study.mode") == Some("exploratory") {
        "An exploratory study tests no claim."
    } else if (nodes(spec, "question.hypotheses[*]").iter()).any(|(_, h)| quantile(h)) {
        "A re-size reads one observation per cluster; a quantile claim's bounds read different ones."
    } else {
        return vec![];
    };
    (nodes(spec, pat).into_iter())
        .filter(|(_, v)| v.is_object())
        .map(|(path, _)| Hit {
            path,
            detail: Some(detail.into()),
        })
        .collect()
}

const CONTRAST_KEYS: &str = "question.hypotheses[*].contrast.*";
const TRIGGER_CONTRAST_KEYS: &str = "mutations.triggers[*].contrast.*";
const SELECTION_LIST: &str = "design.selection.conditions[*]";

/// The condition names a place may use, and the reference, which it may not.
struct Names<'a> {
    usable: Vec<&'a str>,
    reference: Option<&'a str>,
}

impl Names<'_> {
    fn may_name(&self, c: &str) -> bool {
        self.usable.contains(&c) && Some(c) != self.reference
    }
}

/// The names the place `pat` may use (see `condition_declared`). `None` when there is nothing
/// to check against: no stage list for a contrast key, no declared condition id for the others.
fn names_for<'a>(spec: &'a Value, pat: &str) -> Option<Names<'a>> {
    let staged = val(spec, "design.selection").is_some();
    let usable: Vec<&str> = if pat == TRIGGER_CONTRAST_KEYS && staged {
        list(spec, "design.selection.conditions")?;
        let mut names = texts(spec, SELECTION_LIST);
        names.push(SELECTED);
        names
    } else if pat == CONTRAST_KEYS {
        list(spec, "design.confirmation.conditions")?;
        let runs = texts(spec, "design.confirmation.conditions[*]");
        runs.into_iter()
            .filter(|c| *c != SELECTED || staged)
            .collect()
    } else {
        let declared = texts(spec, "design.conditions[*].id");
        if declared.is_empty() {
            return None;
        }
        let pick = staged && pat == "design.confirmation.conditions[*]";
        declared
            .into_iter()
            .chain(pick.then_some(SELECTED))
            .collect()
    };
    let reference = text(spec, "design.reference").filter(|_| pat != "design.reference");
    Some(Names { usable, reference })
}

/// A condition name its place may not use. The reference runs in every stage, so no stage
/// list or contrast names it; `selected` names the selection stage's pick.
/// - `design.reference`: a declared condition.
/// - `design.selection.conditions[*]`: a declared condition.
/// - `design.confirmation.conditions[*]`: a declared condition, or `selected` with a selection
///   stage.
/// - `question.hypotheses[*].contrast.*`, each key: a condition the confirmation stage lists,
///   `selected` only with a selection stage. Each term needs that stage's paired values. An
///   undeclared condition the stage lists is the stage list's fault, reported there.
/// - `mutations.triggers[*].contrast.*`, each key: the same on selection units. With a
///   selection stage, a candidate or `selected`. With none, the selection rows run every
///   declared condition a trigger names, so any declared condition; `selected` has no pick.
///
/// With no declared condition ids, `non-empty` reports that; with no confirmation list, the
/// generic rules do.
fn condition_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(names) = names_for(spec, pat) else {
        return vec![];
    };
    if pat == CONTRAST_KEYS || pat == TRIGGER_CONTRAST_KEYS {
        return keys(spec, pat)
            .into_iter()
            .filter(|(_, k)| !names.may_name(k))
            .map(|(p, _)| hit(p))
            .collect();
    }
    flag(spec, pat, |v| {
        v.as_str().is_some_and(|c| !names.may_name(c))
    })
}

/// A param value is a string or a number.
fn is_scalar(v: &Value) -> bool {
    v.is_string() || v.is_number()
}

/// The study a param names: `{ from = "<study id>" }`, and nothing else in the table.
fn reference_of(v: &Value) -> Option<&str> {
    let m = v.as_object()?;
    (m.len() == 1).then(|| m.get("from")?.as_str())?
}

/// A param is a scalar, or a reference to a study. A reference needs a key a diagnostic can print:
/// `register` freezes it under that key.
fn param_shape(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let tables = nodes(spec, pat.strip_suffix(".*").unwrap_or(pat));
    tables
        .into_iter()
        .filter_map(|(path, t)| Some((path, t.as_object()?)))
        .flat_map(|(path, t)| {
            t.iter()
                .filter(|(k, v)| {
                    if v.is_object() {
                        !(reference_of(v).is_some() && safe_key(k))
                    } else {
                        !is_scalar(v)
                    }
                })
                .map(|(k, _)| hit(join_key(&path, k)))
                .collect::<Vec<_>>()
        })
        .collect()
}

// ---- hypotheses ----

/// A hypothesis with no claim. Its rule's `when` limits it to confirmatory studies.
fn claim_required(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    children(spec, pat)
        .into_iter()
        .filter(|(_, h, claim)| h.is_object() && claim.is_none())
        .map(|(p, _, _)| hit(p))
        .collect()
}

/// A value read by a shape rule: `None` when it is mistyped or holds an unknown key (a generic
/// rule reports that), `Some(Err(()))` when it is malformed.
type Shape<T> = Option<Result<T, ()>>;

/// The one entry of a table whose keys are all in `allowed`.
fn one_key<'a>(v: &'a Value, allowed: &[&str]) -> Shape<(&'a str, &'a Value)> {
    let m = v.as_object()?;
    if !m.keys().all(|k| allowed.contains(&k.as_str())) {
        return None;
    }
    Some(match m.iter().next() {
        Some((k, x)) if m.len() == 1 => Ok((k.as_str(), x)),
        _ => Err(()),
    })
}

/// `[a, b]` with a < b.
fn ordered_pair(v: &Value) -> Shape<(f64, f64)> {
    let xs: Vec<f64> = v
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect::<Option<_>>()?;
    Some(match *xs.as_slice() {
        [a, b] if a < b => Ok((a, b)),
        _ => Err(()),
    })
}

/// The margins of a claim: `below m`, `above m` or `within [a, b]`.
fn margins(claim: &Value) -> Shape<Vec<f64>> {
    match one_key(claim, &["below", "above", "within"])? {
        Ok(("within", v)) => Some(ordered_pair(v)?.map(|(a, b)| vec![a, b])),
        Ok((_, v)) => Some(Ok(vec![v.as_f64()?])),
        Err(()) => Some(Err(())),
    }
}

/// The range a statistic declares for a cluster mean; `None` for a quantile.
fn mean_range(statistic: &Value) -> Shape<Option<(f64, f64)>> {
    match one_key(statistic, &["mean", "quantile"])? {
        Ok(("mean", v)) => Some(ordered_pair(v)?.map(Some)),
        Ok((_, q)) => Some(if open_unit(q.as_f64()?) {
            Ok(None)
        } else {
            Err(())
        }),
        Err(()) => Some(Err(())),
    }
}

/// Each hypothesis, at each target:
/// - `<h>.outcome`: no listed outcome id.
/// - `<h>.contrast`: an empty table. `<h>.contrast.*`: a weight of 0. A non-finite weight is
///   the finite rule's.
/// - `<h>.claim`: not one of `below m`, `above m` or `within [a, b]` with a < b; or a margin at
///   or outside the statistic's mean range.
/// - `<h>.statistic`: absent with a claim; or not one of `mean [lo, hi]` with lo < hi or
///   `quantile q` with 0 < q < 1. A statistic without a claim is checked too.
fn hypothesis_shape(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    match pat.rsplit_once('.').map_or(pat, |(_, leaf)| leaf) {
        "outcome" if list(spec, "outcomes").is_some() => {
            let outcomes = texts(spec, "outcomes[*].id");
            flag(spec, pat, |v| {
                v.as_str().is_some_and(|o| !outcomes.contains(&o))
            })
        }
        "contrast" => flag(spec, pat, |v| v.as_object().is_some_and(|m| m.is_empty())),
        "*" => flag(spec, pat, |v| v.as_f64() == Some(0.0)),
        "claim" => flag_child(spec, pat, |h, claim| match claim.and_then(margins) {
            Some(Err(())) => true,
            Some(Ok(ms)) => !inside_range(h, &ms),
            None => false,
        }),
        "statistic" => flag_child(spec, pat, |h, statistic| match statistic {
            None => has_claim(h),
            Some(s) => matches!(mean_range(s), Some(Err(()))),
        }),
        _ => vec![],
    }
}

/// A listed stratum that no input of the role that reads it names: confirmation for a
/// hypothesis, selection for a trigger.
fn hypothesis_strata(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let Some(inputs) = list(spec, "inputs") else {
        return vec![];
    };
    let reader = if pat.starts_with("mutations.") {
        "selection"
    } else {
        "confirmation"
    };
    let held: Vec<&str> = inputs
        .iter()
        .filter(|i| role(i) == Some(reader))
        .filter_map(|i| i.get("stratum")?.as_str())
        .collect();
    flag(spec, pat, |v| {
        v.as_str().is_some_and(|s| !held.contains(&s))
    })
}

fn share_in_range(x: f64) -> bool {
    x > 0.0 && x <= 1.0
}

/// The split of a confirmatory study's level, over the hypotheses with a claim (E-CNF-006
/// reports the others):
/// - `<h>.alpha_share`: absent, or outside (0, 1].
/// - `question.hypotheses`: every share is in (0, 1], and they do not sum to 1. The sum may
///   miss 1 by 1e-9 for rounding: 0.7 + 0.2 + 0.1 is 0.9999999999999999.
fn alpha_shares(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    if pat.ends_with(".alpha_share") {
        return children(spec, pat)
            .into_iter()
            .filter(|(_, h, share)| {
                has_claim(h) && share.is_none_or(|s| s.as_f64().is_some_and(|x| !share_in_range(x)))
            })
            .map(|(p, _, _)| hit(p))
            .collect();
    }
    let mut out = vec![];
    for (path, hypotheses) in nodes(spec, pat) {
        let Some(hypotheses) = hypotheses.as_array() else {
            continue;
        };
        let shares: Option<Vec<f64>> = hypotheses
            .iter()
            .filter(|h| has_claim(h))
            .map(|h| {
                h.get("alpha_share")?
                    .as_f64()
                    .filter(|x| share_in_range(*x))
            })
            .collect();
        let Some(sum) = shares
            .filter(|s| !s.is_empty())
            .map(|s| s.iter().sum::<f64>())
        else {
            continue;
        };
        if (sum - 1.0).abs() > 1e-9 {
            out.push(Hit {
                path,
                detail: Some(format!("The shares sum to {sum}.")),
            });
        }
    }
    out
}

// ---- basis ----

/// A declared value that takes a basis, and the entry that names it.
#[derive(Debug, Clone, PartialEq)]
pub struct BasisValue {
    /// The path an entry's `of` names: `question.hypotheses.<id>.claim`, `design.power`.
    pub of: String,
    /// Where the value sits, as a diagnostic prints it: `question.hypotheses[0].claim`.
    pub at: String,
    /// The value as the spec holds it.
    pub value: Value,
    /// The first entry of `basis` whose `of` names it.
    pub entry: Option<BasisEntry>,
}

/// The keys of an entry, as written, without `of`. A kind, source or date that is absent or no
/// string reads as "".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BasisEntry {
    pub kind: String,
    pub source: String,
    pub date: String,
    /// The study a `data` entry names, and its hypothesis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hypothesis: Option<String>,
}

/// The rule check whose targets are the paths that take a basis.
const BASIS_STATED: &str = "basis-stated";

/// The values of `spec` that take a basis, in the order of the rule data, each path once.
pub fn basis_values(spec: &Value) -> Vec<BasisValue> {
    (super::builtin().iter())
        .filter(|r| matches!(&r.check, Check::Named(n) if n == BASIS_STATED))
        .flat_map(|r| basis_at(spec, &r.path))
        .collect()
}

/// The values at the target path `pat` that take a basis, each path once.
fn basis_at(spec: &Value, pat: &str) -> Vec<BasisValue> {
    let mut out: Vec<BasisValue> = vec![];
    for (at, parent, value) in with_parent(spec, pat) {
        let Some(of) = basis_path(pat, parent, value) else {
            continue;
        };
        if out.iter().any(|b| b.of == of) {
            continue;
        }
        let entry = (list(spec, "basis").into_iter().flatten())
            .find(|e| e.get("of").and_then(Value::as_str) == Some(&of))
            .map(|e| {
                let text = |key| Some(e.get(key)?.as_str()?.to_string());
                BasisEntry {
                    kind: text("kind").unwrap_or_default(),
                    source: text("source").unwrap_or_default(),
                    date: text("date").unwrap_or_default(),
                    from: text("from"),
                    hypothesis: text("hypothesis"),
                }
            });
        out.push(BasisValue {
            of,
            at,
            value: value.clone(),
            entry,
        });
    }
    out
}

/// The path that names `value` in an entry; `None` for a value that takes no basis. A
/// hypothesis needs a claim, and an id that is well formed and safe to print.
fn basis_path(pat: &str, parent: &Value, value: &Value) -> Option<String> {
    const HYPOTHESES: &str = "question.hypotheses";
    let Some(leaf) = pat
        .strip_prefix(HYPOTHESES)
        .and_then(|p| p.strip_prefix("[*]."))
    else {
        return Some(pat.to_string());
    };
    let id = parent.get("id")?.as_str()?;
    let named = has_format("question.hypotheses[*].id", id)
        && crate::scan::scan_str(id, crate::scan::builtin()).is_empty();
    let taken = leaf != "statistic" || value.get("mean").is_some();
    (has_claim(parent) && named && taken).then(|| format!("{HYPOTHESES}.{id}.{leaf}"))
}

/// A value with no entry, or whose entry has the kind `none`.
fn basis_stated(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    basis_at(spec, pat)
        .into_iter()
        .filter_map(|b| {
            let detail = match b.entry {
                None => format!("No entry names {}.", b.of),
                Some(e) if e.kind == "none" => format!("The entry for {} has kind none.", b.of),
                Some(_) => return None,
            };
            Some(at(&b.at, detail))
        })
        .collect()
}

/// A key of an entry that is not well formed; the generic targets of the rule judge the rest.
/// The entry's own text is never printed.
fn basis_entry(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    fn kind(e: &Value) -> Option<&str> {
        e.get("kind")?.as_str()
    }
    // `from` and `hypothesis` each need the kind `data` and the other.
    let lent = |other: &str| {
        flag_child(spec, pat, |e, v| {
            v.is_some() && (kind(e).is_some_and(|k| k != "data") || e.get(other).is_none())
        })
    };
    match pat.rsplit_once('.').map_or(pat, |(_, leaf)| leaf) {
        "of" => {
            let taken: Vec<String> = basis_values(spec).into_iter().map(|b| b.of).collect();
            let detail = format!("This plan takes a basis for: {}.", taken.join(", "));
            flag(spec, pat, |v| {
                v.as_str().is_some_and(|of| !taken.iter().any(|t| t == of))
            })
            .into_iter()
            .map(|h| at(&h.path, detail.clone()))
            .collect()
        }
        "source" => flag_child(spec, pat, |e, v| {
            let blank = v.is_none_or(|v| v.as_str().is_some_and(|s| s.trim().is_empty()));
            blank && matches!(kind(e), Some("published" | "data" | "argument"))
        }),
        "date" => flag(spec, pat, |v| v.as_str().is_some_and(|d| !is_date(d))),
        "from" => lent("hypothesis"),
        "hypothesis" => lent("from"),
        _ => vec![],
    }
}

/// A calendar date with no time, as the TOML reader reads one.
fn is_date(text: &str) -> bool {
    (text.parse::<toml::value::Datetime>())
        .is_ok_and(|d| d.date.is_some() && d.time.is_none() && d.offset.is_none())
}

// ---- scope ----

fn budget_present(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let keys = ["cpu_hours", "wall_hours", "money_usd"];
    flag(spec, pat, |v| {
        let Some(budget) = v.as_object() else {
            return false;
        };
        let value = |k: &&str| budget.get(*k);
        let mistyped = keys.iter().filter_map(value).any(|x| !x.is_number());
        let set = keys
            .iter()
            .filter_map(value)
            .any(|x| x.as_f64().is_some_and(|x| x > 0.0));
        !mistyped && !set
    })
}

/// The `when` that runs a follow-on whatever the result.
const DONE: &str = "done";

/// A `follow_on` array is empty under route follow-on, or a `when` is neither `done` nor
/// `<id>.pass` or `<id>.fail` for a hypothesis with a claim.
fn route_valid(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let claimed: Vec<&str> = nodes(spec, "question.hypotheses[*]")
        .into_iter()
        .filter(|(_, h)| has_claim(h))
        .filter_map(|(_, h)| h.get("id")?.as_str())
        .collect();
    let follow = text(spec, "scope.end_of_run.route") == Some("follow-on");
    let whens = pat.ends_with("[*].when");
    flag(spec, pat, |v| match v {
        Value::Array(a) => !whens && follow && a.is_empty(),
        Value::String(w) => {
            whens
                && w != DONE
                && !matches!(w.rsplit_once('.'), Some((id, "pass" | "fail")) if claimed.contains(&id))
        }
        _ => false,
    })
}

fn isolation_reachable(spec: &Value, ctx: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| {
        v.as_f64()
            .is_some_and(|x| x > f64::from(ctx.machine_max_level))
    })
}

// ---- mutations ----

/// E-MUT-001: a cap above 2, or below 1 when a declared trigger can spawn children.
fn depth_cap(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let spawns = has_declared_triggers(spec);
    flag(spec, pat, |v| {
        v.as_f64().is_some_and(|x| x > 2.0 || (spawns && x < 1.0))
    })
}

fn seed_sets_disjoint(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    flag(spec, pat, |v| {
        let seed = |k: &str| v.get(k).and_then(Value::as_str);
        matches!((seed("spawn"), seed("report")),
            (Some(a), Some(b)) if a.starts_with(b) || b.starts_with(a))
    })
}

/// The old trigger shape names a `metric` and no claim.
fn is_legacy(trigger: &Value) -> bool {
    trigger.get("metric").is_some()
}

/// Some trigger has the declared shape. A legacy trigger is inert, and E-MUT-003 refuses it.
fn has_declared_triggers(spec: &Value) -> bool {
    (nodes(spec, "mutations.triggers[*]").iter()).any(|(_, t)| t.is_object() && !is_legacy(t))
}

/// E-MUT-003. At `mutations.triggers[*]`: a trigger with the old shape. At
/// `mutations.triggers[*].outcome`: no listed outcome id.
fn trigger_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    if pat.ends_with(".outcome") {
        if list(spec, "outcomes").is_none() {
            return vec![];
        }
        let outcomes = texts(spec, "outcomes[*].id");
        return flag(spec, pat, |v| {
            v.as_str().is_some_and(|m| !outcomes.contains(&m))
        });
    }
    (nodes(spec, pat).into_iter())
        .filter(|(_, t)| is_legacy(t))
        .map(|(path, _)| Hit {
            path,
            detail: Some(
                "This trigger names a metric. Declare outcome, contrast, claim, statistic and spawns instead."
                    .into(),
            ),
        })
        .collect()
}

/// E-MUT-004: a spawn operator no `mutations.operators` entry names. With no operator list,
/// the type rule reports that.
fn spawn_operator_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    if list(spec, "mutations.operators").is_none() {
        return vec![];
    }
    let names = texts(spec, "mutations.operators[*].name");
    flag(spec, pat, |v| {
        v.as_str().is_some_and(|o| !names.contains(&o))
    })
}

/// E-MUT-006: an `acts_on` that is no declared condition, or is `selected` with no selection
/// stage. With no declared condition id, `non-empty` reports that.
fn acts_on_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let declared = texts(spec, "design.conditions[*].id");
    let staged = val(spec, "design.selection").is_some();
    if declared.is_empty() {
        return vec![];
    }
    flag(spec, pat, |v| {
        v.as_str()
            .is_some_and(|c| !(declared.contains(&c) || (staged && c == SELECTED)))
    })
}

/// `v` as a spawn value: a number or a text. `None` for anything else.
fn scalar(v: &Value) -> Option<Scalar> {
    Scalar::deserialize(v).ok()
}

/// Whether `v` is a value `op` accepts: an enum value is a scalar that shows as a member of its
/// range does (`schedule::shown`: 64 and 64.0 are one value), an int value a whole number in
/// `[lo, hi]`, a float value a number in `[lo, hi]`. `None` when the operator is unreadable:
/// the type and range rules report that.
fn fits(op: &Value, v: &Value) -> Option<bool> {
    let range = op.get("range")?.as_array()?;
    let kind = op.get("type")?.as_str()?;
    if kind == "enum" {
        let shown = |v: &Value| scalar(v).map(|x| schedule::shown(&x));
        let want = shown(v);
        return Some(want.is_some() && range.iter().any(|r| shown(r) == want));
    }
    let [lo, hi] = range.as_slice() else {
        return None;
    };
    let span = lo.as_f64()?..=hi.as_f64()?;
    let typed = match kind {
        "int" => v.is_i64() || v.is_u64(),
        "float" => v.is_number(),
        _ => return None,
    };
    Some(typed && v.as_f64().is_some_and(|x| span.contains(&x)))
}

/// Each spawn under `pat` with its path, its declared operator and its values. A spawn with no
/// declared operator is E-MUT-004's; one with mistyped values, the type rule's.
fn spawns<'a>(spec: &'a Value, pat: &str) -> Vec<(String, &'a Value, &'a Vec<Value>)> {
    let operators = nodes(spec, "mutations.operators[*]");
    let operator = |spawn: &Value| {
        let named = spawn.get("operator")?.as_str()?;
        (operators.iter())
            .map(|(_, o)| *o)
            .find(|o| o.get("name").and_then(Value::as_str) == Some(named))
    };
    (nodes(spec, pat).into_iter())
        .filter_map(|(path, spawn)| {
            Some((path, operator(spawn)?, spawn.get("values")?.as_array()?))
        })
        .collect()
}

/// E-MUT-005: a spawn value its operator does not accept (see `fits`).
fn spawn_value_fits(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    let mut out = vec![];
    for (spawn_path, op, values) in spawns(spec, pat.strip_suffix(".values[*]").unwrap_or(pat)) {
        out.extend(
            (values.iter().enumerate())
                .filter(|(_, v)| fits(op, v) == Some(false))
                .map(|(i, _)| hit(format!("{spawn_path}.values[{i}]"))),
        );
    }
    out
}

/// E-MUT-007: triggers, and no selection input. With no input list, the type rule reports that.
fn triggers_need_selection(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    match list(spec, "inputs") {
        Some(inputs)
            if has_declared_triggers(spec)
                && !inputs.iter().any(|i| role(i) == Some("selection")) =>
        {
            flag(spec, pat, Value::is_array)
        }
        _ => vec![],
    }
}

/// E-MUT-008, under a confirmatory mode: a declared trigger.
fn triggers_declared(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    if has_declared_triggers(spec) {
        flag(spec, pat, Value::is_array)
    } else {
        vec![]
    }
}

/// W-MUT-001: a spawn value whose child an earlier value declares, in the same trigger or an
/// earlier one. The child id is the identity (`schedule::child_id`): its condition, operator
/// and value, with equal numbers one value.
fn child_declared_once(spec: &Value, _: &CheckCtx, _: &str) -> Vec<Hit> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for (spawn_path, op, values) in spawns(spec, "mutations.triggers[*].spawns[*]") {
        let text = |key: &str| op.get(key).and_then(Value::as_str);
        let (Some(name), Some(parent)) = (text("name"), text("acts_on")) else {
            continue;
        };
        for (k, v) in values.iter().enumerate() {
            let Some(v) = scalar(v) else { continue };
            if !seen.insert(schedule::child_id(parent, name, &v)) {
                out.push(hit(format!("{spawn_path}.values[{k}]")));
            }
        }
    }
    out
}

// ---- secrets ----

/// One hit per finding at `path`. The detail names the kind, never the text.
fn secret_hits(path: &str, text: &str) -> Vec<Hit> {
    crate::scan::scan_str(text, crate::scan::builtin())
        .into_iter()
        .map(|kind| Hit {
            path: path.to_string(),
            detail: Some(format!("Kind: {kind}.")),
        })
        .collect()
}

fn secret_scan(spec: &Value, _: &CheckCtx, pat: &str) -> Vec<Hit> {
    nodes(spec, pat)
        .into_iter()
        .filter_map(|(p, v)| Some((p, v.as_str()?)))
        .flat_map(|(p, s)| secret_hits(&p, s))
        .collect()
}

/// Each line from its first `#` on, at `line N`. The frozen copy keeps comments. A `#` inside
/// a string can only repeat a report of a value `secret_scan` already flags.
fn comment_scan(_: &Value, ctx: &CheckCtx, _: &str) -> Vec<Hit> {
    ctx.spec_text
        .lines()
        .enumerate()
        .filter_map(|(i, l)| Some((i + 1, &l[l.find('#')?..])))
        .flat_map(|(n, comment)| secret_hits(&format!("line {n}"), comment))
        .collect()
}
