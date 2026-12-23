//! The `basis` list of a spec (0030): its keys, the values that take an entry, its two rules.
mod common;

use ignorarium::rules::{self, CheckCtx};
use serde_json::{Value, json};
use tempfile::TempDir;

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
