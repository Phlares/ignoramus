//! The `basis` list of a spec (0030): its keys, the values that take an entry, its two rules.
mod common;

use ignorarium::rules::{self, CheckCtx};
use ignorarium::spec::model::Spec;
use serde_json::{Value, json};
use tempfile::TempDir;

const CLAIM: &str = "question.hypotheses.H1.claim";
const AT: &str = "question.hypotheses.H1.power_at";
const RANGE: &str = "question.hypotheses.H1.statistic";
const POWER: &str = "design.power";

/// The template as a confirmatory plan whose one hypothesis claims a mean below 0.
fn plan() -> Value {
    let mut v = ignorarium::spec::load("../../templates/numeric-ablation.toml".as_ref())
        .unwrap()
        .value;
    v["study"]["mode"] = json!("confirmatory");
    let h = &mut v["question"]["hypotheses"][0];
    h["claim"] = json!({ "below": 0.0 });
    h["statistic"] = json!({ "mean": [-50.0, 50.0] });
    h["power_at"] = json!(-30.0);
    v
}

/// A well-formed entry; the kind `none` has an empty source.
fn entry(of: &str, kind: &str) -> Value {
    let source = if kind == "none" { "" } else { "A reason." };
    json!({ "of": of, "kind": kind, "source": source, "date": "2026-10-29" })
}

fn with(mut plan: Value, entries: Vec<Value>) -> Value {
    plan["basis"] = json!(entries);
    plan
}

/// `(path, problem)` of each diagnostic of `spec` with `code`, in an empty box.
fn found(spec: &Value, code: &str) -> Vec<(String, String)> {
    let dir = TempDir::new().unwrap();
    let (_, _, diags) = rules::check_all(spec, rules::builtin(), &CheckCtx::empty(dir.path()));
    (diags.into_iter())
        .filter(|d| d.code == code)
        .map(|d| (d.path, d.problem))
        .collect()
}

#[test]
fn the_list_and_its_six_keys_are_known() {
    let mut e = entry(POWER, "data");
    e["from"] = json!("my-pilot");
    e["hypothesis"] = json!("H1");
    let spec = with(plan(), vec![e]);
    assert_eq!(found(&spec, "E-KEY-001"), []);
    assert_eq!(found(&spec, "E-TYP-001"), []);
}

#[test]
fn a_key_the_list_does_not_define_is_refused() {
    let mut e = entry(POWER, "argument");
    e["because"] = json!("x");
    let paths: Vec<String> = (found(&with(plan(), vec![e]), "E-KEY-001").into_iter())
        .map(|(p, _)| p)
        .collect();
    assert_eq!(paths, ["basis[0].because"]);
}

#[test]
fn an_entry_may_stand_between_two_hypotheses() {
    let text = "[question]\n[[question.hypotheses]]\nid = \"H1\"\n[[basis]]\nof = \"design.power\"\n\
                kind = \"none\"\ndate = 2026-10-29\n[[question.hypotheses]]\nid = \"H2\"\n";
    let v = ignorarium::spec::parse(text.as_bytes()).unwrap().value;
    assert_eq!(v["question"]["hypotheses"].as_array().unwrap().len(), 2);
    assert_eq!(v["basis"][0]["date"], "2026-10-29");
}

fn ofs(spec: &Value) -> Vec<String> {
    (rules::basis_values(spec).into_iter())
        .map(|b| b.of)
        .collect()
}

#[test]
fn a_mean_claim_takes_four_bases() {
    let all = rules::basis_values(&plan());
    assert_eq!(ofs(&plan()), [CLAIM, AT, RANGE, POWER]);
    assert_eq!(all[0].at, "question.hypotheses[0].claim");
    assert_eq!(all[0].value, json!({ "below": 0.0 }));
    assert_eq!(all[3].at, "design.power");
    assert!(all.iter().all(|b| b.entry.is_none()));
}

#[test]
fn a_quantile_takes_no_basis_and_a_hypothesis_with_no_claim_takes_none() {
    let mut q = plan();
    q["question"]["hypotheses"][0]["statistic"] = json!({ "quantile": 0.5 });
    assert_eq!(ofs(&q), [CLAIM, AT, POWER]);
    let mut d = plan();
    let h = d["question"]["hypotheses"][0].as_object_mut().unwrap();
    h.remove("claim");
    assert_eq!(ofs(&d), [POWER]);
}

#[test]
fn an_id_that_is_repeated_or_malformed_gives_no_second_path() {
    let mut twice = plan();
    let h = twice["question"]["hypotheses"][0].clone();
    let list = twice["question"]["hypotheses"].as_array_mut().unwrap();
    list.push(h);
    assert_eq!(ofs(&twice), [CLAIM, AT, RANGE, POWER]);
    assert_eq!(found(&twice, "E-UNQ-001").len(), 1);
    let mut dotted = plan();
    dotted["question"]["hypotheses"][0]["id"] = json!("a.b");
    assert_eq!(ofs(&dotted), [POWER]);
    assert_eq!(found(&dotted, "E-FMT-001").len(), 1);
}

#[test]
fn the_entry_that_names_a_value_is_read_as_written() {
    let spec = with(plan(), vec![entry(CLAIM, "none"), entry(CLAIM, "argument")]);
    let got = rules::basis_values(&spec)[0].entry.clone().unwrap();
    assert_eq!(
        (got.kind.as_str(), got.source.as_str(), got.date.as_str()),
        ("none", "", "2026-10-29")
    );
}

#[test]
fn each_value_with_no_basis_warns_once() {
    let w = found(&plan(), "W-BAS-001");
    let paths: Vec<&str> = w.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "question.hypotheses[0].claim",
            "question.hypotheses[0].power_at",
            "question.hypotheses[0].statistic",
            "design.power"
        ]
    );
    let want =
        format!("A design value has no basis, or its basis is none. No entry names {CLAIM}.");
    assert_eq!(w[0].1, want);
}

#[test]
fn none_warns_and_the_three_other_kinds_do_not() {
    let all = |kind: &str| {
        let entries = [CLAIM, AT, RANGE, POWER].map(|of| entry(of, kind));
        with(plan(), entries.to_vec())
    };
    let w = found(&all("none"), "W-BAS-001");
    assert_eq!(w.len(), 4);
    assert!(
        (w[3].1).ends_with("The entry for design.power has kind none."),
        "{}",
        w[3].1
    );
    for kind in ["published", "data", "argument"] {
        assert_eq!(found(&all(kind), "W-BAS-001"), [], "{kind}");
    }
}

#[test]
fn an_exploratory_plan_never_warns() {
    let mut e = plan();
    e["study"]["mode"] = json!("exploratory");
    assert_eq!(found(&e, "W-BAS-001"), []);
    assert_eq!(ofs(&e), [CLAIM, AT, RANGE, POWER]);
}

#[test]
fn a_power_the_default_fills_still_takes_a_basis() {
    let mut p = plan();
    p["design"].as_object_mut().unwrap().remove("power");
    let warns =
        |spec: &Value| (found(spec, "W-BAS-001").iter()).any(|(path, _)| path == "design.power");
    assert!(warns(&p));
    assert!(!warns(&with(p, vec![entry(POWER, "argument")])));
}

#[test]
fn the_rule_data_lists_the_paths() {
    let paths: Vec<&str> = (rules::builtin().iter())
        .filter(|r| r.code == "W-BAS-001")
        .map(|r| r.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "question.hypotheses[*].claim",
            "question.hypotheses[*].power_at",
            "question.hypotheses[*].statistic",
            "design.power"
        ]
    );
}

#[test]
fn an_id_the_secret_scan_flags_gives_no_path_and_is_not_printed() {
    let mut p = plan();
    let id = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    p["question"]["hypotheses"][0]["id"] = json!(id);
    assert_eq!(found(&p, "E-FMT-001"), []);
    assert_eq!(ofs(&p), [POWER]);
    let w = found(&p, "W-BAS-001");
    assert!(w.iter().all(|(_, problem)| !problem.contains(&id)), "{w:?}");
}

fn without(mut e: Value, key: &str) -> Value {
    e.as_object_mut().unwrap().remove(key);
    e
}
fn having(mut e: Value, key: &str, v: Value) -> Value {
    e[key] = v;
    e
}
/// An entry for `design.power` of kind `kind`, with `from` and `hypothesis`.
fn lent(kind: &str, from: &str) -> Value {
    having(
        having(entry(POWER, kind), "from", json!(from)),
        "hypothesis",
        json!("H1"),
    )
}

/// `(what, entries, the E-BAS-001 paths)`.
fn cases() -> Vec<(&'static str, Vec<Value>, Vec<&'static str>)> {
    let arg = || entry(POWER, "argument");
    vec![
        ("well formed", vec![arg()], vec![]),
        (
            "each kind",
            vec![
                entry(CLAIM, "published"),
                entry(AT, "data"),
                entry(RANGE, "argument"),
                entry(POWER, "none"),
            ],
            vec![],
        ),
        (
            "no such path",
            vec![entry("design.powr", "argument")],
            vec!["basis[0].of"],
        ),
        (
            "an index path",
            vec![entry("question.hypotheses[0].claim", "argument")],
            vec!["basis[0].of"],
        ),
        (
            "two for one value",
            vec![arg(), entry(POWER, "none")],
            vec!["basis[1].of"],
        ),
        ("no of", vec![without(arg(), "of")], vec!["basis[0].of"]),
        (
            "no kind",
            vec![without(arg(), "kind")],
            vec!["basis[0].kind"],
        ),
        (
            "a kind outside the list",
            vec![having(arg(), "kind", json!("guess"))],
            vec!["basis[0].kind"],
        ),
        (
            "a blank source",
            vec![having(arg(), "source", json!(" "))],
            vec!["basis[0].source"],
        ),
        (
            "no source",
            vec![without(arg(), "source")],
            vec!["basis[0].source"],
        ),
        (
            "none with no source",
            vec![without(entry(POWER, "none"), "source")],
            vec![],
        ),
        (
            "no date",
            vec![without(arg(), "date")],
            vec!["basis[0].date"],
        ),
        (
            "a date with a time",
            vec![having(arg(), "date", json!("2026-10-29T07:32:00"))],
            vec!["basis[0].date"],
        ),
        (
            "30 February",
            vec![having(arg(), "date", json!("2026-02-30"))],
            vec!["basis[0].date"],
        ),
        (
            "a date in words",
            vec![having(arg(), "date", json!("29 October 2026"))],
            vec!["basis[0].date"],
        ),
        (
            "from and hypothesis beside argument",
            vec![lent("argument", "my-pilot")],
            vec!["basis[0].from", "basis[0].hypothesis"],
        ),
        (
            "from alone",
            vec![without(lent("data", "my-pilot"), "hypothesis")],
            vec!["basis[0].from"],
        ),
        (
            "hypothesis alone",
            vec![without(lent("data", "my-pilot"), "from")],
            vec!["basis[0].hypothesis"],
        ),
        (
            "from and hypothesis with data",
            vec![lent("data", "my-pilot")],
            vec![],
        ),
        (
            "hypothesis is no id",
            vec![having(lent("data", "my-pilot"), "hypothesis", json!(""))],
            vec!["basis[0].hypothesis"],
        ),
        (
            "from is no study id",
            vec![lent("data", "My Pilot")],
            vec!["basis[0].from"],
        ),
    ]
}

#[test]
fn an_entry_that_is_not_well_formed_is_an_error() {
    for (what, entries, want) in cases() {
        let mut got: Vec<String> = found(&with(plan(), entries), "E-BAS-001")
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        got.sort();
        assert_eq!(got, want, "{what}");
    }
}

#[test]
fn the_error_names_the_paths_the_plan_takes_and_not_the_entry() {
    let got = found(
        &with(plan(), vec![entry("sk-not-a-path", "argument")]),
        "E-BAS-001",
    );
    assert_eq!(
        got[0].1,
        format!(
            "A basis entry is not well formed. This plan takes a basis for: {CLAIM}, {AT}, {RANGE}, {POWER}."
        )
    );
}
#[test]
fn a_from_that_names_an_unfinished_study_is_no_fault_and_not_pending() {
    // The empty box holds no study `my-pilot` (spec 6.3, third point).
    let spec = with(plan(), vec![lent("data", "my-pilot")]);
    assert_eq!(found(&spec, "E-BAS-001"), []);
    assert!(
        found(&spec, "W-REF-001")
            .iter()
            .all(|(path, _)| !path.starts_with("basis"))
    );
}

#[test]
fn an_entry_for_a_hypothesis_with_no_claim_names_no_value() {
    let mut d = with(plan(), vec![entry(CLAIM, "argument")]);
    d["study"]["mode"] = json!("exploratory");
    assert_eq!(found(&d, "E-BAS-001"), []);
    d["question"]["hypotheses"][0]
        .as_object_mut()
        .unwrap()
        .remove("claim");
    assert_eq!(found(&d, "E-BAS-001").len(), 1);
}

#[test]
fn a_kind_of_the_wrong_type_is_the_type_rules_fault_only() {
    let mut x = entry(POWER, "argument");
    x["kind"] = json!(3);
    let spec = with(plan(), vec![x]);
    assert_eq!(found(&spec, "E-BAS-001"), []);
    assert_eq!(found(&spec, "E-TYP-001").len(), 1);
}

#[test]
fn a_plan_whose_entries_pass_the_rules_fits_the_model() {
    let data = having(lent("data", "my-pilot"), "of", json!(CLAIM));
    let spec = with(
        plan(),
        vec![
            data,
            entry(AT, "published"),
            entry(RANGE, "argument"),
            entry(POWER, "none"),
        ],
    );
    assert_eq!(found(&spec, "E-BAS-001"), []);
    assert_eq!(Spec::from_value(&spec).unwrap().basis.len(), 4);
}

#[test]
fn an_entry_for_a_power_the_default_fills_is_well_formed() {
    let mut p = plan();
    p["design"].as_object_mut().unwrap().remove("power");
    assert_eq!(
        found(&with(p, vec![entry(POWER, "argument")]), "E-BAS-001"),
        []
    );
}

#[test]
fn the_template_entry_passes_when_its_comment_marks_go() {
    let text = std::fs::read_to_string("../../templates/numeric-ablation.toml").unwrap();
    let on = ["[[basis]]", "of = ", "kind = ", "source = \"why", "date = "]
        .iter()
        .fold(common::with_claim(text.clone()), |t, k| {
            t.replace(&format!("# {k}"), k)
        });
    assert_ne!(on, common::with_claim(text));
    let spec = ignorarium::spec::parse(on.as_bytes()).unwrap().value;
    assert_eq!(spec["basis"].as_array().unwrap().len(), 1);
    assert_eq!(found(&spec, "E-BAS-001"), []);
    assert_eq!(found(&spec, "E-KEY-001"), []);
}
