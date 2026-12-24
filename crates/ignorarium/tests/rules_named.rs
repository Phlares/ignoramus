mod common;

use ignorarium::canon::sha256_hex;
use ignorarium::derived::{Carried, Instrument, Recheck};
use ignorarium::diag::{Diagnostic, Severity};
use ignorarium::prior::{NoPriorUse, PriorError, PriorUse, normalized_sha256};
use ignorarium::records;
use ignorarium::rules::{
    self, Borrowed, BoxRecords, CheckCtx, Lookup, Power, Rule, StratumInput, estimate_inputs,
};
use ignorarium::stream::Next;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

fn v0() -> &'static [Rule] {
    static RULES: std::sync::OnceLock<Vec<Rule>> = std::sync::OnceLock::new();
    RULES.get_or_init(|| rules::load("../../rules/v0.toml".as_ref()).unwrap())
}

fn spec_at(path: &str) -> Value {
    ignorarium::spec::load(Path::new(path)).unwrap().value
}

fn ctx(dir: &Path) -> CheckCtx {
    ctx_with(dir, Box::new(NoPriorUse))
}

fn ctx_with(dir: &Path, prior: Box<dyn PriorUse>) -> CheckCtx {
    CheckCtx {
        prior,
        records: Box::new(holding(pilot_estimates())),
        ..CheckCtx::empty(dir)
    }
}

/// The estimates of study `pilot`: a pooled one for each candidate of `ok()`'s selection
/// stage, as the pick, with variance 4 and icc 0.
fn pilot_estimates() -> Vec<Value> {
    vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.0)),
        common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 4.0, Some(0.0)),
    ]
}

/// A box whose study `pilot` has finished with `estimates`.
fn holding(estimates: Vec<Value>) -> common::Studies {
    common::Studies(vec![(
        "pilot",
        Ok(common::records_for("pilot", &common::finished(estimates))),
    )])
}

/// `ok()`'s context with another box.
fn with_box(dir: &Path, b: common::Studies) -> CheckCtx {
    CheckCtx {
        records: Box::new(b),
        ..ctx(dir)
    }
}

/// `d` without W-BAS-001: the tests of this file are about the other rules, and its plans
/// state no basis.
fn quiet(d: Vec<Diagnostic>) -> Vec<Diagnostic> {
    d.into_iter().filter(|x| x.code != "W-BAS-001").collect()
}

fn named(spec: &Value, dir: &Path) -> Vec<Diagnostic> {
    quiet(rules::check_named(spec, v0(), &ctx(dir)))
}

fn codes_paths(d: &[Diagnostic]) -> Vec<(&str, &str)> {
    d.iter()
        .map(|x| (x.code.as_str(), x.path.as_str()))
        .collect()
}

fn set(spec: &mut Value, ptr: &str, v: Option<Value>) {
    let (parent, key) = ptr.rsplit_once('/').unwrap();
    match (spec.pointer_mut(parent).unwrap(), v) {
        (Value::Object(m), Some(v)) => {
            m.insert(key.into(), v);
        }
        (Value::Object(m), None) => {
            m.remove(key).unwrap();
        }
        (Value::Array(a), Some(v)) => a[key.parse::<usize>().unwrap()] = v,
        _ => panic!("cannot apply {ptr}"),
    }
}

fn input(path: &str, role: &str, units: u64) -> Value {
    json!({
        "path": path, "sha256": "", "role": role, "stratum": "fiction", "units": units,
        "licence": { "spdx": "", "type": "unspecified", "source": "", "creators": [] }
    })
}

/// The template's calibration input, selection input `texts/s00.txt`, and `n` confirmation
/// inputs `texts/c<i>.txt`, each declaring `units` units. None of the files exist.
fn inputs(n: usize, units: u64) -> Value {
    let template = spec_at("../../templates/numeric-ablation.toml");
    let mut all = vec![
        template["inputs"][0].clone(),
        input("texts/s00.txt", "selection", units),
    ];
    all.extend((0..n).map(|i| input(&format!("texts/c{i:02}.txt"), "confirmation", units)));
    Value::Array(all)
}

/// The base plan's one hypothesis: the pick's paired value is below 0 in stratum `fiction`, by
/// the mean of each cluster, which lies in [-50, 50]. Power must hold at -30, with the sd and
/// icc of study `pilot`. It takes the whole level.
fn h1() -> Value {
    json!({
        "id": "H1", "statement": "", "rival": "", "outcome": "ppl-ratio",
        "contrast": { "selected": 1.0 }, "strata": ["fiction"],
        "claim": { "below": 0.0 }, "statistic": { "mean": [-50.0, 50.0] }, "power_at": -30.0,
        "estimates": { "from": "pilot" }, "alpha_share": 1.0
    })
}

/// Sizes `h1()` 1 below the margin, where the z floor decides: at sd 2, icc 0 and 5 units per
/// cluster a z-test needs 10 clusters. The narrower mean range keeps short the simulation that
/// follows a floor that passes.
fn near() -> Vec<Edit> {
    vec![
        hyp("power_at", j(json!(-1.0))),
        hyp("statistic", j(json!({ "mean": [-5.0, 5.0] }))),
    ]
}

/// `h1()` as `id`, with no claim: a descriptive hypothesis.
fn descriptive(id: &str) -> Value {
    let mut h = h1();
    h["id"] = json!(id);
    for k in ["claim", "statistic", "power_at", "estimates", "alpha_share"] {
        h.as_object_mut().unwrap().remove(k);
    }
    h
}

/// `h1()` as `H<i>` for each share, in order. The base plan's 35 clusters pass at each of these
/// shares: a share of 0.1 needs 22.
fn shared(shares: &[f64]) -> Vec<Edit> {
    let list: Vec<Value> = shares
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut h = h1();
            h["id"] = json!(format!("H{}", i + 1));
            h["alpha_share"] = json!(s);
            h
        })
        .collect();
    vec![("/question/hypotheses", j(json!(list)))]
}

/// Sets (or, with `None`, removes) a field of the first hypothesis.
fn hyp(field: &str, v: Option<Value>) -> Edit {
    let ptr = Box::leak(format!("/question/hypotheses/0/{field}").into_boxed_str());
    (ptr, v)
}

/// A confirmatory plan that passes every named check: 35 confirmation inputs of 5 units. At sd
/// 2 and icc 0 a cluster mean has sd 0.89; 30 below the margin, in a range of half-width 50,
/// each scores about -0.6, and the simulated test at the first stream level (0.005) and power
/// 0.8 needs 16 clusters (22 at a share of 0.1). A selection stage picks `arm-a` or `arm-b` on the selection
/// input, and the confirmation stage runs the pick, which `h1()` tests. Its code is not
/// `pilot`'s, and it declares a deviation from `pilot`.
fn ok() -> Value {
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    let edits = [
        ("/question/hypotheses", json!([h1()])),
        (
            "/design/conditions",
            json!([{ "id": "exact" }, { "id": "arm-a" }, { "id": "arm-b", "params": { "bits": 4 } }]),
        ),
        (
            "/design/selection",
            json!({ "metric": "ppl-ratio", "conditions": ["arm-a", "arm-b"], "rule": "best-mean" }),
        ),
        (
            "/design/confirmation",
            json!({ "conditions": ["selected"] }),
        ),
        ("/study/mode", json!("confirmatory")),
        ("/design/units_per_cluster", json!(5)),
        ("/inputs", inputs(35, 5)),
        ("/pins/deviations", json!([deviation("pilot")])),
    ];
    for (p, v) in edits {
        set(&mut s, p, Some(v));
    }
    s
}

type Edit = (&'static str, Option<Value>);

/// Removes the base plan's deviation.
const UNDECLARED: Edit = ("/pins/deviations", None);

/// A deviation from study `from`, made before the confirmation data were collected.
fn deviation(from: &str) -> Value {
    json!({
        "from": from, "reason": "The payload reads a newer tokenizer.",
        "timing": "before-collection"
    })
}

/// The model input `pilot` ran with (`common::instrument()`), as the plan declares it.
fn model_input() -> Value {
    json!({
        "path": "model/m.bin", "sha256": sha256_hex(common::MODEL), "role": "model",
        "licence": { "spdx": "", "type": "unspecified", "source": "", "creators": [] }
    })
}

/// `ok()` without its deviation, pinning `pilot`'s code: its payload (with the prefix), its
/// environment, and its one model input in place of the calibration input; then `extra`.
fn matched(extra: Vec<Edit>) -> Vec<Edit> {
    let i = common::instrument();
    and(
        vec![
            ("/pins/deviations", None),
            ("/pins/payload", j(json!(format!("sha256:{}", i.payload)))),
            ("/pins/environment", j(json!(i.environment))),
            ("/inputs/0", j(model_input())),
        ],
        extra,
    )
}

/// Edits on `ok()`, then the exact diagnostics (code, path) in rule-file order.
struct Fault {
    edits: Vec<Edit>,
    want: Vec<(&'static str, &'static str)>,
}

fn f(edits: Vec<Edit>, want: Vec<(&'static str, &'static str)>) -> Fault {
    Fault { edits, want }
}

fn j(v: Value) -> Option<Value> {
    Some(v)
}

/// Edits that turn on a follow-on route with these entries.
fn route(follow_on: Value) -> Vec<Edit> {
    vec![
        ("/scope/end_of_run/route", j(json!("follow-on"))),
        ("/scope/end_of_run/follow_on", j(follow_on)),
    ]
}

fn one(when: &str, spec: &str) -> Value {
    json!([{ "when": when, "spec": spec }])
}

/// `clusters` confirmation inputs that each give `upc` units.
fn power_edits(upc: u32, clusters: usize) -> Vec<Edit> {
    vec![
        ("/design/units_per_cluster", j(json!(upc))),
        ("/inputs", j(inputs(clusters, upc.into()))),
    ]
}

/// No selection stage: the confirmation stage runs `arm-a`, the hypothesis tests it, and
/// `extra` follows.
/// A declared trigger on the base plan's outcome and a candidate of its selection stage.
fn trigger() -> Value {
    json!({
        "id": "T1", "outcome": "ppl-ratio", "contrast": { "arm-a": 1.0 },
        "claim": { "below": 0.0 }, "statistic": { "quantile": 0.5 }, "threshold_e": 2.0,
        "spawns": [{ "operator": "window_tokens", "values": [64, 512] }],
    })
}

/// A trigger and the operator it spawns. A confirmatory spec may not have one, so the plan turns
/// exploratory; then `extra` follows.
fn triggered(extra: Vec<Edit>) -> Vec<Edit> {
    and(
        vec![
            ("/study/mode", j(json!("exploratory"))),
            UNDECLARED,
            (
                "/mutations/operators",
                j(operators("int", json!([64, 512]))),
            ),
            ("/mutations/triggers", j(json!([trigger()]))),
        ],
        extra,
    )
}

/// The one operator `trigger()` spawns, with a type and range.
fn operators(kind: &str, range: Value) -> Value {
    json!([{ "name": "window_tokens", "type": kind, "range": range, "acts_on": "arm-a" }])
}

/// The old trigger shape.
fn legacy() -> Edit {
    (
        "/mutations/triggers",
        j(json!([{ "id": "T0", "metric": "ppl-ratio", "threshold_e": 2.0 }])),
    )
}

/// The first trigger's one spawn lists `values`.
fn spawn_values(values: Value) -> Edit {
    ("/mutations/triggers/0/spawns/0/values", j(values))
}

/// The first trigger's contrast.
fn contrast(c: Value) -> Edit {
    ("/mutations/triggers/0/contrast", j(c))
}

/// Another trigger, spawning `values` of the same operator.
fn second_trigger(values: Value) -> Value {
    let mut t = trigger();
    t["id"] = json!("T2");
    t["spawns"] = json!([{ "operator": "window_tokens", "values": values }]);
    t
}

fn unstaged(extra: Vec<Edit>) -> Vec<Edit> {
    let mut e = vec![
        ("/design/selection", None),
        ("/design/confirmation/conditions", j(json!(["arm-a"]))),
        hyp("contrast", j(json!({ "arm-a": 1.0 }))),
    ];
    e.extend(extra);
    e
}

fn and(mut a: Vec<Edit>, b: Vec<Edit>) -> Vec<Edit> {
    a.extend(b);
    a
}

/// The bytes of the reserve files `texts/r<i>.txt` in `study_dir()`.
const RESERVES: [&[u8]; 2] = [b"reserve text zero", b"reserve text one"];

/// Reserve input `texts/r<i>.txt` of 5 units in `stratum`, pinned to its file.
fn reserve(i: usize, stratum: &str) -> Value {
    let mut r = input(&format!("texts/r{i:02}.txt"), "reserve", 5);
    r["sha256"] = json!(sha256_hex(RESERVES[i]));
    r["stratum"] = json!(stratum);
    r
}

/// `ok()`'s inputs, then `extra` from index 37.
fn plus(extra: &[Value]) -> Edit {
    let mut all = inputs(35, 5).as_array().unwrap().clone();
    all.extend_from_slice(extra);
    ("/inputs", j(Value::Array(all)))
}

/// The declared re-size.
fn resize() -> Edit {
    ("/design/resize", j(json!({ "rule": "blinded-once" })))
}

/// The declared re-size at a design power of 0.6. The power gate simulates the whole design,
/// whose re-size reads `h1()`'s effect of -30 as spread: with `ok()`'s 35 clusters, one reserve
/// cluster reaches 0.6, not 0.8.
fn resize_design() -> Vec<Edit> {
    vec![resize(), ("/design/power", j(json!(0.6)))]
}

/// `s` with `resize_design()`.
fn with_resize_design(s: &mut Value) {
    for (p, v) in resize_design() {
        set(s, p, v);
    }
}

/// `ok()` with `resize_design()` and one reserve input in `fiction`, which `h1()` claims, and
/// `extra`.
fn resized(extra: Vec<Edit>) -> Vec<Edit> {
    and(
        and(resize_design(), vec![plus(&[reserve(0, "fiction")])]),
        extra,
    )
}

/// An exploratory plan with `h1()` and the descriptive `P1`, no deviation, and `extra`.
fn exploring(extra: Vec<Edit>) -> Vec<Edit> {
    and(
        vec![
            ("/study/mode", j(json!("exploratory"))),
            ("/question/hypotheses", j(json!([h1(), descriptive("P1")]))),
            UNDECLARED,
        ],
        extra,
    )
}

/// Two clusters of 5 units, 0.1 below the margin, and one edit: small enough that the gate
/// fires if it computes.
fn guard(ptr: &'static str, v: Value) -> Vec<Edit> {
    let mut e = power_edits(5, 2);
    e.push(hyp("power_at", j(json!(-0.1))));
    e.push((ptr, j(v)));
    e
}

const POWER: (&str, &str) = ("E-CNF-002", "question.hypotheses[0]");
/// The first hypothesis takes estimates from a study whose code the plan does not pin.
const SAME: (&str, &str) = ("E-REF-003", "question.hypotheses[0].estimates");
/// The first deviation names a study the plan takes no estimates from.
const STRAY: (&str, &str) = ("E-REF-003", "pins.deviations[0].from");
/// The start of the problem the simulation states.
const SIM: &str = "The confirmation sample is too small. Simulated power ";

fn faults() -> Vec<Fault> {
    // Built at run time: the leak gate rejects a drive prefix written in a source file.
    let drive: &'static str = Box::leak(format!("{}:{}", 'C', "/Windows/x.txt").into_boxed_str());
    let pth = |p: &'static str| {
        f(
            vec![("/inputs/0/path", j(json!(p)))],
            vec![("E-PTH-001", "inputs[0].path")],
        )
    };
    vec![
        f(
            vec![("/pins/rule_base", j(json!("sha256:abc")))],
            vec![("E-HSH-002", "pins.rule_base")],
        ),
        f(
            vec![
                ("/study/mode", j(json!("exploratory"))),
                UNDECLARED,
                ("/study/label", j(json!("replicated"))),
            ],
            vec![("E-LBL-001", "study.label")],
        ),
        // A family on an exploratory study; in a confirmatory one the member checks read the
        // members the context loaded, here none, so E-FAM-002 fails closed (tests/family.rs
        // loads them). The base study's selection input has no file here, so E-FAM-003 refuses
        // the family at its root.
        f(
            vec![
                ("/study/mode", j(json!("exploratory"))),
                UNDECLARED,
                ("/study/label", j(json!("signal"))),
                ("/family", j(json!({ "members": ["spec/b.toml"] }))),
            ],
            vec![("E-FAM-001", "family")],
        ),
        f(
            vec![("/family", j(json!({ "members": ["spec/b.toml"] })))],
            vec![("E-FAM-002", "family.members[0]"), ("E-FAM-003", "family")],
        ),
        // power_at lies strictly on the claimed side, inside the mean range; a mistyped one is
        // the type rule's.
        f(
            vec![hyp("power_at", None)],
            vec![("E-CNF-001", "question.hypotheses[0].power_at")],
        ),
        f(
            vec![hyp("power_at", j(json!(0.0)))],
            vec![("E-CNF-001", "question.hypotheses[0].power_at")],
        ),
        f(
            vec![hyp("power_at", j(json!(-50.1)))],
            vec![("E-CNF-001", "question.hypotheses[0].power_at")],
        ),
        // At the end of the range E-CNF-001 accepts it; units below the range are clipped to
        // its end, so no cluster mean falls outside it.
        f(vec![hyp("power_at", j(json!(-50.0)))], vec![]),
        f(vec![hyp("power_at", j(json!("low")))], vec![]),
        // 9 clusters against the 16 the simulated test needs; 1 below the margin, 9 against
        // the z floor's 10.
        f(power_edits(5, 9), vec![POWER]),
        f(and(near(), power_edits(5, 9)), vec![POWER]),
        // Selection inputs do not count: 16 confirmation inputs pass, 15 do not.
        f(vec![("/inputs", j(inputs(15, 5)))], vec![POWER]),
        f(vec![("/inputs", j(inputs(16, 5)))], vec![]),
        // The sd and icc come from a finished study's estimates. A plan that takes none from
        // pilot declares a deviation from a study it takes no estimates from.
        f(
            vec![hyp("estimates", None)],
            vec![STRAY, ("E-CNF-003", "question.hypotheses[0].estimates")],
        ),
        f(
            vec![hyp("estimates", j(json!({ "from": "nobody" })))],
            vec![("W-REF-001", "question.hypotheses[0].estimates"), STRAY],
        ),
        f(
            vec![hyp("estimates", j(json!({ "from": "my-study" })))],
            vec![
                ("E-REF-002", "question.hypotheses[0].estimates.from"),
                STRAY,
            ],
        ),
        // A mistyped or malformed reference is the generic rules'; the deviation from pilot
        // then names a study the plan takes no estimates from.
        f(vec![hyp("estimates", j(json!("pilot")))], vec![STRAY]),
        f(vec![hyp("estimates", j(json!({})))], vec![STRAY]),
        f(
            vec![hyp("estimates", j(json!({ "from": "../pilot" })))],
            vec![STRAY],
        ),
        f(vec![hyp("estimates", j(json!({ "from": 3 })))], vec![STRAY]),
        // The plan pins the code of the study it takes estimates from, or declares a deviation
        // from it. `matched` pins pilot's code.
        f(matched(vec![]), vec![]),
        f(
            matched(vec![("/pins/payload", j(json!("ab".repeat(32))))]),
            vec![SAME],
        ),
        f(
            matched(vec![(
                "/pins/payload",
                j(json!(common::instrument().payload)),
            )]),
            vec![],
        ),
        f(
            matched(vec![(
                "/pins/payload",
                j(json!(format!(" sha256:{} ", common::instrument().payload))),
            )]),
            vec![],
        ),
        // An empty payload pin stands for the payload folder's hash; this root has no folder.
        f(matched(vec![("/pins/payload", j(json!("")))]), vec![SAME]),
        f(
            matched(vec![("/pins/environment", j(json!("")))]),
            vec![SAME],
        ),
        f(
            matched(vec![(
                "/pins/environment",
                j(json!(format!(
                    "sha256:{}",
                    common::instrument().environment
                ))),
            )]),
            vec![],
        ),
        f(
            matched(vec![("/inputs/0/role", j(json!("calibration")))]),
            vec![SAME],
        ),
        f(
            matched(vec![("/inputs/0/sha256", j(json!("")))]),
            vec![SAME],
        ),
        f(
            matched(vec![
                ("/pins/payload", j(json!(""))),
                ("/pins/deviations", j(json!([deviation("pilot")]))),
            ]),
            vec![],
        ),
        f(
            matched(vec![("/pins/deviations", j(json!([deviation("nobody")])))]),
            vec![STRAY],
        ),
        f(
            vec![("/pins/deviations/0/from", j(json!("nobody")))],
            vec![SAME, STRAY],
        ),
        f(
            vec![("/pins/deviations/0/from", j(json!("my-study")))],
            vec![SAME, STRAY],
        ),
        f(
            vec![(
                "/pins/deviations",
                j(json!([deviation("pilot"), deviation("nobody")])),
            )],
            vec![("E-REF-003", "pins.deviations[1].from")],
        ),
        // A deviation whose study is mistyped or no study id is the generic rules', and does
        // not cover pilot.
        f(vec![("/pins/deviations/0/from", j(json!(3)))], vec![SAME]),
        f(
            vec![("/pins/deviations/0/from", j(json!("Pilot")))],
            vec![SAME],
        ),
        // An exploratory plan takes no estimates, so it may declare no deviation, not even
        // from the study its hypothesis names.
        f(
            exploring(vec![("/pins/deviations", j(json!([deviation("pilot")])))]),
            vec![STRAY],
        ),
        // No confirmation input leaves the stratum with no data and the gate with no cluster.
        f(
            vec![("/inputs", j(inputs(0, 5)))],
            vec![
                ("E-CNF-004", "inputs"),
                ("E-HYP-002", "question.hypotheses[0].strata[0]"),
            ],
        ),
        // No selection or confirmation input: the schedule would be empty, in every mode.
        f(
            unstaged(vec![("/inputs", j(json!([inputs(0, 5)[0]])))]),
            vec![
                ("E-CNF-004", "inputs"),
                ("E-UNT-001", "inputs"),
                ("E-HYP-002", "question.hypotheses[0].strata[0]"),
            ],
        ),
        f(
            unstaged(vec![
                ("/study/mode", j(json!("exploratory"))),
                UNDECLARED,
                ("/inputs", j(json!([inputs(0, 5)[0]]))),
            ]),
            vec![
                ("E-UNT-001", "inputs"),
                ("E-HYP-002", "question.hypotheses[0].strata[0]"),
            ],
        ),
        // A selection or confirmation input declares its units; one without them is not counted.
        f(
            vec![("/inputs", j(inputs(36, 5))), ("/inputs/2/units", None)],
            vec![("E-UNT-001", "inputs[2].units")],
        ),
        f(
            vec![("/inputs/1/units", None)],
            vec![("E-UNT-001", "inputs[1].units")],
        ),
        // Calibration and model inputs need neither units nor a stratum.
        f(vec![("/inputs/0/role", j(json!("model")))], vec![]),
        // A stratum, when the design names strata.
        f(
            vec![("/inputs/2/stratum", j(json!("")))],
            vec![("E-UNT-001", "inputs[2].stratum")],
        ),
        f(
            vec![("/inputs/1/stratum", None)],
            vec![("E-UNT-001", "inputs[1].stratum")],
        ),
        f(
            vec![
                ("/design/stratum", j(json!(""))),
                ("/inputs/2/stratum", j(json!(""))),
            ],
            vec![],
        ),
        // 36 inputs of 50,001 units, each run twice or more: above the row cap.
        f(
            vec![
                ("/design/units_per_cluster", j(json!(50_001))),
                ("/inputs", j(inputs(35, 50_001))),
            ],
            vec![("E-UNT-002", "design.units_per_cluster")],
        ),
        f(
            vec![("/design/reference", j(json!("exakt")))],
            vec![("E-REF-001", "design.reference")],
        ),
        // The reference may be any condition. The pilot's values are paired with exact, so with
        // another reference none of its estimates is this contrast's. An empty condition list
        // is reported by non-empty alone.
        f(
            vec![
                ("/design/reference", j(json!("arm-a"))),
                ("/design/selection/conditions", j(json!(["exact", "arm-b"]))),
            ],
            vec![("E-CNF-003", "question.hypotheses[0].estimates")],
        ),
        f(vec![("/design/conditions", j(json!([])))], vec![]),
        f(
            vec![(
                "/design/conditions",
                j(
                    json!([{ "id": "exakt" }, 5, { "id": "arm-a" }, { "id": "arm-b", "params": { "bits": 4 } }]),
                ),
            )],
            vec![("E-REF-001", "design.reference")],
        ),
        // The stages: a stage needs a selection input, and a selection input a stage.
        f(
            vec![("/inputs/1/role", j(json!("confirmation")))],
            vec![("E-SEL-001", "design.selection")],
        ),
        f(
            unstaged(vec![("/mutations/triggers", j(json!([])))]),
            vec![("E-SEL-001", "inputs[1].role")],
        ),
        // A trigger reads selection data with no stage; either trigger shape counts.
        f(unstaged(triggered(vec![])), vec![]),
        // The old shape is refused by E-MUT-003, and it does not excuse the missing stage.
        f(
            unstaged(triggered(vec![legacy()])),
            vec![
                ("E-SEL-001", "inputs[1].role"),
                ("E-MUT-003", "mutations.triggers[0]"),
            ],
        ),
        // Two or more candidates, each a declared condition other than the reference.
        f(
            vec![("/design/selection/conditions", j(json!(["arm-a"])))],
            vec![("E-SEL-001", "design.selection.conditions")],
        ),
        f(
            vec![("/design/selection/conditions", j(json!(["exact", "arm-a"])))],
            vec![("E-SEL-001", "design.selection.conditions[0]")],
        ),
        f(
            vec![("/design/selection/conditions", j(json!(["arm-a", "arm-z"])))],
            vec![("E-SEL-001", "design.selection.conditions[1]")],
        ),
        f(
            vec![(
                "/design/selection/conditions",
                j(json!(["arm-a", "selected"])),
            )],
            vec![("E-SEL-001", "design.selection.conditions[1]")],
        ),
        f(
            vec![("/design/selection/metric", j(json!("nope")))],
            vec![("E-SEL-001", "design.selection.metric")],
        ),
        // `selected` needs a stage, in the confirmation stage and in a contrast; no condition
        // may take its name.
        f(
            vec![
                ("/design/selection", None),
                ("/inputs/1/role", j(json!("confirmation"))),
            ],
            vec![
                ("E-SEL-001", "design.confirmation.conditions[0]"),
                ("E-HYP-001", "question.hypotheses[0].contrast.selected"),
            ],
        ),
        f(
            vec![(
                "/design/conditions",
                j(
                    json!([{ "id": "exact" }, { "id": "arm-a" }, { "id": "arm-b", "params": { "bits": 4 } }, { "id": "selected" }]),
                ),
            )],
            vec![("E-SEL-001", "design.conditions[3].id")],
        ),
        // The confirmation stage runs declared conditions and the pick, never the reference.
        f(
            vec![(
                "/design/confirmation/conditions",
                j(json!(["selected", "arm-z"])),
            )],
            vec![("E-SEL-001", "design.confirmation.conditions[1]")],
        ),
        f(
            vec![(
                "/design/confirmation/conditions",
                j(json!(["exact", "selected"])),
            )],
            vec![("E-SEL-001", "design.confirmation.conditions[0]")],
        ),
        f(
            vec![(
                "/design/confirmation/conditions",
                j(json!(["arm-a", "selected"])),
            )],
            vec![],
        ),
        // A param is a string or a number.
        f(
            vec![("/design/conditions/2/params/bits", j(json!([4])))],
            vec![("E-TYP-001", "design.conditions[2].params.bits")],
        ),
        // A reference to a study is a param too: pending while the study is not in the box.
        f(
            vec![(
                "/design/conditions/2/params/bits",
                j(json!({ "from": "x" })),
            )],
            vec![("W-REF-001", "design.conditions[2].params.bits")],
        ),
        f(
            vec![(
                "/design/conditions/2/params/bits",
                j(json!({ "from": "x", "to": "y" })),
            )],
            vec![("E-TYP-001", "design.conditions[2].params.bits")],
        ),
        f(
            vec![("/design/conditions/2/params/bits", j(json!({ "from": 3 })))],
            vec![("E-TYP-001", "design.conditions[2].params.bits")],
        ),
        // A reference is frozen under its key, so the key must be one a diagnostic can print.
        f(
            vec![(
                "/design/conditions/2/params/Pasted Key",
                j(json!({ "from": "x" })),
            )],
            vec![("E-TYP-001", "design.conditions[2].params.<key>")],
        ),
        f(
            vec![("/design/conditions/2/params/bits", j(json!(true)))],
            vec![("E-TYP-001", "design.conditions[2].params.bits")],
        ),
        f(
            vec![("/design/conditions/2/params/Pasted Key", j(json!([])))],
            vec![("E-TYP-001", "design.conditions[2].params.<key>")],
        ),
        // Other params are another contrast, which the pilot did not measure.
        f(
            vec![
                ("/design/conditions/2/params/bits", j(json!("four"))),
                ("/design/conditions/1/params", j(json!({ "rate": 0.5 }))),
            ],
            vec![("E-CNF-003", "question.hypotheses[0].estimates")],
        ),
        // A confirmatory hypothesis needs a claim; the rules that size and split a claim skip
        // it. Without a claim it takes no estimates, so the deviation from pilot is stray.
        f(
            vec![hyp("claim", None)],
            vec![STRAY, ("E-CNF-006", "question.hypotheses[0].claim")],
        ),
        // A hypothesis names a listed outcome, and a contrast with non-zero weights.
        f(
            vec![hyp("outcome", j(json!("nope")))],
            vec![("E-HYP-001", "question.hypotheses[0].outcome")],
        ),
        f(
            vec![hyp("contrast", j(json!({})))],
            vec![("E-HYP-001", "question.hypotheses[0].contrast")],
        ),
        f(
            vec![hyp("contrast", j(json!({ "selected": 0.0 })))],
            vec![("E-HYP-001", "question.hypotheses[0].contrast.selected")],
        ),
        // Each term is a condition the confirmation stage runs: not an undeclared one, not a
        // candidate only the selection stage runs, and not the reference, which has no paired
        // value.
        f(
            vec![hyp(
                "contrast",
                j(json!({ "selected": 1.0, "arm-z": -1.0 })),
            )],
            vec![("E-HYP-001", "question.hypotheses[0].contrast.arm-z")],
        ),
        f(
            vec![hyp(
                "contrast",
                j(json!({ "arm-a": 1.0, "selected": -1.0 })),
            )],
            vec![("E-HYP-001", "question.hypotheses[0].contrast.arm-a")],
        ),
        f(
            vec![hyp("contrast", j(json!({ "exact": 1.0 })))],
            vec![("E-HYP-001", "question.hypotheses[0].contrast.exact")],
        ),
        // A well-formed contrast that the pilot did not measure has no estimate.
        f(
            vec![
                (
                    "/design/confirmation/conditions",
                    j(json!(["arm-a", "selected"])),
                ),
                hyp("contrast", j(json!({ "arm-a": 1.0, "selected": -1.0 }))),
            ],
            vec![("E-CNF-003", "question.hypotheses[0].estimates")],
        ),
        // A key from the spec is printed only when safe; a key with a dot is known-key's alone.
        f(
            vec![hyp(
                "contrast",
                j(json!({ "selected": 1.0, "Pasted Key": 1.0 })),
            )],
            vec![("E-HYP-001", "question.hypotheses[0].contrast.<key>")],
        ),
        f(
            vec![hyp("contrast", j(json!({ "selected": 1.0, "a.b": 0.0 })))],
            vec![],
        ),
        // An undeclared condition that the stage lists is the stage's fault, reported once.
        f(
            vec![
                (
                    "/design/confirmation/conditions",
                    j(json!(["selected", "arm-z"])),
                ),
                hyp("contrast", j(json!({ "selected": 1.0, "arm-z": -1.0 }))),
            ],
            vec![("E-SEL-001", "design.confirmation.conditions[1]")],
        ),
        // A mistyped weight is the type rule's.
        f(
            vec![hyp("contrast", j(json!({ "selected": "one" })))],
            vec![],
        ),
        // Each listed stratum has a confirmation input; a selection input does not count.
        f(
            vec![hyp("strata", j(json!(["fiction", "code"])))],
            vec![("E-HYP-002", "question.hypotheses[0].strata[1]")],
        ),
        f(
            vec![
                ("/inputs/1/stratum", j(json!("code"))),
                hyp("strata", j(json!(["code"]))),
            ],
            vec![("E-HYP-002", "question.hypotheses[0].strata[0]")],
        ),
        f(vec![hyp("strata", j(json!([])))], vec![]),
        f(vec![hyp("strata", None)], vec![]),
        // A claim is one of below, above or within [a, b] with a < b.
        f(
            vec![hyp("claim", j(json!({ "below": 0.0, "above": -1.0 })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({})))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({ "within": [2.0, 1.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({ "within": [1.0, 1.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({ "within": [1.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        // Exploratory, so no power_at must lie inside these claims.
        f(
            exploring(vec![hyp("claim", j(json!({ "within": [-2.0, 1.0] })))]),
            vec![],
        ),
        f(
            exploring(vec![hyp("claim", j(json!({ "above": -2.0 })))]),
            vec![],
        ),
        // A mean range is [lo, hi] with lo < hi, and every margin lies strictly inside it.
        f(
            vec![hyp("statistic", j(json!({ "mean": [5.0, 4.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        f(
            vec![hyp("statistic", j(json!({ "mean": [5.0, 5.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        f(
            vec![hyp("statistic", j(json!({ "mean": [-5.0, 0.0, 5.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        f(
            vec![hyp("claim", j(json!({ "below": 50.0 })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({ "above": -50.0 })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![hyp("claim", j(json!({ "within": [-60.0, 0.0] })))],
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(vec![hyp("claim", j(json!({ "below": 49.9 })))], vec![]),
        // A bad range is reported once, not again as margins outside it.
        f(
            vec![
                hyp("statistic", j(json!({ "mean": [5.0, 4.0] }))),
                hyp("claim", j(json!({ "below": 100.0 }))),
            ],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        // A quantile lies strictly between 0 and 1, and takes any margin (exploratory: the
        // gate would ask for about 100 clusters, since a share of 1 scores only 1/9 at q 0.9).
        f(
            vec![hyp("statistic", j(json!({ "quantile": 1.0 })))],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        f(
            vec![hyp("statistic", j(json!({ "quantile": 0.0 })))],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        f(
            exploring(vec![
                hyp("statistic", j(json!({ "quantile": 0.9 }))),
                hyp("claim", j(json!({ "below": 500.0 }))),
            ]),
            vec![],
        ),
        f(
            vec![hyp(
                "statistic",
                j(json!({ "quantile": 0.5, "mean": [0, 1] })),
            )],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        // A claim needs its statistic.
        f(
            vec![hyp("statistic", None)],
            vec![("E-HYP-003", "question.hypotheses[0].statistic")],
        ),
        // Mistyped values and unknown keys are the generic rules'.
        f(vec![hyp("claim", j(json!({ "below": "x" })))], vec![]),
        f(vec![hyp("claim", j(json!({ "near": 100.0 })))], vec![]),
        f(vec![hyp("statistic", j(json!({ "median": 2.0 })))], vec![]),
        f(
            vec![hyp("statistic", j(json!({ "mean": ["a", 1] })))],
            vec![],
        ),
        f(vec![("/question/hypotheses", j(json!([1])))], vec![STRAY]),
        // With no outcome list or no confirmation list, the generic rules report that.
        f(
            vec![("/outcomes", None)],
            vec![("E-SEL-001", "design.selection.metric")],
        ),
        f(vec![("/design/confirmation", None)], vec![]),
        // Confirmatory shares lie in (0, 1] and sum to 1.
        f(
            vec![hyp("alpha_share", j(json!(0.0)))],
            vec![("E-HYP-004", "question.hypotheses[0].alpha_share")],
        ),
        f(
            vec![hyp("alpha_share", j(json!(1.5)))],
            vec![("E-HYP-004", "question.hypotheses[0].alpha_share")],
        ),
        f(
            vec![hyp("alpha_share", None)],
            vec![("E-HYP-004", "question.hypotheses[0].alpha_share")],
        ),
        f(
            shared(&[0.5, 0.4]),
            vec![("E-HYP-004", "question.hypotheses")],
        ),
        f(
            shared(&[0.5, 0.6]),
            vec![("E-HYP-004", "question.hypotheses")],
        ),
        // 0.7 + 0.2 + 0.1 sums to 0.9999999999999999: 1 within rounding.
        f(shared(&[0.7, 0.2, 0.1]), vec![]),
        f(shared(&[0.5, 0.5]), vec![]),
        // A share out of range is reported once, not again in the sum.
        f(
            shared(&[0.0, 1.0, 0.5]),
            vec![("E-HYP-004", "question.hypotheses[0].alpha_share")],
        ),
        f(vec![hyp("alpha_share", j(json!("half")))], vec![]),
        // A hypothesis with no claim takes no share, and a share it has does not count.
        f(
            vec![("/question/hypotheses", j(json!([h1(), descriptive("P1")])))],
            vec![("E-CNF-006", "question.hypotheses[1].claim")],
        ),
        f(
            vec![
                ("/question/hypotheses", j(json!([h1(), descriptive("P1")]))),
                ("/question/hypotheses/1/alpha_share", j(json!(0.5))),
            ],
            vec![("E-CNF-006", "question.hypotheses[1].claim")],
        ),
        // `.pass` and `.fail` need a hypothesis with a claim; a malformed claim is still one.
        f(
            exploring(route(one("P1.pass", "f.toml"))),
            vec![("E-END-001", "scope.end_of_run.follow_on[0].when")],
        ),
        f(
            and(
                route(one("H1.pass", "f.toml")),
                vec![hyp("claim", j(json!({})))],
            ),
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        f(
            vec![
                ("/scope/budget/cpu_hours", j(json!(0.0))),
                ("/scope/budget/wall_hours", j(json!(0))),
                ("/scope/budget/money_usd", j(json!(0.0))),
            ],
            vec![("E-BUD-001", "scope.budget")],
        ),
        f(
            vec![
                ("/scope/budget/cpu_hours", None),
                ("/scope/budget/wall_hours", None),
                ("/scope/budget/money_usd", None),
            ],
            vec![("E-BUD-001", "scope.budget")],
        ),
        f(
            route(json!([])),
            vec![("E-END-001", "scope.end_of_run.follow_on")],
        ),
        f(
            route(one("H9.pass", "f.toml")),
            vec![("E-END-001", "scope.end_of_run.follow_on[0].when")],
        ),
        f(
            route(one("H1.maybe", "f.toml")),
            vec![("E-END-001", "scope.end_of_run.follow_on[0].when")],
        ),
        f(
            route(one("H1", "f.toml")),
            vec![("E-END-001", "scope.end_of_run.follow_on[0].when")],
        ),
        f(
            route(one(".pass", "f.toml")),
            vec![("E-END-001", "scope.end_of_run.follow_on[0].when")],
        ),
        f(
            route(one("H1.fail", "missing.toml")),
            vec![("E-END-002", "scope.end_of_run.follow_on[0].spec")],
        ),
        f(
            vec![("/mutations/depth_cap", j(json!(3)))],
            vec![("E-MUT-001", "mutations.depth_cap")],
        ),
        f(
            vec![("/mutations/seeds/report", j(json!("spawn/")))],
            vec![("E-MUT-002", "mutations.seeds")],
        ),
        f(
            vec![("/mutations/seeds/spawn", j(json!("report/x")))],
            vec![("E-MUT-002", "mutations.seeds")],
        ),
        f(
            vec![("/mutations/seeds/report", j(json!("spawn/x")))],
            vec![("E-MUT-002", "mutations.seeds")],
        ),
        f(
            triggered(vec![("/mutations/triggers/0/outcome", j(json!("nope")))]),
            vec![("E-MUT-003", "mutations.triggers[0].outcome")],
        ),
        f(
            triggered(vec![legacy()]),
            vec![("E-MUT-003", "mutations.triggers[0]")],
        ),
        // E-MUT-004: a spawn names a declared operator.
        f(
            triggered(vec![(
                "/mutations/triggers/0/spawns/0/operator",
                j(json!("nope")),
            )]),
            vec![("E-MUT-004", "mutations.triggers[0].spawns[0].operator")],
        ),
        // E-MUT-005: a value is a scalar of the operator's type, inside its range.
        f(triggered(vec![spawn_values(json!([64, 512]))]), vec![]),
        f(
            triggered(vec![spawn_values(json!([64, 100.5]))]),
            vec![("E-MUT-005", "mutations.triggers[0].spawns[0].values[1]")],
        ),
        f(
            triggered(vec![spawn_values(json!([63, 513]))]),
            vec![
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[0]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[1]"),
            ],
        ),
        f(
            triggered(vec![spawn_values(json!(["x", [64], { "a": 1 }, true]))]),
            vec![
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[0]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[1]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[2]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[3]"),
            ],
        ),
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("enum", json!([64, 128, "wide"]))),
                ),
                spawn_values(json!([128, "wide", 100, "narrow", [128]])),
            ]),
            vec![
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[2]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[3]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[4]"),
            ],
        ),
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("float", json!([0.5, 2.5]))),
                ),
                spawn_values(json!([0.5, 1, 2.5, 3.0, 0.25])),
            ]),
            vec![
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[3]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[4]"),
            ],
        ),
        // E-MUT-006: acts_on is a declared condition, or `selected` with a selection stage.
        f(
            triggered(vec![("/mutations/operators/0/acts_on", j(json!("arm-z")))]),
            vec![("E-MUT-006", "mutations.operators[0].acts_on")],
        ),
        f(
            triggered(vec![(
                "/mutations/operators/0/acts_on",
                j(json!("selected")),
            )]),
            vec![],
        ),
        f(
            unstaged(triggered(vec![(
                "/mutations/operators/0/acts_on",
                j(json!("selected")),
            )])),
            vec![("E-MUT-006", "mutations.operators[0].acts_on")],
        ),
        // E-MUT-007: a trigger reads selection inputs.
        f(
            unstaged(triggered(vec![("/inputs/1/role", j(json!("calibration")))])),
            vec![("E-MUT-007", "mutations.triggers")],
        ),
        // E-MUT-008: a confirmatory spec has no trigger.
        f(
            vec![
                (
                    "/mutations/operators",
                    j(operators("int", json!([64, 512]))),
                ),
                ("/mutations/triggers", j(json!([trigger()]))),
            ],
            vec![("E-MUT-008", "mutations.triggers")],
        ),
        // W-MUT-001: a later trigger declares a child an earlier one declares.
        f(
            triggered(vec![(
                "/mutations/triggers",
                j(json!([trigger(), second_trigger(json!([64, 300]))])),
            )]),
            vec![("W-MUT-001", "mutations.triggers[1].spawns[0].values[0]")],
        ),
        f(
            triggered(vec![(
                "/mutations/triggers",
                j(json!([trigger(), second_trigger(json!([100, 300]))])),
            )]),
            vec![],
        ),
        // A child's identity is its id: 64 and 64.0 are one value, inside one trigger too.
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("enum", json!([64, 300, 512]))),
                ),
                (
                    "/mutations/triggers",
                    j(json!([trigger(), second_trigger(json!([512.0, 300]))])),
                ),
            ]),
            vec![("W-MUT-001", "mutations.triggers[1].spawns[0].values[0]")],
        ),
        f(
            triggered(vec![spawn_values(json!([64, 512, 64]))]),
            vec![("W-MUT-001", "mutations.triggers[0].spawns[0].values[2]")],
        ),
        // An enum value is in its range when it shows as a member does.
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("enum", json!([64, 128.5, "wide"]))),
                ),
                spawn_values(json!([64.0, 128.5, "wide"])),
            ]),
            vec![],
        ),
        // A text that reads as a number is a text: "64" is no member of [64], and 64 and "64"
        // are two children.
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("enum", json!([64, 128]))),
                ),
                spawn_values(json!(["64", 128, "128.0"])),
            ]),
            vec![
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[0]"),
                ("E-MUT-005", "mutations.triggers[0].spawns[0].values[2]"),
            ],
        ),
        f(
            triggered(vec![
                (
                    "/mutations/operators",
                    j(operators("enum", json!([64, "64", 512]))),
                ),
                (
                    "/mutations/triggers",
                    j(json!([trigger(), second_trigger(json!(["64", 64]))])),
                ),
            ]),
            vec![("W-MUT-001", "mutations.triggers[1].spawns[0].values[1]")],
        ),
        // A trigger's contrast, claim, statistic and strata follow the hypothesis rules.
        f(
            triggered(vec![contrast(json!({ "nope": 1.0 }))]),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.nope")],
        ),
        f(
            triggered(vec![contrast(json!({}))]),
            vec![("E-HYP-001", "mutations.triggers[0].contrast")],
        ),
        f(
            triggered(vec![contrast(json!({ "arm-a": 0.0 }))]),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.arm-a")],
        ),
        f(
            triggered(vec![("/mutations/triggers/0/statistic", None)]),
            vec![("E-HYP-003", "mutations.triggers[0].statistic")],
        ),
        f(
            triggered(vec![(
                "/mutations/triggers/0/claim",
                j(json!({ "below": 0.0, "above": -1.0 })),
            )]),
            vec![("E-HYP-003", "mutations.triggers[0].claim")],
        ),
        f(
            triggered(vec![
                (
                    "/mutations/triggers/0/statistic",
                    j(json!({ "mean": [-2.0, 2.0] })),
                ),
                ("/mutations/triggers/0/claim", j(json!({ "below": 2.0 }))),
            ]),
            vec![("E-HYP-003", "mutations.triggers[0].claim")],
        ),
        // A trigger's strata come from selection inputs; confirmation inputs do not count.
        f(
            triggered(vec![(
                "/mutations/triggers/0/strata",
                j(json!(["fiction"])),
            )]),
            vec![],
        ),
        f(
            triggered(vec![("/mutations/triggers/0/strata", j(json!(["code"])))]),
            vec![("E-HYP-002", "mutations.triggers[0].strata[0]")],
        ),
        f(
            triggered(vec![
                ("/mutations/triggers/0/strata", j(json!(["fiction"]))),
                ("/inputs/1/stratum", j(json!("code"))),
            ]),
            vec![("E-HYP-002", "mutations.triggers[0].strata[0]")],
        ),
        // Ruling 2: a trigger contrast runs on selection units. With a stage, it names the
        // candidates or `selected`, not the reference and not a condition the stage skips.
        f(
            triggered(vec![contrast(json!({ "selected": 1.0, "arm-b": -1.0 }))]),
            vec![],
        ),
        f(
            triggered(vec![contrast(json!({ "exact": 1.0 }))]),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.exact")],
        ),
        f(
            triggered(vec![
                (
                    "/design/conditions",
                    j(
                        json!([{ "id": "exact" }, { "id": "arm-a" }, { "id": "arm-b", "params": { "bits": 4 } }, { "id": "arm-c" }]),
                    ),
                ),
                contrast(json!({ "arm-c": 1.0 })),
            ]),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.arm-c")],
        ),
        // With no stage, the selection rows run any declared condition but the reference.
        // `selected` has no pick.
        f(
            unstaged(triggered(vec![contrast(json!({ "arm-b": 1.0 }))])),
            vec![],
        ),
        f(
            unstaged(triggered(vec![contrast(json!({ "selected": 1.0 }))])),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.selected")],
        ),
        f(
            unstaged(triggered(vec![contrast(json!({ "exact": 1.0 }))])),
            vec![("E-HYP-001", "mutations.triggers[0].contrast.exact")],
        ),
        // machine_max_level is 2.
        f(
            vec![("/scope/min_isolation", j(json!(3)))],
            vec![("E-ISO-001", "scope.min_isolation")],
        ),
        pth("../secret.txt"),
        pth("data/../../x.txt"),
        pth("/etc/passwd"),
        pth(drive),
        pth("E:data.txt"),
        pth("data\\x.txt"),
        pth(""),
        f(
            route(one("H1.pass", "../next.toml")),
            vec![("E-PTH-001", "scope.end_of_run.follow_on[0].spec")],
        ),
        f(
            vec![("/family", j(json!({ "members": ["../b.toml"] })))],
            vec![("E-FAM-003", "family"), ("E-PTH-001", "family.members[0]")],
        ),
        // An unsafe path is never read: no hash or freshness check follows it.
        f(
            vec![
                ("/inputs/0/path", j(json!("../secret.txt"))),
                ("/inputs/0/sha256", j(json!("b".repeat(64)))),
                ("/inputs/0/role", j(json!("confirmation"))),
                ("/inputs/0/units", j(json!(5))),
                ("/inputs/0/stratum", j(json!("fiction"))),
            ],
            vec![("E-PTH-001", "inputs[0].path")],
        ),
        // Overflow: the product of user integers saturates; the plan then passes. A units per
        // cluster below 1 is the range rule's.
        f(
            vec![("/design/units_per_cluster", j(json!(i64::MAX)))],
            vec![],
        ),
        f(vec![("/design/units_per_cluster", j(json!(-5)))], vec![]),
        f(vec![("/design/units_per_cluster", j(json!(0)))], vec![]),
        // Power-gate guards: with 2 clusters the gate fires if it computes, so [] means it skipped.
        f(guard("/design/power", json!(0.0)), vec![]),
        f(guard("/design/power", json!(1.0)), vec![]),
        f(guard("/design/power", json!("x")), vec![]),
        f(guard("/design/power", json!(0.999)), vec![POWER]),
        f(guard("/design/power", json!(0.5)), vec![POWER]),
        f(
            guard("/question/hypotheses/0/alpha_share", json!(1.0)),
            vec![POWER],
        ),
        // A share out of range and a claim that is not well formed skip the gate; their own
        // rules report them.
        f(
            guard("/question/hypotheses/0/alpha_share", json!(0.0)),
            vec![("E-HYP-004", "question.hypotheses[0].alpha_share")],
        ),
        f(
            guard("/question/hypotheses/0/claim", json!({})),
            vec![("E-HYP-003", "question.hypotheses[0].claim")],
        ),
        // Fail closed: an absent power cannot be computed.
        f(vec![("/design/power", None)], vec![POWER]),
        // An empty array as an element is no input, and no cluster.
        f(
            vec![(
                "/inputs",
                j(json!(
                    inputs(35, 5)
                        .as_array()
                        .unwrap()
                        .iter()
                        .chain(&[json!([])])
                        .collect::<Vec<_>>()
                )),
            )],
            vec![],
        ),
        f(route(json!([{ "when": [], "spec": "f.toml" }])), vec![]),
        // A budget of negatives is not a budget.
        f(
            vec![
                ("/scope/budget/cpu_hours", j(json!(-1.0))),
                ("/scope/budget/wall_hours", j(json!(0.0))),
                ("/scope/budget/money_usd", j(json!(0.0))),
            ],
            vec![("E-BUD-001", "scope.budget")],
        ),
        // Path forms: a lone `..` or `.`, a colon, and a segment Windows would trim. So no
        // input reaches the view or its manifest in a second spelling with a `.` segment.
        pth(".."),
        pth("./x"),
        pth("a/b:c"),
        pth("a. /x"),
        pth("a./x"),
        pth("a/."),
        f(
            route(one("H1.pass", "..")),
            vec![("E-PTH-001", "scope.end_of_run.follow_on[0].spec")],
        ),
        // A re-size needs a reserve, a reserve a re-size; each reserve is pinned, and the
        // claimed strata and the reserve strata are the same.
        f(resized(vec![]), vec![]),
        f(
            vec![plus(&[reserve(0, "fiction")])],
            vec![("E-RSV-001", "inputs[37].role")],
        ),
        f(vec![resize()], vec![("E-RSV-002", "design.resize")]),
        f(
            resized(vec![("/inputs/37/sha256", j(json!("")))]),
            vec![("E-RSV-003", "inputs[37].sha256")],
        ),
        f(
            resized(vec![("/inputs/37/stratum", j(json!("news")))]),
            vec![
                ("E-RSV-004", "design.resize"),
                ("E-RSV-004", "design.resize"),
            ],
        ),
        f(
            exploring(resized(vec![])),
            vec![("E-RSV-005", "design.resize")],
        ),
        f(
            resized(vec![hyp("statistic", j(json!({ "quantile": 0.5 })))]),
            vec![("E-RSV-005", "design.resize")],
        ),
    ]
}

/// The study folder every table row runs in: `f.toml`, `pilot`'s model file `model/m.bin`
/// and the reserve files `texts/r<i>.txt` exist, `data/example.txt` does not.
fn study_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f.toml"), "x = 1\n").unwrap();
    write(dir.path(), "model/m.bin", common::MODEL);
    for (i, text) in RESERVES.iter().enumerate() {
        write(dir.path(), &format!("texts/r{i:02}.txt"), text);
    }
    dir
}

fn edited(edits: &[Edit]) -> Value {
    let mut s = ok();
    for (p, v) in edits {
        set(&mut s, p, v.clone());
    }
    s
}

#[test]
fn an_empty_box_has_no_study_and_no_closed_slot() {
    let empty = rules::NoRecords;
    assert_eq!(empty.study("pilot"), Ok(None));
    assert_eq!(empty.stream_closed("planlog", "pilot", 1), Ok(false));
    for log in ["planlog", "testlog"] {
        let next = empty.stream_next(log).unwrap();
        assert_eq!(next.slot, 1, "{log}");
        assert!((next.level - 0.005).abs() < 1e-12, "{log}: {}", next.level);
    }
    assert!(empty.stream_next("other").is_err());
}

#[test]
fn checks_read_files_from_the_context_root() {
    let dir = study_dir();
    let other = tempfile::tempdir().unwrap();
    assert_eq!(CheckCtx::empty(dir.path()).root, dir.path());
    let spec = edited(&route(one("H1.fail", "f.toml")));
    assert!(
        !codes_paths(&named(&spec, dir.path()))
            .contains(&("E-END-002", "scope.end_of_run.follow_on[0].spec"))
    );
    assert!(
        codes_paths(&named(&spec, other.path()))
            .contains(&("E-END-002", "scope.end_of_run.follow_on[0].spec"))
    );
}

#[test]
fn the_base_plan_passes_every_named_check() {
    let dir = study_dir();
    assert!(named(&ok(), dir.path()).is_empty());
}

/// `estimate_inputs` of `ok()`'s hypothesis, edited, against a box whose `pilot` holds
/// `estimates`.
fn inputs_of(edits: &[Edit], estimates: Vec<Value>) -> Lookup {
    let dir = study_dir();
    estimate_inputs(&edited(edits), 0, &with_box(dir.path(), holding(estimates)))
}

/// The hash of each record of `pilot` with `estimates`, in order: register, analysis, then
/// one per estimate.
fn hashes(estimates: Vec<Value>) -> Vec<String> {
    common::records_for("pilot", &common::finished(estimates))
        .iter()
        .map(records::hash)
        .collect()
}

fn stratum(name: &str, sd: f64, icc: f64, records: &[&String]) -> StratumInput {
    StratumInput {
        stratum: name.into(),
        sd,
        icc,
        pooled: false,
        records: records.iter().map(|h| h.to_string()).collect(),
    }
}

/// The E-CNF-003 diagnostics, as (code and path, problem), for `ok()` edited, against `b`.
fn missing(edits: &[Edit], b: common::Studies) -> Vec<(String, String)> {
    let dir = study_dir();
    rules::check_named(&edited(edits), v0(), &with_box(dir.path(), b))
        .into_iter()
        .filter(|d| d.code == "E-CNF-003")
        .map(|d| (format!("{} {}", d.code, d.path), d.problem))
        .collect()
}

const ESTIMATES: &str = "E-CNF-003 question.hypotheses[0].estimates";
const NO_MATCH: &str =
    "A confirmatory hypothesis takes its sd and icc from no matching estimate of a finished study.";

#[test]
fn the_base_plan_reads_each_candidates_estimate() {
    let h = hashes(pilot_estimates());
    assert_eq!(
        inputs_of(&[], pilot_estimates()),
        Lookup::Found(vec![StratumInput {
            pooled: true,
            ..stratum("fiction", 2.0, 0.0, &[&h[2], &h[3]])
        }])
    );
}

#[test]
fn a_finished_study_without_a_match_is_refused() {
    let arm = |id: &str, w: f64, params: Value, stratum: &str| {
        common::estimate(&[(id, w, params)], stratum, 4.0, Some(0.0))
    };
    let a = arm("arm-a", 1.0, json!({}), "");
    let b = arm("arm-b", 1.0, json!({ "bits": 4 }), "");
    let detail = |pick: &str| {
        format!(
            "{NO_MATCH} Study pilot has no estimate of this contrast with {pick} as the pick in stratum fiction or the pooled group."
        )
    };
    // Another weight, other params, another stratum: each is not this contrast's estimate.
    for (held, pick) in [
        (vec![a.clone()], "arm-b"),
        (vec![b.clone()], "arm-a"),
        (vec![arm("arm-a", 2.0, json!({}), ""), b.clone()], "arm-a"),
        (
            vec![a.clone(), arm("arm-b", 1.0, json!({ "bits": 8 }), "")],
            "arm-b",
        ),
        (
            vec![a.clone(), arm("arm-b", 1.0, json!({ "bits": 4 }), "code")],
            "arm-b",
        ),
    ] {
        assert_eq!(
            missing(&[], holding(held)),
            [(ESTIMATES.to_string(), detail(pick))]
        );
    }
    // Without a selection stage the contrast is the one condition; pooled, the pooled group.
    let alone = unstaged(vec![hyp("strata", j(json!([])))]);
    assert_eq!(
        missing(&alone, holding(vec![b.clone()])),
        [(
            ESTIMATES.to_string(),
            format!("{NO_MATCH} Study pilot has no estimate of this contrast in the pooled group.")
        )]
    );
    assert!(missing(&alone, holding(vec![a.clone()])).is_empty());
    // Another measure or paired rule is another key, too.
    let mut other = a.clone();
    other["key_hash"] = json!("0".repeat(64));
    assert_eq!(missing(&alone, holding(vec![other])).len(), 1);
    // No study named at all.
    assert_eq!(
        missing(&[hyp("estimates", None)], holding(vec![a, b])),
        [(
            ESTIMATES.to_string(),
            format!("{NO_MATCH} The hypothesis names no study.")
        )]
    );
}

#[test]
fn an_unreadable_box_fails_closed() {
    let torn = common::Studies(vec![("pilot", Err("line 2 is not a whole record".into()))]);
    assert_eq!(
        missing(&[], torn),
        [(
            ESTIMATES.to_string(),
            format!(
                "{NO_MATCH} The box cannot read the records of study pilot: line 2 is not a whole record."
            )
        )]
    );
}

#[test]
fn selected_takes_the_worst_candidate_estimate() {
    // arm-a has the larger icc, arm-b the larger sd. At 5 units per cluster arm-b's cluster
    // mean has sd 3 x sqrt(0.28) = 1.59, arm-a's 2 x sqrt(0.44) = 1.33: the gate takes arm-b's.
    let held = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.3)),
        common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 9.0, Some(0.1)),
    ];
    let h = hashes(held.clone());
    assert_eq!(
        inputs_of(&[], held.clone()),
        Lookup::Found(vec![StratumInput {
            pooled: true,
            ..stratum("fiction", 3.0, 0.1, &[&h[2], &h[3]])
        }])
    );
    // The other way round: arm-a has the larger sd, arm-b the larger icc.
    let swapped = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 9.0, Some(0.1)),
        common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 4.0, Some(0.3)),
    ];
    let s = hashes(swapped.clone());
    assert_eq!(
        inputs_of(&[], swapped),
        Lookup::Found(vec![StratumInput {
            pooled: true,
            ..stratum("fiction", 3.0, 0.1, &[&s[2], &s[3]])
        }])
    );
    // At sd 3 and icc 0.1 with 5 units per cluster, 1 below the margin, the gate needs 30.
    let dir = study_dir();
    let spec = edited(&and(near(), power_edits(5, 11)));
    let d = quiet(rules::check_named(
        &spec,
        v0(),
        &with_box(dir.path(), holding(held)),
    ));
    assert_eq!(
        d.iter().map(|x| x.problem.as_str()).collect::<Vec<_>>(),
        [
            "The confirmation sample is too small. Stratum fiction has 11 of the 30 clusters the power gate needs."
        ]
    );
}

/// `pilot`'s pooled estimates of `arm-a` and `arm-b`, each an (sd, icc) pair.
fn arms(a: (f64, f64), b: (f64, f64)) -> Vec<Value> {
    vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "", a.0 * a.0, Some(a.1)),
        common::estimate(
            &[("arm-b", 1.0, json!({ "bits": 4 }))],
            "",
            b.0 * b.0,
            Some(b.1),
        ),
    ]
}

#[test]
fn the_gate_takes_one_arms_pair_not_two_maxima() {
    let (a, b) = ((2.0, 0.0), (1.0, 0.9));
    let units = |m: Value| vec![("/design/units_per_cluster", j(m))];
    let taken = |m: Value, held: Vec<Value>| {
        let h = hashes(held.clone());
        let Lookup::Found(got) = inputs_of(&units(m), held) else {
            panic!("no estimate found");
        };
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].records, [h[2].clone(), h[3].clone()]);
        assert!(got[0].pooled);
        (got[0].sd, got[0].icc)
    };
    // At 4 units per cluster a cluster mean has sd 2 x sqrt(1/4) = 1 under a, and
    // sqrt(0.9 + 0.1/4) = 0.96 under b: a's pair, whichever arm holds it, never sd 2 with icc
    // 0.9.
    assert_eq!(taken(json!(4), arms(a, b)), a);
    assert_eq!(taken(json!(4), arms(b, a)), a);
    // At 50, a gives 2 x sqrt(1/50) = 0.28 and b 0.95: b's pair.
    assert_eq!(taken(json!(50), arms(a, b)), b);
    assert_eq!(taken(json!(50), arms(b, a)), b);
    // At 4, sd 1 with icc 1 also gives exactly 1: a tie keeps the first candidate's pair.
    let c = (1.0, 1.0);
    assert_eq!(taken(json!(4), arms(a, c)), a);
    assert_eq!(taken(json!(4), arms(c, a)), c);
    // sd 1.5 with icc 1 gives 1.5 at any count, a gives 2 at 1 unit per cluster and at most
    // 1.41 from 2 up. Without a usable count the pairs rank as at 1, by sd alone.
    let d = (1.5, 1.0);
    assert_eq!(taken(json!(1), arms(d, a)), a);
    assert_eq!(taken(json!(2), arms(d, a)), d);
    for m in [json!(0), json!(-4), json!("4")] {
        assert_eq!(taken(m.clone(), arms(d, a)), a, "{m}");
    }
}

/// The (sd, icc) the gate reads for `ok()`'s pooled group, with these edits, from `arms(a, b)`.
fn pair_read(edits: Vec<Edit>, a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let Lookup::Found(got) = inputs_of(&edits, arms(a, b)) else {
        panic!("no estimate found");
    };
    (got[0].sd, got[0].icc)
}

#[test]
fn the_arms_rank_at_the_units_the_clusters_give() {
    // ok()'s inputs give 5 units each. At 50 units, e's cluster mean has sd
    // sqrt(0.7 + 0.3/50) = 0.84 and a's 2 x sqrt(1/50) = 0.28; at the 5 the clusters give, a's
    // is 2 x sqrt(1/5) = 0.89 and e's sqrt(0.7 + 0.3/5) = 0.87.
    let (a, e) = ((2.0, 0.0), (1.0, 0.7));
    let at = |m: u64| vec![("/design/units_per_cluster", j(json!(m)))];
    assert_eq!(pair_read(at(50), a, e), a);
    assert_eq!(pair_read(at(50), e, a), a);
    // At 4 the clusters give 4: a 1.0, e sqrt(0.7 + 0.3/4) = 0.88.
    assert_eq!(pair_read(at(4), e, a), a);
    // At 1, sd alone: a.
    assert_eq!(pair_read(at(1), e, a), a);
}

#[test]
fn a_quantile_claim_takes_the_largest_sd_and_the_largest_icc() {
    // A quantile test's power does not follow the cluster mean's sd, so no arm's pair ranks
    // first for it: the gate takes the largest of each, as for one arm worse than both.
    let (a, b) = ((2.0, 0.0), (1.0, 0.9));
    let quantile = vec![hyp("statistic", j(json!({ "quantile": 0.5 })))];
    assert_eq!(pair_read(quantile.clone(), a, b), (2.0, 0.9));
    assert_eq!(pair_read(quantile, b, a), (2.0, 0.9));
    // A mean claim takes one arm's pair.
    assert_eq!(pair_read(vec![], a, b), b);
}

#[test]
fn a_single_candidate_keeps_its_pair() {
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    let held = vec![common::estimate(
        &[("arm-a", 1.0, json!({}))],
        "",
        4.0,
        Some(0.9),
    )];
    let h = hashes(held.clone());
    assert_eq!(
        inputs_of(&pooled, held),
        Lookup::Found(vec![stratum("", 2.0, 0.9, &[&h[2]])])
    );
}

#[test]
fn the_pair_is_chosen_again_in_each_stratum() {
    let arm = |id: &str, params: Value, stratum: &str, (sd, icc): (f64, f64)| {
        common::estimate(&[(id, 1.0, params)], stratum, sd * sd, Some(icc))
    };
    let b = || json!({ "bits": 4 });
    // In fiction arm-a has the wider cluster mean, in code arm-b. Code never takes fiction's
    // pair, which is wider than either of its own.
    let held = vec![
        arm("arm-a", json!({}), "fiction", (3.0, 0.9)),
        arm("arm-b", b(), "fiction", (1.0, 0.0)),
        arm("arm-a", json!({}), "code", (1.0, 0.0)),
        arm("arm-b", b(), "code", (1.5, 0.0)),
    ];
    let h = hashes(held.clone());
    let both = vec![hyp("strata", j(json!(["fiction", "code"])))];
    assert_eq!(
        inputs_of(&both, held),
        Lookup::Found(vec![
            stratum("fiction", 3.0, 0.9, &[&h[2], &h[3]]),
            stratum("code", 1.5, 0.0, &[&h[4], &h[5]]),
        ])
    );
}

// ---- the source's unit values, clipped to the declared range ----

/// A box whose studies are `studies`, with `plan` as the stored plan of each.
struct Planned {
    studies: common::Studies,
    plan: Result<Option<Vec<u8>>, String>,
}

impl BoxRecords for Planned {
    fn study(&self, id: &str) -> Result<Option<Vec<records::Record>>, String> {
        self.studies.study(id)
    }

    fn spec(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
        self.plan.clone()
    }

    fn stream_next(&self, log: &str) -> Result<Next, String> {
        self.studies.stream_next(log)
    }

    fn stream_closed(&self, log: &str, study: &str, slot: u64) -> Result<bool, String> {
        self.studies.stream_closed(log, study, slot)
    }

    fn locked_members(&self) -> Result<Vec<String>, String> {
        self.studies.locked_members()
    }

    fn unopened(&self) -> Result<Vec<String>, String> {
        self.studies.unopened()
    }

    fn family_of(&self, study: &str) -> Result<Option<ignorarium::family::Found>, String> {
        self.studies.family_of(study)
    }
}

/// The plan of a measured `pilot`: the template, with H1 on `arm-a` in stratum fiction by
/// `statistic`, `arm-a` paired with `exact` by difference, and `clusters` confirmation inputs
/// `texts/p<i>.txt` in stratum fiction, each giving its first 2 units.
fn measured_plan(clusters: usize, statistic: Value) -> Value {
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    let inputs = (0..clusters).map(|i| input(&format!("texts/p{i}.txt"), "confirmation", 2));
    let edits = [
        ("/study/id", json!("pilot")),
        ("/outcomes/0/paired", json!("difference")),
        ("/design/pick", json!("first")),
        ("/design/units_per_cluster", json!(2)),
        ("/question/hypotheses/0/statistic", statistic),
        ("/question/hypotheses/0/strata", json!(["fiction"])),
        ("/inputs", Value::Array(inputs.collect())),
    ];
    for (p, v) in edits {
        set(&mut s, p, Some(v));
    }
    s
}

fn text_of(plan: &Value) -> Vec<u8> {
    toml::to_string(plan).unwrap().into_bytes()
}

fn hash_of_plan(plan: &Value) -> String {
    ignorarium::spec::parse(&text_of(plan)).unwrap().hash
}

/// The exact hash of the data of `texts/p<i>.txt`.
fn pilot_data(i: usize) -> String {
    sha256_hex(format!("pilot text {i}").as_bytes())
}

/// `pilot`'s rows: for unit j of cluster i, `exact` at 10 and `arm-a` at 10 + `xs[i][j]`. Each
/// names the (exact, normalized) data of every input.
fn measured_rows(xs: &[[f64; 2]]) -> Vec<(&'static str, Value)> {
    let data: Vec<Value> = (0..xs.len())
        .map(|i| json!([pilot_data(i), format!("n{i}")]))
        .collect();
    let row = |unit: &str, condition: &str, ppl: f64| {
        json!({
            "stage": "confirmation", "condition": condition, "unit": unit, "repeat": 0,
            "exit": "ok", "values": { "ppl": ppl }, "data_hashes": data,
        })
    };
    let mut rows = Vec::new();
    for (i, units) in xs.iter().enumerate() {
        for (j, x) in units.iter().enumerate() {
            let unit = format!("texts/p{i}.txt#{j}");
            rows.push(("row", row(&unit, "exact", 10.0)));
            rows.push(("row", row(&unit, "arm-a", 10.0 + x)));
        }
    }
    rows
}

/// `pilot`'s records, measured as `xs` under `plan`, holding `estimate`: the register record,
/// which names the plan's hash, the inputs record, the rows, the analysis record, the estimate.
fn measured(plan: &Value, xs: &[[f64; 2]], estimate: Value) -> Vec<(&'static str, Value)> {
    let mut all = common::finished(vec![estimate]);
    all.retain(|(kind, _)| !["inputs", "row"].contains(kind));
    all[0].1["spec_hash"] = json!(hash_of_plan(plan));
    let inputs: Vec<Value> = (0..xs.len())
        .map(|i| json!([format!("texts/p{i}.txt"), pilot_data(i)]))
        .collect();
    let tail = all.split_off(1);
    all.push(("inputs", json!({ "inputs": inputs })));
    all.extend(measured_rows(xs));
    all.extend(tail);
    all
}

/// A box that holds `bodies` as `pilot`'s records and `plan` as its stored plan.
fn planned(bodies: &[(&str, Value)], plan: Result<Option<Vec<u8>>, String>) -> Planned {
    let records = common::records_for("pilot", bodies);
    Planned {
        studies: common::Studies(vec![("pilot", Ok(records))]),
        plan,
    }
}

/// `pilot` measured as `xs` under `plan`, holding `estimate`.
fn measured_box(plan: &Value, xs: &[[f64; 2]], estimate: Value) -> Planned {
    planned(&measured(plan, xs, estimate), Ok(Some(text_of(plan))))
}

/// The variance and icc `finish` gives H1 of `plan` in stratum fiction, with units `xs`.
fn fit_of(plan: &Value, xs: &[[f64; 2]]) -> (f64, f64) {
    let spec = ignorarium::spec::model::Spec::from_value(plan).unwrap();
    let hash = ignorarium::spec::hash_bytes(&hash_of_plan(plan)).unwrap();
    let rows = common::records_for("pilot", &measured_rows(xs));
    let clusters = ignorarium::units::clusters(&spec, &hash);
    let pairs = ignorarium::analysis::paired(&spec, &rows);
    let all = ignorarium::analysis::estimates(&spec, &Default::default(), &pairs, &clusters, None);
    let e = all.into_iter().find(|e| e.stratum == "fiction").unwrap();
    (e.var, e.icc.unwrap())
}

/// The pair the gate reads from a variance and icc.
fn as_pair((var, icc): (f64, f64)) -> (f64, f64) {
    (var.sqrt(), icc.max(0.0))
}

/// `xs` with each value clipped to `[lo, hi]`.
fn clipped(xs: &[[f64; 2]], lo: f64, hi: f64) -> Vec<[f64; 2]> {
    xs.iter().map(|u| u.map(|x| x.clamp(lo, hi))).collect()
}

/// The estimate of `arm-a` in fiction that `pilot` stores, with this variance and icc, over the
/// 4 clusters and 8 units of `measured_plan(4, ..)`.
fn arm_a_in_fiction((var, icc): (f64, f64)) -> Value {
    let mut e = common::estimate(&[("arm-a", 1.0, json!({}))], "fiction", var, Some(icc));
    (e["clusters"], e["units"]) = (json!(4), json!(8));
    e
}

/// What the gate reads for `unstaged(extra)`, from box `b`.
fn borrowed_from(extra: Vec<Edit>, b: Planned) -> Lookup {
    let dir = study_dir();
    let ctx = CheckCtx {
        records: Box::new(b),
        ..ctx(dir.path())
    };
    estimate_inputs(&edited(&unstaged(extra)), 0, &ctx)
}

/// The one pair `borrowed_from` finds.
fn pair_from(extra: Vec<Edit>, b: Planned) -> (f64, f64) {
    match borrowed_from(extra, b) {
        Lookup::Found(got) if got.len() == 1 => {
            assert!(!got[0].pooled);
            (got[0].sd, got[0].icc)
        }
        other => panic!("{other:?}"),
    }
}

/// Three texts inside [-50, 50] and one far above it.
const OUTLIER: [[f64; 2]; 4] = [[1.0, 3.0], [2.0, -2.0], [4.0, 0.0], [200.0, 180.0]];

#[test]
fn clipping_shrinks_the_borrowed_sd_of_an_outlier_text() {
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    let raw = fit_of(&plan, &OUTLIER);
    // h1's range is [-50, 50]: the outlier text's units count as 50 each, as the test counts
    // them.
    let want = as_pair(fit_of(&plan, &clipped(&OUTLIER, -50.0, 50.0)));
    let got = pair_from(vec![], measured_box(&plan, &OUTLIER, arm_a_in_fiction(raw)));
    assert_eq!(got, want);
    assert!(got.0 < as_pair(raw).0 / 2.0, "{got:?} {raw:?}");
    // Units that all lie past the range clip to one value: no variance is left.
    let past = [[60.0, 70.0], [80.0, 90.0], [100.0, 60.0], [75.0, 65.0]];
    let b = measured_box(&plan, &past, arm_a_in_fiction(fit_of(&plan, &past)));
    assert_eq!(
        borrowed_from(vec![], b),
        Lookup::Missing(
            "Study pilot's unit values of this contrast in stratum fiction, clipped to the statistic's range, give no icc, or no variance above 0. A range that every value lies past leaves no spread: widen it, or borrow from another study.".into()
        )
    );
}

#[test]
fn a_range_that_clips_nothing_keeps_the_stored_estimate() {
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    // Units at both ends of the range are inside it.
    let inside = [[1.0, 3.0], [2.0, -2.0], [4.0, 0.0], [50.0, -50.0]];
    let stored = fit_of(&plan, &inside);
    let got = pair_from(
        vec![],
        measured_box(&plan, &inside, arm_a_in_fiction(stored)),
    );
    let want = as_pair(stored);
    assert_eq!(
        (got.0.to_bits(), got.1.to_bits()),
        (want.0.to_bits(), want.1.to_bits())
    );
    // The record stands: a pair the rows would not give is taken as it is.
    let b = measured_box(&plan, &inside, arm_a_in_fiction((9.0, 0.2)));
    assert_eq!(pair_from(vec![], b), (3.0, 0.2));
    // 0.5 past the end, the rows decide: that unit counts as 50.
    let past = [[1.0, 3.0], [2.0, -2.0], [4.0, 0.0], [50.5, -50.0]];
    let b = measured_box(&plan, &past, arm_a_in_fiction(fit_of(&plan, &past)));
    assert_eq!(pair_from(vec![], b), want);
    // A quantile claim clips nothing, and reads no plan.
    let quantile = vec![hyp("statistic", j(json!({ "quantile": 0.5 })))];
    let mut b = measured_box(&plan, &OUTLIER, arm_a_in_fiction((9.0, 0.2)));
    b.plan = Err("not read".into());
    assert_eq!(pair_from(quantile, b), (3.0, 0.2));
}

#[test]
fn the_clip_uses_the_borrowers_range_not_the_sources() {
    // pilot's own range holds every unit; h1's does not.
    let plan = measured_plan(4, json!({ "mean": [-1000.0, 1000.0] }));
    let stored = arm_a_in_fiction(fit_of(&plan, &OUTLIER));
    let at = |lo: f64, hi: f64| as_pair(fit_of(&plan, &clipped(&OUTLIER, lo, hi)));
    let got = pair_from(vec![], measured_box(&plan, &OUTLIER, stored.clone()));
    assert_eq!(got, at(-50.0, 50.0));
    let narrow = vec![hyp("statistic", j(json!({ "mean": [-5.0, 5.0] })))];
    let got = pair_from(narrow, measured_box(&plan, &OUTLIER, stored));
    assert_eq!(got, at(-5.0, 5.0));
    assert_ne!(at(-5.0, 5.0), at(-50.0, 50.0));
    // A statistic the shape rule refuses is no range: the lookup skips it and reads nothing.
    let mut b = measured_box(&plan, &OUTLIER, arm_a_in_fiction((4.0, 0.1)));
    b.plan = Err("not read".into());
    let reversed = vec![hyp("statistic", j(json!({ "mean": [5.0, -5.0] })))];
    assert_eq!(
        borrowed_from(reversed, b),
        Lookup::Missing("The hypothesis is not well formed.".into())
    );
}

/// `pilot` measured as `OUTLIER`, with `keep` choosing the rows it holds, against h1's range.
fn with_rows(keep: impl Fn(&Value) -> bool) -> Lookup {
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    let stored = arm_a_in_fiction(fit_of(&plan, &OUTLIER));
    let bodies: Vec<(&str, Value)> = (measured(&plan, &OUTLIER, stored).into_iter())
        .filter(|(kind, body)| *kind != "row" || keep(body))
        .collect();
    borrowed_from(vec![], planned(&bodies, Ok(Some(text_of(&plan)))))
}

const UNCOUNTED: &str =
    "Study pilot's rows do not give back its estimate of this contrast in stratum fiction.";

#[test]
fn a_source_whose_rows_give_no_values_is_missing() {
    let missing = Lookup::Missing(UNCOUNTED.into());
    assert_eq!(with_rows(|_| false), missing);
    // Rows of another measure, or of other conditions, pair to no value of the contrast.
    let mut b = measured(
        &measured_plan(4, json!({ "mean": [-50.0, 50.0] })),
        &OUTLIER,
        arm_a_in_fiction((4.0, 0.1)),
    );
    for (kind, body) in b.iter_mut() {
        if *kind == "row" {
            body["values"] = json!({ "loss": 1.0 });
        }
    }
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    assert_eq!(
        borrowed_from(vec![], planned(&b, Ok(Some(text_of(&plan))))),
        missing
    );
    assert_eq!(with_rows(|r| r["condition"] != "arm-a"), missing);
}

#[test]
fn a_clipped_source_must_give_back_its_estimate() {
    // The rows give the counts the estimate holds, but not its variance and icc: the box no
    // longer reads the values the estimate was fitted from, so it lends no clipped fit of them.
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    let (var, icc) = fit_of(&plan, &OUTLIER);
    let off = (var * 1.5, icc);
    for stored in [off, (var, icc / 2.0)] {
        assert_eq!(
            borrowed_from(
                vec![],
                measured_box(&plan, &OUTLIER, arm_a_in_fiction(stored))
            ),
            Lookup::Missing(UNCOUNTED.into()),
            "{stored:?}"
        );
    }
    // A range that clips nothing lends the stored pair, whatever the rows give.
    let wide = vec![hyp("statistic", j(json!({ "mean": [-500.0, 500.0] })))];
    assert_eq!(
        pair_from(wide, measured_box(&plan, &OUTLIER, arm_a_in_fiction(off))),
        as_pair(off)
    );
}

#[test]
fn a_source_whose_rows_give_part_of_the_values_is_missing() {
    let missing = Lookup::Missing(UNCOUNTED.into());
    // One unit short, and one cluster short.
    assert_eq!(with_rows(|r| r["unit"] != "texts/p0.txt#1"), missing);
    assert_eq!(
        with_rows(|r| !r["unit"].as_str().unwrap().starts_with("texts/p3.txt")),
        missing
    );
    // Every row: the values the estimate counts.
    assert!(matches!(with_rows(|_| true), Lookup::Found(_)));
}

#[test]
fn an_unreadable_source_spec_is_missing() {
    let plan = measured_plan(4, json!({ "mean": [-50.0, 50.0] }));
    let stored = arm_a_in_fiction(fit_of(&plan, &OUTLIER));
    let bodies = measured(&plan, &OUTLIER, stored.clone());
    let text = Ok(Some(text_of(&plan)));
    let missing = |b: Planned, why: &str| {
        assert_eq!(
            borrowed_from(vec![], b),
            Lookup::Missing(format!(
                "The box cannot read the unit values of study pilot again: {why}."
            )),
            "{why}"
        );
    };
    missing(planned(&bodies, Err("disk fault".into())), "disk fault");
    missing(planned(&bodies, Ok(None)), "it holds no plan of the study");
    let unparsed = "its stored plan does not parse";
    missing(planned(&bodies, Ok(Some(b"x = [".to_vec()))), unparsed);
    // A plan the register record names that is not a plan.
    let mut not_a_plan = bodies.clone();
    let text_x = b"x = 1\n".to_vec();
    not_a_plan[0].1["spec_hash"] = json!(ignorarium::spec::parse(&text_x).unwrap().hash);
    missing(planned(&not_a_plan, Ok(Some(text_x))), unparsed);
    // Another plan than the one the study registered.
    let other = measured_plan(4, json!({ "mean": [-60.0, 60.0] }));
    missing(
        planned(&bodies, Ok(Some(text_of(&other)))),
        "its stored plan is not the one the study registered",
    );
    let without = |kind: &str| -> Vec<(&str, Value)> {
        bodies.iter().filter(|(k, _)| *k != kind).cloned().collect()
    };
    missing(
        planned(&without("register"), text.clone()),
        "it has no register record",
    );
    missing(
        planned(&without("inputs"), text.clone()),
        "it has rows and no inputs record",
    );
    // Rows that name other data than the inputs record, fewer inputs, more, or none.
    let other_data = "its rows and its inputs record name other data";
    let first_row = bodies.iter().position(|(k, _)| *k == "row").unwrap();
    let data = bodies[first_row].1["data_hashes"].clone();
    let shown = |hashes: Value| {
        let mut b = bodies.clone();
        b[first_row].1["data_hashes"] = hashes;
        planned(&b, text.clone())
    };
    let mut swapped = data.clone();
    swapped.as_array_mut().unwrap().swap(0, 1);
    missing(shown(swapped), other_data);
    let mut fewer = data.clone();
    fewer.as_array_mut().unwrap().pop();
    missing(shown(fewer), other_data);
    let mut more = data.clone();
    more.as_array_mut().unwrap().push(json!(["ff", "n9"]));
    missing(shown(more), other_data);
    missing(shown(Value::Null), other_data);
    // A later row that names other data than the first.
    let mut later = bodies.clone();
    let last_row = later.iter().rposition(|(k, _)| *k == "row").unwrap();
    later[last_row].1["data_hashes"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    missing(planned(&later, text.clone()), other_data);
    // An input absent at the first run is in the inputs record with no data, and in no row.
    let mut absent = bodies.clone();
    absent[1].1["inputs"][3][1] = Value::Null;
    for (_, row) in absent.iter_mut().filter(|(k, _)| *k == "row") {
        row["data_hashes"].as_array_mut().unwrap().pop();
    }
    assert!(matches!(
        borrowed_from(vec![], planned(&absent, text.clone())),
        Lookup::Found(_)
    ));
    let mut resized = bodies.clone();
    resized.insert(1, ("resize", json!({ "decision": 1 })));
    missing(
        planned(&resized, text.clone()),
        "its resize record does not parse",
    );
    // A stored plan whose hypothesis is not the one the estimate names.
    let mut renamed = plan.clone();
    renamed["question"]["hypotheses"][0]["id"] = json!("H2");
    let b = measured(&renamed, &OUTLIER, stored);
    missing(
        planned(&b, Ok(Some(text_of(&renamed)))),
        "its plan has no hypothesis its estimate names",
    );
}

#[test]
fn a_stratum_falls_back_to_the_pooled_estimate() {
    let a = |stratum: &str, var: f64| {
        common::estimate(&[("arm-a", 1.0, json!({}))], stratum, var, Some(0.1))
    };
    let held = vec![a("", 4.0), a("fiction", 9.0), a("code", 16.0)];
    let h = hashes(held.clone());
    let edits = unstaged(vec![hyp("strata", j(json!(["fiction", "article"])))]);
    assert_eq!(
        inputs_of(&edits, held.clone()),
        Lookup::Found(vec![
            stratum("fiction", 3.0, 0.1, &[&h[3]]),
            StratumInput {
                pooled: true,
                ..stratum("article", 2.0, 0.1, &[&h[2]])
            },
        ])
    );
    // No strata: the pooled group, and only its estimate.
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    assert_eq!(
        inputs_of(&pooled, held),
        Lookup::Found(vec![stratum("", 2.0, 0.1, &[&h[2]])])
    );
}

#[test]
fn an_estimate_without_icc_is_refused() {
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    let a = |var: f64, icc: Option<f64>| {
        holding(vec![common::estimate(
            &[("arm-a", 1.0, json!({}))],
            "",
            var,
            icc,
        )])
    };
    let detail = format!(
        "{NO_MATCH} Study pilot's estimate of this contrast in the pooled group has no icc, or no variance above 0."
    );
    for b in [a(4.0, None), a(0.0, Some(0.1))] {
        assert_eq!(
            missing(&pooled, b),
            [(ESTIMATES.to_string(), detail.clone())]
        );
    }
    assert!(missing(&pooled, a(4.0, Some(0.0))).is_empty());
    assert!(missing(&pooled, a(1e-9, Some(1.0))).is_empty());
    // Only an unusable estimate in the stratum and in the pool: the stratum is named.
    let held = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "fiction", 4.0, None),
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, None),
    ];
    assert_eq!(
        missing(&unstaged(vec![]), holding(held)),
        [(
            ESTIMATES.to_string(),
            format!(
                "{NO_MATCH} Study pilot's estimate of this contrast in stratum fiction has no icc, or no variance above 0."
            )
        )]
    );
}

#[test]
fn a_stratum_estimate_without_icc_falls_back_to_the_pooled_one() {
    // One cluster in the stratum: no icc there. The pool has one.
    let held = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "fiction", 9.0, None),
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.1)),
    ];
    let h = hashes(held.clone());
    let want = StratumInput {
        pooled: true,
        ..stratum("fiction", 2.0, 0.1, &[&h[3]])
    };
    assert_eq!(
        inputs_of(&unstaged(vec![]), held.clone()),
        Lookup::Found(vec![want])
    );
    assert!(missing(&unstaged(vec![]), holding(held)).is_empty());
    // A zero variance in the stratum is skipped the same way.
    let held = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "fiction", 0.0, Some(0.2)),
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.1)),
    ];
    let h = hashes(held.clone());
    let got = inputs_of(&unstaged(vec![]), held);
    let want = StratumInput {
        pooled: true,
        ..stratum("fiction", 2.0, 0.1, &[&h[3]])
    };
    assert_eq!(got, Lookup::Found(vec![want]));
    // A usable stratum estimate is used as is.
    let held = vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "fiction", 9.0, Some(0.3)),
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.1)),
    ];
    let h = hashes(held.clone());
    assert_eq!(
        inputs_of(&unstaged(vec![]), held),
        Lookup::Found(vec![stratum("fiction", 3.0, 0.3, &[&h[2]])])
    );
}

#[test]
fn the_repeats_are_part_of_the_estimate_key() {
    let held = |repeats: u64| {
        let terms = [("arm-a".to_string(), 1.0, json!({}))];
        let reference = ("exact".to_string(), json!({}));
        let (key, key_hash) =
            ignorarium::derived::contrast_key(&common::ppl_ratio(), repeats, &reference, &terms);
        let mut e = common::arm_a();
        e["key"] = key;
        e["key_hash"] = json!(key_hash);
        holding(vec![e])
    };
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    let with = |repeats: u64| and(pooled.clone(), vec![("/design/repeats", j(json!(repeats)))]);
    assert!(missing(&with(3), held(3)).is_empty());
    assert_eq!(missing(&with(3), held(1)).len(), 1);
    assert_eq!(missing(&with(1), held(3)).len(), 1);
}

#[test]
fn an_unfinished_study_is_pending() {
    let detail = |which: &str| {
        format!(
            "A value waits on a study that has not finished. Waits on study pilot, which is {which}."
        )
    };
    let finished = common::finished(pilot_estimates());
    let unfinished = [
        (common::Studies(vec![]), "not registered"),
        (
            common::Studies(vec![(
                "pilot",
                Ok(common::records_for("pilot", &finished[..1])),
            )]),
            "not finished",
        ),
        // The analysis record promises two estimates, and one is there.
        (
            common::Studies(vec![(
                "pilot",
                Ok(common::records_for("pilot", &finished[..3])),
            )]),
            "not finished",
        ),
    ];
    let dir = study_dir();
    for (b, which) in unfinished {
        let d = quiet(rules::check_named(&ok(), v0(), &with_box(dir.path(), b)));
        assert_eq!(
            codes_paths(&d),
            [("W-REF-001", "question.hypotheses[0].estimates")],
            "{which}"
        );
        assert_eq!(d[0].severity, Severity::Warning);
        assert_eq!(d[0].problem, detail(which));
    }
    assert_eq!(
        inputs_of(
            &[hyp("estimates", j(json!({ "from": "later" })))],
            pilot_estimates()
        ),
        Lookup::Pending("Waits on study later, which is not registered.".into())
    );
}

#[test]
fn a_reference_to_itself_is_refused() {
    let dir = study_dir();
    let d = named(
        &edited(&[hyp("estimates", j(json!({ "from": "my-study" })))]),
        dir.path(),
    );
    assert_eq!(
        codes_paths(&d),
        [
            ("E-REF-002", "question.hypotheses[0].estimates.from"),
            STRAY
        ]
    );
    assert_eq!(
        d[0].problem,
        "A reference names this study, or a study that recorded no selection."
    );
    // In a study with another id, the same reference names a study that has not run.
    let mut s = edited(&[hyp("estimates", j(json!({ "from": "my-study" })))]);
    s["study"]["id"] = json!("other-study");
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("W-REF-001", "question.hypotheses[0].estimates"), STRAY]
    );
}

#[test]
fn power_at_must_be_on_the_claimed_side() {
    let dir = study_dir();
    let at = |claim: Value, statistic: Value, power_at: f64| {
        let s = edited(&[
            hyp("claim", j(claim)),
            hyp("statistic", j(statistic)),
            hyp("power_at", j(json!(power_at))),
        ]);
        codes_paths(&named(&s, dir.path()))
            .iter()
            .any(|(c, _)| *c == "E-CNF-001")
    };
    let mean = json!({ "mean": [-50.0, 50.0] });
    let median = json!({ "quantile": 0.5 });
    for (claim, power_at, refused) in [
        (json!({ "below": 4.0 }), 5.0, true),
        (json!({ "below": 4.0 }), 4.0, true),
        (json!({ "below": 4.0 }), 2.0, false),
        (json!({ "above": 4.0 }), 4.0, true),
        (json!({ "above": 4.0 }), 2.0, true),
        (json!({ "above": 4.0 }), 6.0, false),
        (json!({ "within": [-1.0, 1.0] }), -1.0, true),
        (json!({ "within": [-1.0, 1.0] }), 1.0, true),
        (json!({ "within": [-1.0, 1.0] }), -2.0, true),
        (json!({ "within": [-1.0, 1.0] }), 0.0, false),
        // Inside the range of a cluster mean, ends included; a quantile has no range.
        (json!({ "below": 0.0 }), -50.0, false),
        (json!({ "below": 0.0 }), -50.1, true),
        (json!({ "above": 0.0 }), 50.0, false),
        (json!({ "above": 0.0 }), 50.1, true),
    ] {
        assert_eq!(
            at(claim.clone(), mean.clone(), power_at),
            refused,
            "{claim} at {power_at}"
        );
    }
    assert!(!at(json!({ "below": 0.0 }), median.clone(), -500.0));
    assert!(at(json!({ "below": 0.0 }), median, 0.0));
    let rule = v0().iter().find(|r| r.code == "E-CNF-001").unwrap();
    assert_eq!(
        rule.problem,
        "A confirmatory hypothesis has no power_at strictly on its claimed side, or power_at lies outside the range of its mean statistic."
    );
}

#[test]
fn each_stratum_needs_its_own_clusters() {
    // 26 clusters of one unit in each of two strata. At sd 2 the gate needs 47 per stratum.
    let mut list = inputs(0, 1).as_array().unwrap().clone();
    for (i, stratum) in (0..52).map(|i| (i, if i < 26 { "code" } else { "article" })) {
        let mut c = input(&format!("texts/c{i:02}.txt"), "confirmation", 1);
        c["stratum"] = json!(stratum);
        list.push(c);
    }
    list[1]["stratum"] = json!("code");
    let base = [
        ("/inputs", j(Value::Array(list))),
        ("/design/units_per_cluster", j(json!(1))),
    ];
    let dir = study_dir();
    let run = |strata: Value| {
        let mut e = and(near(), base.to_vec());
        e.push(hyp("strata", j(strata)));
        named(&edited(&e), dir.path())
            .into_iter()
            .map(|d| (d.path, d.problem))
            .collect::<Vec<_>>()
    };
    let short = |s: &str| {
        (
            "question.hypotheses[0]".to_string(),
            format!(
                "The confirmation sample is too small. Stratum {s} has 26 of the 47 clusters the power gate needs."
            ),
        )
    };
    assert_eq!(
        run(json!(["code", "article"])),
        [short("code"), short("article")]
    );
    assert_eq!(run(json!(["article"])), [short("article")]);
    // Pooled, the same 52 clusters pass the z floor, and the gate simulates.
    let pooled = run(json!([]));
    assert_eq!(pooled.len(), 1);
    assert!(pooled[0].1.starts_with(SIM), "{pooled:?}");
}

#[test]
fn two_confirmation_inputs_with_the_same_data_count_once() {
    // 16 clusters pass where 16 are needed; a copy of one, in other case and spacing, is the
    // same cluster.
    let dir = study_dir();
    write(dir.path(), "texts/s00.txt", b"selection text");
    for i in 0..16 {
        write(
            dir.path(),
            &format!("texts/c{i:02}.txt"),
            format!("text {i}").as_bytes(),
        );
    }
    let spec = edited(&power_edits(5, 16));
    assert!(named(&spec, dir.path()).is_empty());
    write(dir.path(), "texts/c15.txt", b"TEXT   14");
    assert_eq!(
        named(&spec, dir.path())
            .iter()
            .map(|d| d.problem.as_str())
            .collect::<Vec<_>>(),
        [format!(
            "{SIM}0.00 with 15 clusters in fiction; about 16 per stratum reach 0.80."
        )]
    );
}

#[test]
fn a_copy_in_another_stratum_is_not_a_cluster_of_that_stratum() {
    // 26 code texts and 26 article texts, but the first article text is a copy of the first
    // code text. The analysis keeps the earlier input of a same-data pair, so article has 25.
    let mut list = inputs(0, 1).as_array().unwrap().clone();
    list[1]["stratum"] = json!("code");
    let dir = study_dir();
    for i in 0..52 {
        let stratum = if i < 26 { "code" } else { "article" };
        let path = format!("texts/c{i:02}.txt");
        let text = if i == 26 { 0 } else { i };
        write(dir.path(), &path, format!("text {text}").as_bytes());
        let mut c = input(&path, "confirmation", 1);
        c["stratum"] = json!(stratum);
        list.push(c);
    }
    let mut e = and(
        near(),
        vec![
            ("/inputs", j(Value::Array(list))),
            ("/design/units_per_cluster", j(json!(1))),
        ],
    );
    e.push(hyp("strata", j(json!(["code", "article"]))));
    let got: Vec<String> = (named(&edited(&e), dir.path()).into_iter())
        .map(|d| d.problem)
        .collect();
    let short = |s: &str, n: u64| {
        format!(
            "The confirmation sample is too small. Stratum {s} has {n} of the 47 clusters the power gate needs."
        )
    };
    assert_eq!(got, [short("code", 26), short("article", 25)]);
}

#[test]
fn the_power_gate_uses_the_harmonic_mean_of_the_picked_units_per_cluster() {
    // 11 clusters of 5 units; k of them hold 1 unit. The estimate is the unweighted mean of
    // the cluster means, so a cluster mean has variance sd^2 (icc + (1 - icc) / m) on average
    // over 1 / m: the harmonic mean size. 1 small cluster: 11 / (10 / 5 + 1) = 3.67 units, 13
    // clusters needed; 2: 2.89 units, 17. The arithmetic mean, 4.6 and 4.3, would pass at 11.
    let dir = study_dir();
    let problems = |list: Value| {
        let e = and(near(), vec![("/inputs", j(list))]);
        named(&edited(&e), dir.path())
            .into_iter()
            .map(|d| d.problem)
            .collect::<Vec<_>>()
    };
    let with_small = |k: usize| {
        let mut list = inputs(11, 5);
        for i in 0..k {
            list[2 + i]["units"] = json!(1);
        }
        problems(list)
    };
    // 11 clusters of 5 pass the floor; the simulation follows.
    let none = with_small(0);
    assert!(none.len() == 1 && none[0].starts_with(SIM), "{none:?}");
    let short = |need: u64| {
        format!(
            "The confirmation sample is too small. Stratum fiction has 11 of the {need} clusters the power gate needs."
        )
    };
    assert_eq!(with_small(1), [short(13)]);
    assert_eq!(with_small(2), [short(17)]);
    // An input with 0 units is no cluster: the range rule reports it.
    let mut list = inputs(10, 5);
    list[2]["units"] = json!(0);
    assert_eq!(
        problems(list),
        [
            "The confirmation sample is too small. Stratum fiction has 9 of the 10 clusters the power gate needs."
        ]
    );
    // An input gives at most units_per_cluster: 9 units count as 5, so 9 clusters fall short.
    assert_eq!(
        problems(inputs(9, 9)),
        [
            "The confirmation sample is too small. Stratum fiction has 9 of the 10 clusters the power gate needs."
        ]
    );
}

#[test]
fn an_estimate_written_before_the_analysis_record_is_not_read() {
    // A stray estimate of arm-a with variance 1, then the analysis record and the one it
    // promises, with variance 4. Read, the stray one would size the study too small.
    let early = common::estimate(&[("arm-a", 1.0, json!({}))], "", 1.0, Some(0.0));
    let finished = common::finished(vec![common::estimate(
        &[("arm-a", 1.0, json!({}))],
        "",
        4.0,
        Some(0.0),
    )]);
    let mut bodies = vec![finished[0].clone(), ("estimate", early)];
    bodies.extend(finished[1..].iter().cloned());
    let records = common::records_for("pilot", &bodies);
    let h: Vec<String> = records.iter().map(records::hash).collect();
    let dir = study_dir();
    let b = common::Studies(vec![("pilot", Ok(records))]);
    let pooled = edited(&unstaged(vec![hyp("strata", j(json!([])))]));
    assert_eq!(
        estimate_inputs(&pooled, 0, &with_box(dir.path(), b)),
        Lookup::Found(vec![stratum("", 2.0, 0.0, &[&h[3]])])
    );
}

#[test]
fn two_estimates_of_one_contrast_must_agree() {
    let a = |hypothesis: &str, var: f64, icc: f64| {
        let mut e = common::estimate(&[("arm-a", 1.0, json!({}))], "", var, Some(icc));
        e["hypothesis"] = json!(hypothesis);
        e
    };
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    // Two hypotheses of the pilot on one contrast: the same values, both records frozen.
    let same = vec![a("H1", 4.0, 0.1), a("H2", 4.0, 0.1)];
    let h = hashes(same.clone());
    assert_eq!(
        inputs_of(&pooled, same),
        Lookup::Found(vec![stratum("", 2.0, 0.1, &[&h[2], &h[3]])])
    );
    // Other values for one key: no one estimate to take.
    let detail = format!(
        "{NO_MATCH} Study pilot holds 2 estimates of this contrast in the pooled group, with different variances or iccs."
    );
    for held in [
        vec![a("H1", 4.0, 0.1), a("H2", 9.0, 0.1)],
        vec![a("H1", 4.0, 0.1), a("H2", 4.0, 0.2)],
    ] {
        assert_eq!(
            missing(&pooled, holding(held)),
            [(ESTIMATES.to_string(), detail.clone())]
        );
    }
}

#[test]
fn the_reference_is_part_of_the_contrast() {
    // The plan's reference runs with other params than the pilot's: other paired values.
    let params = ("/design/conditions/0/params", j(json!({ "bits": 16 })));
    let pooled = unstaged(vec![hyp("strata", j(json!([]))), params.clone()]);
    assert_eq!(
        missing(&pooled, holding(pilot_estimates())),
        [(
            ESTIMATES.to_string(),
            format!("{NO_MATCH} Study pilot has no estimate of this contrast in the pooled group.")
        )]
    );
    let against = common::estimate_against(
        ("exact", json!({ "bits": 16 })),
        &[("arm-a", 1.0, json!({}))],
        "",
        4.0,
        Some(0.0),
    );
    assert!(missing(&pooled, holding(vec![against])).is_empty());
    let rule = v0().iter().find(|r| r.code == "E-CNF-003").unwrap();
    assert!(
        rule.instruction
            .contains("the same reference condition with the same params"),
        "{}",
        rule.instruction
    );
}

#[test]
fn a_negative_icc_counts_as_zero() {
    // An analysis of variance can estimate an icc below 0; the gate takes 0, the larger value.
    let pooled = unstaged(vec![hyp("strata", j(json!([])))]);
    let held = vec![common::estimate(
        &[("arm-a", 1.0, json!({}))],
        "",
        4.0,
        Some(-0.1),
    )];
    let h = hashes(held.clone());
    assert_eq!(
        inputs_of(&pooled, held),
        Lookup::Found(vec![stratum("", 2.0, 0.0, &[&h[2]])])
    );
}

#[test]
fn the_gate_takes_the_largest_need_over_the_bounds() {
    let dir = study_dir();
    let within = |power_at: f64| {
        let mut e = and(near(), power_edits(5, 11));
        e.push(hyp("claim", j(json!({ "within": [-2.0, 2.0] }))));
        e.push(hyp("power_at", j(json!(power_at))));
        named(&edited(&e), dir.path())
            .into_iter()
            .map(|d| d.problem)
            .collect::<Vec<_>>()
    };
    // 2 from each margin needs 3 clusters, so the simulation follows; 0.5 from the upper
    // margin needs 38.
    let far = within(0.0);
    assert!(far.len() == 1 && far[0].starts_with(SIM), "{far:?}");
    assert_eq!(
        within(1.5),
        [
            "The confirmation sample is too small. Stratum fiction has 11 of the 38 clusters the power gate needs."
        ]
    );
}

#[test]
fn each_fault_row_yields_exactly_its_codes_and_paths() {
    let dir = study_dir();
    for row in faults() {
        let d = named(&edited(&row.edits), dir.path());
        assert_eq!(codes_paths(&d), row.want, "{:?}", row.edits);
    }
}

#[test]
fn the_named_rules_are_the_expected_set_and_rows_cover_the_pure_ones() {
    let in_file: BTreeSet<_> = v0()
        .iter()
        .filter(|r| matches!(r.check, rules::Check::Named(_)))
        .map(|r| r.code.clone())
        .collect();
    let want: BTreeSet<String> = [
        "E-LBL-001",
        "E-REF-002",
        "W-REF-001",
        "E-REF-003",
        "E-CNF-001",
        "E-CNF-002",
        "E-CNF-003",
        "E-CNF-004",
        "E-CNF-005",
        "E-CNF-006",
        "E-CNF-007",
        "E-FAM-001",
        "E-FAM-002",
        "E-FAM-003",
        "E-FAM-004",
        "E-FAM-005",
        "E-FAM-006",
        "W-FAM-002",
        "E-REF-001",
        "E-BUD-001",
        "E-END-001",
        "E-END-002",
        "E-MUT-001",
        "E-MUT-002",
        "E-MUT-003",
        "E-MUT-004",
        "E-MUT-005",
        "E-MUT-006",
        "E-MUT-007",
        "E-MUT-008",
        "W-MUT-001",
        "E-ISO-001",
        "E-PTH-001",
        "E-HSH-001",
        "E-HSH-002",
        "E-SEC-001",
        "W-BAS-001",
        "E-BAS-001",
        "E-UNT-001",
        "E-UNT-002",
        "E-SEL-001",
        "E-TYP-001",
        "E-HYP-001",
        "E-HYP-002",
        "E-HYP-003",
        "E-HYP-004",
        "E-STR-001",
        "E-RSV-001",
        "E-RSV-002",
        "E-RSV-003",
        "E-RSV-004",
        "E-RSV-005",
        "E-RPL-001",
        "E-RPL-002",
        "E-RPL-003",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(in_file, want);
    // E-CNF-005 and E-HSH-001 read files and E-STR-001 the stream; their tests are below.
    // E-SEC-001 is in tests/scan.rs. E-FAM-003 and E-FAM-004 read member specs, E-FAM-005
    // the stream and the box records, E-FAM-006 the box records and the plan log, and
    // W-FAM-002 the follow-on specs, and E-CNF-007 the box records and the store:
    // tests/family.rs. E-RPL-001 to E-RPL-003 have their own tests at the end of this file.
    // The basis rules have theirs in tests/rules_basis.rs.
    let in_rows: BTreeSet<String> = faults()
        .iter()
        .flat_map(|r| r.want.iter().map(|w| w.0.to_string()))
        .collect();
    let missing: Vec<_> = want
        .difference(&in_rows)
        .filter(|c| {
            !matches!(
                c.as_str(),
                "W-BAS-001"
                    | "E-BAS-001"
                    | "E-CNF-005"
                    | "E-CNF-007"
                    | "E-HSH-001"
                    | "E-SEC-001"
                    | "E-STR-001"
                    | "E-FAM-003"
                    | "E-FAM-004"
                    | "E-FAM-005"
                    | "E-FAM-006"
                    | "W-FAM-002"
                    | "E-RPL-001"
                    | "E-RPL-002"
                    | "E-RPL-003"
            )
        })
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn boundaries_hold_on_both_sides() {
    let dir = study_dir();
    let passes = |edits: Vec<Edit>| {
        let d = named(&edited(&edits), dir.path());
        assert!(d.is_empty(), "{edits:?}: {d:?}");
    };
    // 16 clusters pass where 15 fail (table), with 1 unit each as with 5.
    passes(power_edits(5, 16));
    passes(power_edits(1, 16));
    passes(vec![("/mutations/depth_cap", j(json!(2)))]);
    passes(vec![("/mutations/depth_cap", j(json!(0)))]);
    passes(vec![("/scope/min_isolation", j(json!(2)))]);
    passes(vec![("/scope/min_isolation", j(json!(0)))]);
    passes(vec![
        ("/mutations/seeds/spawn", j(json!("a/"))),
        ("/mutations/seeds/report", j(json!("b/"))),
    ]);
    for key in ["cpu_hours", "wall_hours", "money_usd"] {
        let mut s = edited(&[
            ("/scope/budget/cpu_hours", j(json!(0.0))),
            ("/scope/budget/wall_hours", j(json!(0.0))),
            ("/scope/budget/money_usd", j(json!(0.0))),
        ]);
        s["scope"]["budget"][key] = json!(0.5);
        assert!(named(&s, dir.path()).is_empty(), "{key}");
    }
    // A `..` component is unsafe; a name that contains two dots is not.
    passes(vec![("/inputs/0/path", j(json!("data/a..b.txt")))]);
    // `a//b` is the same as `a/b`.
    passes(vec![("/inputs/0/path", j(json!("data//x.txt")))]);
    for when in ["H1.pass", "H1.fail"] {
        passes(route(one(when, "f.toml")));
    }
    // The planted-spawn template: depth 2, declared trigger, exploratory.
    let p = spec_at("../../templates/planted-spawn.toml");
    assert!(named(&p, dir.path()).is_empty());
}

#[test]
fn declared_triggers_need_a_depth_cap_of_at_least_one() {
    let dir = study_dir();
    let codes = |edits: Vec<Edit>| -> Vec<String> {
        (named(&edited(&edits), dir.path()).into_iter())
            .map(|d| format!("{} {}", d.code, d.path))
            .collect()
    };
    let cap = |n: u8| ("/mutations/depth_cap", j(json!(n)));
    assert_eq!(
        codes(triggered(vec![cap(0)])),
        ["E-MUT-001 mutations.depth_cap"]
    );
    assert!(codes(triggered(vec![cap(1)])).is_empty());
    assert!(codes(vec![cap(0)]).is_empty());
    // An inert legacy trigger spawns nothing.
    let old = codes(triggered(vec![legacy(), cap(0)]));
    assert!(!old.iter().any(|c| c.starts_with("E-MUT-001")), "{old:?}");
}

#[test]
fn power_gate_problem_states_both_numbers() {
    let dir = study_dir();
    let d = named(&edited(&and(near(), power_edits(5, 9))), dir.path());
    assert_eq!(codes_paths(&d), [POWER]);
    assert_eq!(
        d[0].problem,
        "The confirmation sample is too small. Stratum fiction has 9 of the 10 clusters the power gate needs."
    );
    let pooled = named(
        &edited(&and(
            near(),
            vec![hyp("strata", j(json!([]))), ("/inputs", j(inputs(9, 5)))],
        )),
        dir.path(),
    );
    assert_eq!(
        pooled[0].problem,
        "The confirmation sample is too small. The pooled group has 9 of the 10 clusters the power gate needs."
    );
}

/// `ok()`'s context with a box whose stream of `log` gives `next`.
fn streamed(dir: &Path, log: &'static str, next: Result<Next, String>) -> CheckCtx {
    CheckCtx {
        records: Box::new(common::Streamed {
            studies: holding(pilot_estimates()),
            log,
            next,
        }),
        ..ctx(dir)
    }
}

/// The z floor's details only: a floor that passes gives way to the simulation.
fn floor_details(d: Vec<Diagnostic>) -> Vec<String> {
    d.into_iter()
        .map(|d| d.problem.rsplit_once(". ").unwrap().1.to_string())
        .filter(|d| d.ends_with(" clusters the power gate needs."))
        .collect()
}

#[test]
fn the_z_floor_sizes_at_the_distance_from_power_at_to_the_margin() {
    // `near()` moved up by 3: margin 3, power_at 2, range [-2, 8]. The distance is still 1,
    // so 5 clusters are short of the same 10; the sum 5 would ask for 1.
    let dir = study_dir();
    let mut e = and(near(), power_edits(5, 5));
    e.extend([
        hyp("claim", j(json!({ "below": 3.0 }))),
        hyp("power_at", j(json!(2.0))),
        hyp("statistic", j(json!({ "mean": [-2.0, 8.0] }))),
    ]);
    assert_eq!(
        floor_details(named(&edited(&e), dir.path())),
        ["Stratum fiction has 5 of the 10 clusters the power gate needs."]
    );
}

#[test]
fn power_gate_uses_the_stream_level_power_share_and_defaults() {
    let dir = study_dir();
    let detail = |edits: Vec<Edit>| floor_details(named(&edited(&edits), dir.path()));
    // The stream's level 0.05 (nine discoveries closed) needs 5 clusters.
    let ninth = Ok(Next {
        slot: 10,
        level: 0.05,
    });
    let at_ninth = |edits: Vec<Edit>| {
        let ctx = streamed(dir.path(), "planlog", ninth.clone());
        floor_details(rules::check_named(&edited(&edits), v0(), &ctx))
    };
    let mut e = and(near(), power_edits(5, 5));
    assert!(at_ninth(e.clone()).is_empty());
    // The first slot's level, 0.005, needs 10.
    assert_eq!(
        detail(e.clone()),
        ["Stratum fiction has 5 of the 10 clusters the power gate needs."]
    );
    e[3] = ("/inputs", j(inputs(4, 5)));
    assert_eq!(
        at_ninth(e),
        ["Stratum fiction has 4 of the 5 clusters the power gate needs."]
    );
    // Higher power needs more clusters.
    let mut e = and(near(), power_edits(5, 11));
    assert!(detail(e.clone()).is_empty());
    e.push(("/design/power", j(json!(0.9))));
    assert_eq!(
        detail(e),
        ["Stratum fiction has 11 of the 12 clusters the power gate needs."]
    );
    // A share of 0.5 halves the level: 11 clusters, each hypothesis.
    let mut halves = shared(&[0.5, 0.5]);
    for i in 0..2 {
        for (field, v) in [
            ("power_at", json!(-1.0)),
            ("statistic", json!({ "mean": [-5.0, 5.0] })),
        ] {
            let ptr: &'static str =
                Box::leak(format!("/question/hypotheses/{i}/{field}").into_boxed_str());
            halves.push((ptr, j(v)));
        }
    }
    halves.extend(power_edits(5, 11));
    assert!(detail(halves.clone()).is_empty());
    halves.extend(power_edits(5, 10));
    assert_eq!(
        detail(halves),
        [
            "Stratum fiction has 10 of the 11 clusters the power gate needs.",
            "Stratum fiction has 10 of the 11 clusters the power gate needs."
        ]
    );
    // An icc of 0.1 raises the need to 14.
    let icc = holding(vec![
        common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(0.1)),
        common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 4.0, Some(0.1)),
    ]);
    let spec = edited(&and(near(), power_edits(5, 11)));
    let d = rules::check_named(&spec, v0(), &with_box(dir.path(), icc));
    assert!(
        d[0].problem
            .ends_with("Stratum fiction has 11 of the 14 clusters the power gate needs."),
        "{}",
        d[0].problem
    );
}

#[test]
fn a_confirmatory_plan_needs_a_level_from_the_stream_of_its_log() {
    let dir = study_dir();
    let run = |s: &Value, log, next: Result<Next, String>| {
        quiet(rules::check_named(
            s,
            v0(),
            &streamed(dir.path(), log, next),
        ))
    };
    const NO_LEVEL: &str = "The stream gives this confirmatory study no level.";
    // Slot 11 has level 0. E-STR-001 alone: the power gate has no level to size at.
    let beyond = || {
        Ok(Next {
            slot: 11,
            level: 0.0,
        })
    };
    let d = run(&ok(), "planlog", beyond());
    assert_eq!(codes_paths(&d), [("E-STR-001", "study.mode")]);
    assert_eq!(
        d[0].problem,
        format!("{NO_LEVEL} Slot 11 is beyond the 10 slots of the planlog stream.")
    );
    // A stream log that cannot be read fails closed.
    let d = run(&ok(), "planlog", Err("line 1 is not a whole record".into()));
    assert_eq!(codes_paths(&d), [("E-STR-001", "study.mode")]);
    assert_eq!(
        d[0].problem,
        format!("{NO_LEVEL} The planlog stream cannot be read: line 1 is not a whole record.")
    );
    // A test study takes its level from the test stream.
    let testing = edited(&[("/study/test_log", j(json!(true)))]);
    let d = run(&testing, "planlog", beyond());
    assert_eq!(
        d[0].problem,
        format!("{NO_LEVEL} The testlog stream cannot be read: no testlog stream here.")
    );
    let first = || {
        Ok(Next {
            slot: 1,
            level: 0.005,
        })
    };
    assert!(run(&testing, "testlog", first()).is_empty());
    assert!(run(&ok(), "planlog", first()).is_empty());
    // An exploratory plan takes no level; a test_log that is not a bool is the generic
    // rules', and the gate skips it.
    let exploratory = edited(&exploring(vec![]));
    assert!(run(&exploratory, "planlog", Err("unread".into())).is_empty());
    let mistyped = edited(&[("/study/test_log", j(json!("yes")))]);
    assert!(run(&mistyped, "planlog", Err("unread".into())).is_empty());
}

/// `ok()`'s box, whose first stream read fails, as a read torn by a concurrent write would,
/// and whose later reads give the first slot. It counts its stream reads.
struct Torn {
    studies: common::Studies,
    reads: Rc<std::cell::Cell<u32>>,
}

impl BoxRecords for Torn {
    fn study(&self, id: &str) -> Result<Option<Vec<records::Record>>, String> {
        self.studies.study(id)
    }

    fn spec(&self, id: &str) -> Result<Option<Vec<u8>>, String> {
        self.studies.spec(id)
    }

    fn stream_next(&self, _: &str) -> Result<Next, String> {
        self.reads.set(self.reads.get() + 1);
        if self.reads.get() == 1 {
            Err("line 2 is not a whole record".into())
        } else {
            Ok(Next {
                slot: 1,
                level: 0.005,
            })
        }
    }

    fn stream_closed(&self, _: &str, _: &str, _: u64) -> Result<bool, String> {
        Ok(false)
    }

    fn locked_members(&self) -> Result<Vec<String>, String> {
        self.studies.locked_members()
    }

    fn unopened(&self) -> Result<Vec<String>, String> {
        self.studies.unopened()
    }

    fn family_of(&self, study: &str) -> Result<Option<ignorarium::family::Found>, String> {
        self.studies.family_of(study)
    }
}

/// A box that counts the reads of a study's records.
struct Counted {
    studies: common::Studies,
    reads: Rc<std::cell::Cell<u32>>,
}

impl BoxRecords for Counted {
    fn study(&self, id: &str) -> Result<Option<Vec<records::Record>>, String> {
        self.reads.set(self.reads.get() + 1);
        self.studies.study(id)
    }

    fn spec(&self, id: &str) -> Result<Option<Vec<u8>>, String> {
        self.studies.spec(id)
    }

    fn stream_next(&self, log: &str) -> Result<Next, String> {
        self.studies.stream_next(log)
    }

    fn stream_closed(&self, log: &str, study: &str, slot: u64) -> Result<bool, String> {
        self.studies.stream_closed(log, study, slot)
    }

    fn locked_members(&self) -> Result<Vec<String>, String> {
        self.studies.locked_members()
    }

    fn unopened(&self) -> Result<Vec<String>, String> {
        self.studies.unopened()
    }

    fn family_of(&self, study: &str) -> Result<Option<ignorarium::family::Found>, String> {
        self.studies.family_of(study)
    }
}

#[test]
fn the_power_report_shows_the_simulation_the_rules_ran() {
    let dir = study_dir();
    let reads = Rc::new(std::cell::Cell::new(0));
    let counted = CheckCtx {
        records: Box::new(Counted {
            studies: holding(pilot_estimates()),
            reads: reads.clone(),
        }),
        ..ctx(dir.path())
    };
    assert!(quiet(rules::check_named(&ok(), v0(), &counted)).is_empty());
    let read = reads.get();
    let power = rules::power(&ok(), &counted);
    assert_eq!(power.len(), 1);
    // A second simulation would read the pilot's estimates again.
    assert_eq!(reads.get(), read);
    // Another plan in the same check context is simulated on its own.
    let other = edited(&near());
    let fresh = rules::power(&other, &ctx(dir.path()));
    assert_ne!(fresh, power);
    assert_eq!(rules::power(&other, &counted), fresh);
    assert!(reads.get() > read);
}

#[test]
fn every_rule_of_one_check_sees_one_stream_read() {
    let dir = study_dir();
    let reads = Rc::new(std::cell::Cell::new(0));
    let torn = Torn {
        studies: holding(pilot_estimates()),
        reads: reads.clone(),
    };
    let ctx = CheckCtx {
        records: Box::new(rules::ReadOnce::new(torn)),
        ..ctx(dir.path())
    };
    // The gate reads first. Had a later rule read again, it would see a level and pass a plan
    // the gate never sized.
    let d = quiet(rules::check_named(&ok(), v0(), &ctx));
    assert_eq!(codes_paths(&d), [("E-STR-001", "study.mode")]);
    assert!(
        d[0].problem
            .ends_with("The planlog stream cannot be read: line 2 is not a whole record."),
        "{}",
        d[0].problem
    );
    // What check shows and register spends is that read too: an error, never no level.
    assert_eq!(
        rules::granted(&ok(), &ctx),
        Err("line 2 is not a whole record".to_string())
    );
    assert!(rules::power(&ok(), &ctx).is_empty());
    assert_eq!(reads.get(), 1);
    // An exploratory plan takes no level and reads nothing.
    let exploratory = edited(&exploring(vec![]));
    assert_eq!(rules::granted(&exploratory, &ctx), Ok(None));
    assert_eq!(reads.get(), 1);
}

/// A box that answers every closed-slot question with `closed`, for `(planlog, pilot, 3)`.
struct Slots(Result<bool, String>);

impl BoxRecords for Slots {
    fn study(&self, _: &str) -> Result<Option<Vec<records::Record>>, String> {
        Ok(None)
    }

    fn spec(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    fn stream_next(&self, _: &str) -> Result<Next, String> {
        Err("not read".into())
    }

    fn stream_closed(&self, log: &str, study: &str, slot: u64) -> Result<bool, String> {
        assert_eq!((log, study, slot), ("planlog", "pilot", 3));
        self.0.clone()
    }

    fn locked_members(&self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }

    fn unopened(&self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }

    fn family_of(&self, _: &str) -> Result<Option<ignorarium::family::Found>, String> {
        Ok(None)
    }
}

#[test]
fn read_once_passes_closed_slots_through() {
    for closed in [Ok(false), Ok(true), Err("bad line".to_string())] {
        let once = rules::ReadOnce::new(Slots(closed.clone()));
        assert_eq!(once.stream_closed("planlog", "pilot", 3), closed);
    }
}

#[test]
fn confirmatory_rules_do_not_fire_in_exploratory_mode() {
    let dir = study_dir();
    let s = edited(&[
        ("/study/mode", j(json!("exploratory"))),
        UNDECLARED,
        hyp("claim", None),
        hyp("alpha_share", j(json!(0.0))),
        hyp("strata", j(json!([]))),
        ("/inputs", j(inputs(0, 5))),
    ]);
    assert!(named(&s, dir.path()).is_empty());
    // A claim with its power_at on the wrong side, too few clusters, and a reference to this
    // study or to one that has not run: none of it is read in an exploratory study.
    for estimates in ["my-study", "later"] {
        let s = edited(&exploring(vec![
            hyp("power_at", j(json!(1.0))),
            hyp("estimates", j(json!({ "from": estimates }))),
            ("/inputs", j(inputs(2, 5))),
        ]));
        assert!(named(&s, dir.path()).is_empty(), "{estimates}");
    }
    let s = edited(&exploring(vec![("/inputs", j(inputs(2, 5)))]));
    assert!(named(&s, dir.path()).is_empty());
    assert!(named(&edited(&exploring(shared(&[0.5, 0.4]))), dir.path()).is_empty());
    // And E-LBL-001 does not fire in confirmatory mode.
    let s = edited(&[("/study/label", j(json!("confirmed")))]);
    assert!(named(&s, dir.path()).is_empty());
}

const WHEN: (&str, &str) = ("E-END-001", "scope.end_of_run.follow_on[0].when");

#[test]
fn done_routes_whatever_the_result() {
    let dir = study_dir();
    // `done` needs no claim: it holds in a confirmatory plan and beside a descriptive one.
    for edits in [
        route(one("done", "f.toml")),
        exploring(route(one("done", "f.toml"))),
        exploring(and(
            vec![("/question/hypotheses", j(json!([descriptive("P1")])))],
            route(one("done", "f.toml")),
        )),
    ] {
        assert!(named(&edited(&edits), dir.path()).is_empty(), "{edits:?}");
    }
    // Only the bare word: `done` is no hypothesis id and takes no suffix.
    for when in ["Done", "done.pass", "H1.done", "done "] {
        let d = named(&edited(&route(one(when, "f.toml"))), dir.path());
        assert_eq!(codes_paths(&d), [WHEN], "{when}");
    }
    let d = named(&edited(&route(one("H1.pass", "f.toml"))), dir.path());
    assert!(d.is_empty());
    assert_eq!(
        v0().iter()
            .find(|r| r.code == "E-END-001")
            .unwrap()
            .instruction,
        "For route follow-on, list at least one follow_on entry. Write each when as done, which runs the follow-on whatever the result, or as <hypothesis id>.pass or <hypothesis id>.fail, using a hypothesis that has a claim."
    );
}

#[test]
fn an_exploratory_claim_may_route_on_pass() {
    let dir = study_dir();
    for when in ["H1.pass", "H1.fail"] {
        let d = named(&edited(&exploring(route(one(when, "f.toml")))), dir.path());
        assert!(d.is_empty(), "{when}: {d:?}");
    }
    // A descriptive hypothesis has no pass or fail.
    for when in ["P1.pass", "P1.fail"] {
        let d = named(&edited(&exploring(route(one(when, "f.toml")))), dir.path());
        assert_eq!(codes_paths(&d), [WHEN], "{when}");
    }
}

#[test]
fn alpha_shares_that_miss_one_state_their_sum() {
    let dir = study_dir();
    let d = named(&edited(&shared(&[0.5, 0.4])), dir.path());
    assert_eq!(
        d[0].problem,
        "A confirmatory hypothesis has no alpha share above 0 and at most 1, or the shares do not sum to 1. The shares sum to 0.9."
    );
    let d = named(&edited(&[hyp("alpha_share", j(json!(0.0)))]), dir.path());
    assert_eq!(
        d[0].problem,
        "A confirmatory hypothesis has no alpha share above 0 and at most 1, or the shares do not sum to 1."
    );
}

#[test]
fn the_template_claim_example_passes_once_uncommented() {
    let dir = study_dir();
    for t in ["numeric-ablation", "planted-spawn"] {
        let text = std::fs::read_to_string(format!("../../templates/{t}.toml")).unwrap();
        let v = ignorarium::spec::parse(common::with_claim(text).as_bytes())
            .unwrap()
            .value;
        let h = &v["question"]["hypotheses"][0];
        assert!(h["claim"].is_object() && h["statistic"].is_object(), "{t}");
        assert!(h["alpha_share"].is_number(), "{t}");
        let (_, _, d) = rules::check_all(&v, v0(), &ctx(dir.path()));
        let errors: Vec<_> = d.iter().filter(|x| x.severity == Severity::Error).collect();
        assert!(errors.is_empty(), "{t}: {errors:?}");
    }
}

fn junk() -> Vec<Value> {
    vec![
        json!("text"),
        json!(7),
        json!(i64::MAX),
        json!(-1.5),
        json!([]),
        json!([1, "a"]),
        json!({}),
        json!(true),
    ]
}

fn nodes(v: &Value, ptr: &str, out: &mut Vec<String>) {
    let children: Vec<(String, &Value)> = match v {
        Value::Object(m) => m.iter().map(|(k, c)| (format!("{ptr}/{k}"), c)).collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{ptr}/{i}"), c))
            .collect(),
        _ => vec![],
    };
    for (p, c) in children {
        out.push(p.clone());
        nodes(c, &p, out);
    }
}

#[test]
fn named_checks_never_panic_on_missing_or_mistyped_fields() {
    let dir = study_dir();
    assert!(named(&json!({}), dir.path()).is_empty());
    let template = spec_at("../../templates/numeric-ablation.toml");
    let strings: serde_json::Map<String, Value> = template
        .as_object()
        .unwrap()
        .keys()
        .map(|k| (k.clone(), json!("x")))
        .collect();
    named(&Value::Object(strings), dir.path());
    // A rich confirmatory plan with every node replaced by each junk value, and removed. Its 9
    // clusters fail the z floor, so few variants reach the slower simulation.
    let mut base = edited(&and(
        route(one("H1.pass", "f.toml")),
        and(near(), power_edits(5, 9)),
    ));
    set(&mut base, "/inputs/0/role", j(json!("confirmation")));
    set(&mut base, "/inputs/0/path", j(json!("f.toml")));
    let mut ptrs = vec![];
    nodes(&base, "", &mut ptrs);
    assert!(ptrs.len() > 100);
    let mut ran = 0;
    for ptr in &ptrs {
        for v in junk() {
            let mut s = base.clone();
            set(&mut s, ptr, Some(v));
            named(&s, dir.path());
            ran += 1;
        }
        let parent = ptr.rsplit_once('/').unwrap().0;
        if base.pointer(parent).is_some_and(Value::is_object) {
            let mut s = base.clone();
            set(&mut s, ptr, None);
            named(&s, dir.path());
        }
    }
    assert!(ran > 600);
}

// ---- checks that read files ----

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// `ok()` with its first input at `path`, pinned by `sha`, in `role`, with units and a stratum.
fn with_input(path: &str, sha: &str, role: &str) -> Value {
    let mut s = ok();
    set(&mut s, "/inputs/0/path", j(json!(path)));
    set(&mut s, "/inputs/0/sha256", j(json!(sha)));
    set(&mut s, "/inputs/0/role", j(json!(role)));
    set(&mut s, "/inputs/0/units", j(json!(5)));
    set(&mut s, "/inputs/0/stratum", j(json!("fiction")));
    s
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

#[test]
fn input_hash_must_match_the_file() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/a.txt", b"abc");
    let run = |path: &str, sha: &str| named(&with_input(path, sha, "calibration"), dir.path());
    assert!(run("data/a.txt", ABC).is_empty());
    let hsh = [("E-HSH-001", "inputs[0].sha256")];
    assert_eq!(codes_paths(&run("data/a.txt", &"0".repeat(64))), hsh);
    // A missing file with a hash fires. Without a hash only the generic warning applies.
    assert_eq!(codes_paths(&run("data/none.txt", ABC)), hsh);
    assert!(run("data/none.txt", "").is_empty());
    // An empty hash on an existing file is not compared.
    assert!(run("data/a.txt", "").is_empty());
    // A folder is not a file.
    assert_eq!(codes_paths(&run("data", ABC)), hsh);
}

#[test]
fn missing_hash_is_a_warning_from_the_generic_rule() {
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    let w = |s: &Value| -> Vec<Diagnostic> {
        rules::check_generic(s, v0())
            .into_iter()
            .filter(|x| x.code == "W-HSH-001")
            .collect()
    };
    let d = w(&s);
    assert_eq!(
        codes_paths(&d),
        [
            ("W-HSH-001", "inputs[0].sha256"),
            ("W-HSH-001", "inputs[1].sha256")
        ]
    );
    assert_eq!(d[0].severity, Severity::Warning);
    assert_eq!(
        d[0].instruction,
        "Pin the input: add its SHA-256, 64 lowercase hex characters."
    );
    set(&mut s, "/inputs/0/sha256", j(json!(ABC)));
    set(&mut s, "/inputs/1/sha256", j(json!(ABC)));
    assert!(w(&s).is_empty());
}

#[test]
fn follow_on_files_are_found_under_the_study_folder() {
    let dir = tempfile::tempdir().unwrap();
    let s = edited(&route(json!([
        { "when": "H1.pass", "spec": "follow/a.toml" },
        { "when": "H1.fail", "spec": "follow/b.toml" },
    ])));
    write(dir.path(), "follow/a.toml", b"x = 1\n");
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("E-END-002", "scope.end_of_run.follow_on[1].spec")]
    );
    write(dir.path(), "follow/b.toml", b"x = 1\n");
    assert!(named(&s, dir.path()).is_empty());
}

type Seen = Rc<RefCell<Vec<(String, String)>>>;

struct Fake {
    exact: Option<String>,
    normalized: Option<String>,
    seen: Seen,
}

impl PriorUse for Fake {
    fn used_where(
        &self,
        exact: &str,
        normalized: &str,
        _: &dyn Fn(u64) -> bool,
    ) -> Result<Option<String>, PriorError> {
        self.seen
            .borrow_mut()
            .push((exact.into(), normalized.into()));
        if self.exact.as_deref() == Some(exact) {
            return Ok(Some("entry-exact".into()));
        }
        if self.normalized.as_deref() == Some(normalized) {
            return Ok(Some("entry-norm".into()));
        }
        Ok(None)
    }
}

struct Broken;

impl PriorUse for Broken {
    fn used_where(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(u64) -> bool,
    ) -> Result<Option<String>, PriorError> {
        Err(PriorError("leaf 3 is not a leaf".into()))
    }
}

#[test]
fn an_unreadable_plan_log_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let d = fresh(
        &with_input("d.txt", "", "confirmation"),
        dir.path(),
        Box::new(Broken),
    );
    assert_eq!(codes_paths(&d), [("E-CNF-005", "inputs[0].path")]);
    assert!(
        d[0].problem
            .ends_with("The plan log cannot be read: leaf 3 is not a leaf."),
        "{}",
        d[0].problem
    );
}

fn fake(exact: Option<&str>, normalized: Option<&str>) -> (Box<dyn PriorUse>, Seen) {
    let seen: Seen = Rc::default();
    let p = Fake {
        exact: exact.map(Into::into),
        normalized: normalized.map(Into::into),
        seen: seen.clone(),
    };
    (Box::new(p), seen)
}

fn fresh(spec: &Value, dir: &Path, prior: Box<dyn PriorUse>) -> Vec<Diagnostic> {
    quiet(rules::check_named(spec, v0(), &ctx_with(dir, prior)))
}

#[test]
fn reused_confirmation_data_is_refused_naming_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let (prior, seen) = fake(Some(ABC), None);
    let d = fresh(&with_input("d.txt", "", "confirmation"), dir.path(), prior);
    assert_eq!(codes_paths(&d), [("E-CNF-005", "inputs[0].path")]);
    assert!(
        d[0].problem.ends_with("The earlier entry is entry-exact."),
        "{}",
        d[0].problem
    );
    assert_eq!(seen.borrow().len(), 1);
    // Other roles are not asked.
    for role in ["selection", "calibration", "model"] {
        let (prior, seen) = fake(Some(ABC), None);
        assert!(fresh(&with_input("d.txt", "", role), dir.path(), prior).is_empty());
        assert!(seen.borrow().is_empty(), "{role}");
    }
    // Unknown data passes.
    let (prior, _) = fake(Some("nope"), Some("nope"));
    assert!(fresh(&with_input("d.txt", "", "confirmation"), dir.path(), prior).is_empty());
}

#[test]
fn selection_data_used_earlier_passes() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let (prior, _) = fake(Some(ABC), Some(&normalized_sha256("abc")));
    assert!(fresh(&with_input("d.txt", "", "selection"), dir.path(), prior).is_empty());
}

#[test]
fn confirmation_data_used_earlier_still_fails() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let (prior, _) = fake(Some(ABC), None);
    let d = fresh(&with_input("d.txt", "", "confirmation"), dir.path(), prior);
    assert_eq!(codes_paths(&d), [("E-CNF-005", "inputs[0].path")]);
}

#[test]
fn reuse_is_found_through_the_normalized_hash_too() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"Alpha \r\n  BETA\n");
    let (prior, seen) = fake(None, Some(&normalized_sha256("alpha beta")));
    let d = fresh(&with_input("d.txt", "", "confirmation"), dir.path(), prior);
    assert!(
        d[0].problem.ends_with("The earlier entry is entry-norm."),
        "{}",
        d[0].problem
    );
    assert_eq!(seen.borrow()[0].0, sha256_hex(b"Alpha \r\n  BETA\n"));
}

#[test]
fn non_utf8_data_passes_an_empty_normalized_hash() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = [0xff_u8, 0xfe, 0x00];
    write(dir.path(), "d.bin", &bytes);
    let (prior, seen) = fake(None, None);
    assert!(fresh(&with_input("d.bin", "", "confirmation"), dir.path(), prior).is_empty());
    assert_eq!(*seen.borrow(), [(sha256_hex(&bytes), String::new())]);
}

#[test]
fn freshness_skips_missing_unsafe_and_exploratory_inputs() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let known = normalized_sha256("abc");
    let (prior, seen) = fake(Some(ABC), Some(&known));
    assert!(
        fresh(
            &with_input("gone.txt", "", "confirmation"),
            dir.path(),
            prior
        )
        .is_empty()
    );
    assert!(seen.borrow().is_empty());
    let (prior, seen) = fake(Some(ABC), Some(&known));
    let d = fresh(
        &with_input("../d.txt", "", "confirmation"),
        dir.path(),
        prior,
    );
    assert_eq!(codes_paths(&d), [("E-PTH-001", "inputs[0].path")]);
    assert!(seen.borrow().is_empty());
    let (prior, seen) = fake(Some(ABC), None);
    let mut s = with_input("d.txt", "", "confirmation");
    set(&mut s, "/study/mode", j(json!("exploratory")));
    set(&mut s, "/pins/deviations", None);
    assert!(fresh(&s, dir.path(), prior).is_empty());
    assert!(seen.borrow().is_empty());
}

#[cfg(unix)]
#[test]
fn symlinks_under_the_study_folder_are_refused_and_never_read() {
    use std::os::unix::fs::symlink;
    let outer = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write(outer.path(), "secret.txt", b"abc");
    write(dir.path(), "real/x.txt", b"abc");
    symlink(outer.path(), dir.path().join("linkdir")).unwrap();
    symlink(
        outer.path().join("secret.txt"),
        dir.path().join("linkfile.txt"),
    )
    .unwrap();
    symlink(dir.path().join("real"), dir.path().join("inner")).unwrap();
    for path in ["linkdir/secret.txt", "linkfile.txt", "inner/x.txt"] {
        let (prior, seen) = fake(Some(ABC), None);
        let d = fresh(&with_input(path, ABC, "confirmation"), dir.path(), prior);
        assert_eq!(codes_paths(&d), [("E-PTH-001", "inputs[0].path")], "{path}");
        assert!(seen.borrow().is_empty(), "{path}");
    }
    let s = edited(&route(one("H1.pass", "linkfile.txt")));
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("E-PTH-001", "scope.end_of_run.follow_on[0].spec")]
    );
    // A linked folder on the way to a follow-on spec.
    let s = edited(&route(one("H1.pass", "inner/x.txt")));
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("E-PTH-001", "scope.end_of_run.follow_on[0].spec")]
    );
    // A real path passes.
    assert!(named(&with_input("real/x.txt", ABC, "calibration"), dir.path()).is_empty());
}

#[test]
fn an_absent_power_says_it_is_missing() {
    let dir = study_dir();
    let d = named(&edited(&[("/design/power", None)]), dir.path());
    assert_eq!(codes_paths(&d), [POWER]);
    assert_eq!(
        d[0].problem,
        "The confirmation sample is too small. Cannot compute power: design.power is absent."
    );
    // A mistyped power skips the gate.
    assert!(named(&edited(&[("/design/power", j(json!("x")))]), dir.path()).is_empty());
    // Only a hypothesis the gate sizes is reported.
    let d = named(
        &edited(&[
            ("/design/power", None),
            ("/question/hypotheses", j(json!([descriptive("P1"), h1()]))),
        ]),
        dir.path(),
    );
    assert_eq!(
        codes_paths(&d),
        [
            ("E-CNF-002", "question.hypotheses[1]"),
            ("E-CNF-006", "question.hypotheses[0].claim")
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_pipe_is_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let ok = std::process::Command::new("mkfifo")
        .arg(dir.path().join("pipe"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    // Run in a thread: a check that opens the pipe blocks forever.
    let (tx, rx) = std::sync::mpsc::channel();
    let (spec, path) = (
        with_input("pipe", ABC, "confirmation"),
        dir.path().to_path_buf(),
    );
    std::thread::spawn(move || {
        let d = named(&spec, &path);
        let got: Vec<_> = d.iter().map(|x| (x.code.clone(), x.path.clone())).collect();
        let _ = tx.send(got);
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the check blocked on a pipe");
    assert_eq!(
        got,
        [("E-HSH-001".to_string(), "inputs[0].sha256".to_string())]
    );
}

// ---- rule loading and gating ----

fn rule_file(extra: &str, check: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("r.toml");
    let text = format!(
        "[[rule]]\ncode = \"X-TST-001\"\nseverity = \"warning\"\nproblem = \"p\"\ninstruction = \"i\"\nwhy = \"w\"\nsources = []\n{extra}\n\
         [[rule.target]]\npath = \"mutations.depth_cap\"\ncheck = \"{check}\"\n"
    );
    std::fs::write(&file, text).unwrap();
    (dir, file)
}

#[test]
fn an_unknown_named_check_is_a_load_error_naming_the_code() {
    let (_dir, file) = rule_file("", "named:no-such-check");
    let e = rules::load(&file).unwrap_err().to_string();
    assert!(
        e.contains("X-TST-001") && e.contains("mutations.depth_cap") && e.contains("no-such-check"),
        "{e}"
    );
}

#[test]
fn a_named_rule_gates_on_when_like_a_generic_one() {
    let (dir, file) = rule_file("when = { mode = \"confirmatory\" }", "named:depth-cap");
    let r = rules::load(&file).unwrap();
    let mut s = edited(&[("/mutations/depth_cap", j(json!(9)))]);
    let c = ctx(dir.path());
    let d = rules::check_named(&s, &r, &c);
    assert_eq!(codes_paths(&d), [("X-TST-001", "mutations.depth_cap")]);
    assert_eq!(d[0].severity, Severity::Warning);
    set(&mut s, "/study/mode", j(json!("exploratory")));
    assert!(rules::check_named(&s, &r, &c).is_empty());
}

#[test]
fn bal_brief_is_refused_with_four_codes() {
    let dir = Path::new("tests/fixtures/specs");
    let s = spec_at("tests/fixtures/specs/bal-brief.toml");
    let confirm = std::fs::read(dir.join("bal-confirm.txt")).unwrap();
    let (prior, _) = fake(Some(&sha256_hex(&confirm)), None);
    let pilot = common::finished(vec![common::estimate(
        &[("arm-a", 1.0, json!({}))],
        "",
        4.0,
        Some(0.0),
    )]);
    let c = CheckCtx {
        records: Box::new(common::Studies(vec![(
            "bal-pilot",
            Ok(common::records_for("bal-pilot", &pilot)),
        )])),
        ..ctx_with(dir, prior)
    };
    let d = rules::check_named(&s, v0(), &c);
    let codes: BTreeSet<_> = d.iter().map(|x| x.code.as_str()).collect();
    for want in ["E-REF-003", "E-CNF-002", "E-CNF-005", "E-CNF-006"] {
        assert!(codes.contains(want), "{want}: {codes:?}");
    }
    let power = d.iter().find(|x| x.code == "E-CNF-002").unwrap();
    assert!(
        power
            .problem
            .ends_with("The pooled group has 1 of the 10 clusters the power gate needs."),
        "{}",
        power.problem
    );
}

#[test]
fn power_gate_numbers_at_the_guard_edges() {
    let dir = study_dir();
    let detail = |edits: Vec<Edit>, b: common::Studies| {
        let d = quiet(rules::check_named(
            &edited(&edits),
            v0(),
            &with_box(dir.path(), b),
        ));
        assert_eq!(d.len(), 1, "{edits:?}");
        d[0].problem.rsplit_once(". ").unwrap().1.to_string()
    };
    let floor = |extra: Vec<Edit>| and(and(near(), power_edits(5, 11)), extra);
    // power 0.999 needs 26 clusters at sd 2 and 5 units per cluster.
    assert_eq!(
        detail(
            floor(vec![("/design/power", j(json!(0.999)))]),
            holding(pilot_estimates())
        ),
        "Stratum fiction has 11 of the 26 clusters the power gate needs."
    );
    // An icc of 1: a cluster is worth one unit, whatever its size.
    let one = |icc| {
        holding(vec![
            common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(icc)),
            common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 4.0, Some(icc)),
        ])
    };
    assert_eq!(
        detail(floor(vec![]), one(1.0)),
        "Stratum fiction has 11 of the 47 clusters the power gate needs."
    );
    // The largest integer saturates instead of overflowing.
    let e = vec![("/design/units_per_cluster", j(json!(i64::MAX)))];
    let d = quiet(rules::check_named(
        &edited(&e),
        v0(),
        &with_box(dir.path(), one(0.0)),
    ));
    assert!(d.is_empty(), "{d:?}");
}

/// `n` clusters of 5 units in each of strata `code` and `article`, 0.64 below the margin, with
/// cluster means in [-4, 4]: a z-test needs 23 clusters per stratum.
fn two_strata(n: usize) -> Vec<Edit> {
    let mut list = inputs(0, 5).as_array().unwrap().clone();
    list[1]["stratum"] = json!("code");
    for (i, stratum) in ["code", "article"].iter().enumerate() {
        for k in 0..n {
            let mut c = input(&format!("texts/c{i}{k:02}.txt"), "confirmation", 5);
            c["stratum"] = json!(stratum);
            list.push(c);
        }
    }
    vec![
        ("/inputs", j(Value::Array(list))),
        hyp("strata", j(json!(["code", "article"]))),
        hyp("power_at", j(json!(-0.64))),
        hyp("statistic", j(json!({ "mean": [-4.0, 4.0] }))),
    ]
}

fn problems(spec: &Value, dir: &Path) -> Vec<String> {
    named(spec, dir).into_iter().map(|d| d.problem).collect()
}

#[test]
fn the_gate_refuses_what_the_z_formula_passes() {
    let dir = study_dir();
    // 22 per stratum fall short of the z floor's 23, and the gate states the floor's numbers.
    let short = |s: &str| {
        format!(
            "The confirmation sample is too small. Stratum {s} has 22 of the 23 clusters the power gate needs."
        )
    };
    assert_eq!(
        problems(&edited(&two_strata(22)), dir.path()),
        [short("code"), short("article")]
    );
    // 26 pass the floor. The e-value test the box runs needs far more: every bound in both
    // strata must reach 1/0.005.
    let spec = edited(&two_strata(26));
    assert_eq!(
        problems(&spec, dir.path()),
        [format!(
            "{SIM}0.00 with 26 clusters in code and 26 in article; about 73 per stratum reach 0.80."
        )]
    );
    assert_eq!(
        rules::power(&spec, &ctx(dir.path())),
        [Power {
            hypothesis: "H1".into(),
            power: 0.0,
            target: 0.8,
            clusters: vec![("code".into(), 26), ("article".into(), 26)],
            needed: Some(73),
            resized: false,
        }]
    );
}

#[test]
fn the_z_floor_fails_without_simulating() {
    // 1 below the margin with 1 unit per cluster a z-test needs 47 clusters. With 46 the gate
    // states the floor's numbers alone. With 47 it passes the floor and simulates the test,
    // which needs nearly twice as many.
    let dir = study_dir();
    let at = |n| problems(&edited(&and(near(), power_edits(1, n))), dir.path());
    assert_eq!(
        at(46),
        [
            "The confirmation sample is too small. Stratum fiction has 46 of the 47 clusters the power gate needs."
        ]
    );
    assert_eq!(
        at(47),
        [format!(
            "{SIM}0.27 with 47 clusters in fiction; about 84 per stratum reach 0.80."
        )]
    );
}

#[test]
fn a_quantile_claim_is_simulated_without_a_floor() {
    let dir = study_dir();
    let median = |extra: Vec<Edit>| {
        let mut e = extra;
        e.push(hyp("statistic", j(json!({ "quantile": 0.5 }))));
        problems(&edited(&e), dir.path())
    };
    // 30 below the margin every unit lies below it, so each cluster scores 1 and the e-value
    // after n clusters is 2.5 x 1.75^(n - 3): 11 clusters reach 1/0.005, 10 do not.
    assert!(median(power_edits(5, 11)).is_empty());
    assert_eq!(
        median(power_edits(5, 10)),
        [format!(
            "{SIM}0.00 with 10 clusters in fiction; about 11 per stratum reach 0.80."
        )]
    );
    // Just below the margin about half the units lie on each side, and 16,384 clusters per
    // stratum do not reach the target.
    assert_eq!(
        median(and(
            power_edits(1, 2),
            vec![hyp("power_at", j(json!(-0.01)))]
        )),
        [format!(
            "{SIM}0.00 with 2 clusters in fiction; 16384 per stratum do not reach 0.80."
        )]
    );
    // Pooled, the count is of clusters.
    assert_eq!(
        median(and(power_edits(5, 10), vec![hyp("strata", j(json!([])))])),
        [format!(
            "{SIM}0.00 with 10 clusters in the pooled group; about 11 clusters reach 0.80."
        )]
    );
    // One cluster, and a target given to three decimals.
    let mut e = power_edits(5, 1);
    e.push(("/design/power", j(json!(0.999))));
    assert_eq!(
        median(e),
        [format!(
            "{SIM}0.00 with 1 cluster in fiction; about 11 per stratum reach 0.999."
        )]
    );
    // Each stratum the claim lists, named in order.
    let mut list = inputs(0, 5).as_array().unwrap().clone();
    for (i, stratum) in ["fiction", "code", "article"].iter().enumerate() {
        for k in 0..2 {
            let mut c = input(&format!("texts/c{i}{k}.txt"), "confirmation", 5);
            c["stratum"] = json!(stratum);
            list.push(c);
        }
    }
    assert_eq!(
        median(vec![
            ("/inputs", j(Value::Array(list))),
            hyp("strata", j(json!(["fiction", "code", "article"]))),
        ]),
        [format!(
            "{SIM}0.00 with 2 clusters in fiction, 2 in code and 2 in article; about 11 per stratum reach 0.80."
        )]
    );
    // The 0.9-quantile of the units at -3: their mean lies 2 sd z(0.9) = 2.56 lower, where
    // 99.7% of units fall below the margin, against the 90% the null allows.
    let tail = vec![
        hyp("statistic", j(json!({ "quantile": 0.9 }))),
        hyp("power_at", j(json!(-3.0))),
    ];
    assert_eq!(
        problems(&edited(&and(power_edits(1, 2), tail)), dir.path()),
        [format!(
            "{SIM}0.00 with 2 clusters in fiction; about 71 per stratum reach 0.80."
        )]
    );
    // 1 below the margin a mean would fail the z floor with 2 clusters; a quantile has no
    // floor, and the simulation states its own numbers.
    assert_eq!(
        median(and(near(), power_edits(5, 2))),
        [format!(
            "{SIM}0.00 with 2 clusters in fiction; about 34 per stratum reach 0.80."
        )]
    );
}

#[test]
fn a_quantile_claim_too_large_to_simulate_fails_closed() {
    // A quantile draws every unit: 15 clusters of 1,000,000 units over 4,000 replicates are
    // 6e10 values, above the simulation's budget. The row cap fires too.
    let dir = study_dir();
    let mut e = power_edits(1_000_000, 15);
    e.push(hyp("statistic", j(json!({ "quantile": 0.5 }))));
    let d = named(&edited(&e), dir.path());
    assert_eq!(
        codes_paths(&d),
        [POWER, ("E-UNT-002", "design.units_per_cluster")]
    );
    assert_eq!(
        d[0].problem,
        "The confirmation sample is too small. Cannot simulate power: it would draw more than 2000 million values."
    );
}

#[test]
fn a_plan_the_simulation_refuses_fails_closed() {
    // An analysis of variance gives no icc above 1; a record that holds one stops the gate.
    let held = |icc| {
        holding(vec![
            common::estimate(&[("arm-a", 1.0, json!({}))], "", 4.0, Some(icc)),
            common::estimate(&[("arm-b", 1.0, json!({ "bits": 4 }))], "", 4.0, Some(icc)),
        ])
    };
    let dir = study_dir();
    let d = quiet(rules::check_named(
        &ok(),
        v0(),
        &with_box(dir.path(), held(1.5)),
    ));
    assert_eq!(
        d.iter()
            .map(|x| (x.code.as_str(), x.problem.as_str()))
            .collect::<Vec<_>>(),
        [(
            "E-CNF-002",
            "The confirmation sample is too small. Cannot simulate power: invalid parameter: icc."
        )]
    );
    assert!(rules::power(&ok(), &with_box(dir.path(), held(1.5))).is_empty());
    assert!(
        quiet(rules::check_named(
            &ok(),
            v0(),
            &with_box(dir.path(), held(1.0))
        ))
        .is_empty()
    );
}

#[test]
fn a_power_that_meets_the_target_exactly_passes_and_searches_nothing() {
    // The seed comes from the check's spec hash, not from design.power, so the same plan
    // simulates the same power at any target: set the target to that power.
    let dir = study_dir();
    // `near()` with 60 clusters simulates a power of about 0.5.
    let mut spec = edited(&and(near(), power_edits(5, 60)));
    let p = rules::power(&spec, &ctx(dir.path()))[0].power;
    assert!((0.5..0.999).contains(&p), "{p}");
    spec["design"]["power"] = json!(p);
    let at = rules::power(&spec, &ctx(dir.path()));
    assert_eq!((at[0].power, at[0].target, at[0].needed), (p, p, None));
    let d = named(&spec, dir.path());
    assert!(d.iter().all(|x| x.code != "E-CNF-002"), "{d:?}");
}

#[test]
fn the_power_is_seeded_by_the_spec_hash_and_the_hypothesis_id() {
    // Two hypotheses alike but for their ids, each sized 1 below the margin on [-5, 5] at half
    // the level with 48 clusters, where the simulated power lies between 0 and 1.
    let dir = study_dir();
    let mut e = shared(&[0.5, 0.5]);
    for k in ["/question/hypotheses/0", "/question/hypotheses/1"] {
        let at = |f: &str| -> &'static str { Box::leak(format!("{k}/{f}").into_boxed_str()) };
        e.push((at("power_at"), j(json!(-1.0))));
        e.push((at("statistic"), j(json!({ "mean": [-5.0, 5.0] }))));
    }
    e.extend(power_edits(5, 48));
    let spec = edited(&e);
    let of = |hash: [u8; 32]| {
        rules::power(
            &spec,
            &CheckCtx {
                spec_hash: hash,
                ..ctx(dir.path())
            },
        )
        .iter()
        .map(|p| p.power)
        .collect::<Vec<_>>()
    };
    let base = of([0; 32]);
    assert_eq!(base.len(), 2);
    assert!(base.iter().all(|p| 0.1 < *p && *p < 0.9), "{base:?}");
    assert_ne!(base[0], base[1]);
    assert_eq!(of([0; 32]), base);
    let other = of([1; 32]);
    assert!(
        other[0] != base[0] && other[1] != base[1],
        "{base:?} {other:?}"
    );
    // An id that fails its format, or that the secret scan flags, shows as <name>.
    for id in [
        "Pasted Key".to_string(),
        format!("{}{}", "AKIA", "Q".repeat(16)),
    ] {
        let mut s = spec.clone();
        s["question"]["hypotheses"][0]["id"] = json!(id);
        assert_eq!(rules::power(&s, &ctx(dir.path()))[0].hypothesis, "<name>");
    }
    assert_eq!(rules::power(&spec, &ctx(dir.path()))[1].hypothesis, "H2");
    // No power is simulated in an exploratory study, or where the z floor fails.
    assert!(rules::power(&edited(&exploring(vec![])), &ctx(dir.path())).is_empty());
    let floor = edited(&and(near(), power_edits(5, 9)));
    assert!(rules::power(&floor, &ctx(dir.path())).is_empty());
}

/// `inputs[0].path` matches `inputs[*].path`, and `params.bits` matches `params.*`.
fn matches_pattern(path: &str, pattern: &str) -> bool {
    let (p, q): (Vec<_>, Vec<_>) = (path.split('.').collect(), pattern.split('.').collect());
    p.len() == q.len()
        && p.iter().zip(&q).all(|(a, b)| match b.strip_suffix("[*]") {
            Some(name) => a
                .strip_prefix(name)
                .is_some_and(|r| r.starts_with('[') && r.ends_with(']')),
            None => *b == "*" || a == b,
        })
}

#[test]
fn every_named_diagnostic_is_reported_at_a_path_its_target_matches() {
    let dir = study_dir();
    let mut seen = BTreeSet::new();
    for row in faults() {
        let d = named(&edited(&row.edits), dir.path());
        for x in &d {
            let ok = v0()
                .iter()
                .filter(|r| r.code == x.code)
                .any(|r| matches_pattern(&x.path, &r.path));
            assert!(ok, "{} at {}", x.code, x.path);
            seen.insert((x.code.clone(), x.path.clone()));
        }
    }
    assert!(seen.len() > 15, "{}", seen.len());
    assert!(matches_pattern("a[12].b", "a[*].b") && !matches_pattern("a.b", "a[*].b"));
    assert!(matches_pattern("a.k.b", "a.*.b") && !matches_pattern("a.k", "a.*.b"));
}

// ---- inputs from the store ----

/// Put `bytes` in the store under `dir` and return its digest and meta.
fn stored(dir: &Path, bytes: &[u8]) -> (String, ignorarium::store::Meta) {
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("f"), bytes).unwrap();
    ignorarium::store::Store::open(dir)
        .unwrap()
        .import(&src.path().join("f"))
        .unwrap()
}

#[test]
fn a_stored_input_passes_without_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, meta) = stored(dir.path(), b"Some  Text");
    let spec = with_input("data/a.txt", &digest, "calibration");
    assert!(named(&spec, dir.path()).is_empty());
    // The store comes first: a different file at the path does not matter.
    write(dir.path(), "data/a.txt", b"other bytes");
    assert!(named(&spec, dir.path()).is_empty());
    let store = ignorarium::store::Store::open(dir.path()).unwrap();
    let got = ignorarium::inputs::spec_hashes(&store, dir.path(), &spec);
    assert_eq!(
        got[0],
        (
            "data/a.txt".to_string(),
            Some((digest, meta.normalized_sha256))
        )
    );
    assert_eq!(got[0].1.as_ref().unwrap().1, normalized_sha256("some text"));
}

#[test]
fn a_stored_input_counts_for_freshness_through_its_meta() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, meta) = stored(dir.path(), b"Some  Text");
    let (prior, seen) = fake(None, Some(&meta.normalized_sha256));
    let d = fresh(
        &with_input("data/a.txt", &digest, "confirmation"),
        dir.path(),
        prior,
    );
    assert_eq!(codes_paths(&d), [("E-CNF-005", "inputs[0].path")]);
    assert!(d[0].problem.ends_with("The earlier entry is entry-norm."));
    assert_eq!(*seen.borrow(), [(digest, meta.normalized_sha256)]);
}

#[test]
fn an_input_in_neither_place_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, _) = stored(dir.path(), b"abc!");
    let run = |path: &str, sha: &str| named(&with_input(path, sha, "calibration"), dir.path());
    let hsh = [("E-HSH-001", "inputs[0].sha256")];
    // The pin names no stored object and no file is there.
    assert_eq!(codes_paths(&run("data/none.txt", ABC)), hsh);
    // The pin is a stored digest: it passes.
    assert!(run("data/none.txt", &digest).is_empty());
    // A pin that is no digest at all, with a file under the path whose hash differs.
    write(dir.path(), "data/a.txt", b"abc");
    assert_eq!(codes_paths(&run("data/a.txt", "xyz")), hsh);
    assert!(run("data/a.txt", ABC).is_empty());
}

#[test]
fn an_input_inside_another_inputs_path_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let with_second = |first: &str, second: &str| {
        let mut s = with_input(first, "", "calibration");
        let mut extra = s["inputs"][0].clone();
        extra["path"] = json!(second);
        s["inputs"].as_array_mut().unwrap().insert(1, extra);
        named(&s, dir.path())
    };
    let nested = [("E-PTH-001", "inputs[1].path")];
    assert_eq!(codes_paths(&with_second("data/a", "data/a/b")), nested);
    // The inner path is flagged whichever comes first.
    assert_eq!(
        codes_paths(&with_second("data/a/b", "data/a")),
        [("E-PTH-001", "inputs[0].path")]
    );
    // An empty path is unsafe, and holds no other input.
    assert_eq!(
        codes_paths(&with_second("", "data/a")),
        [("E-PTH-001", "inputs[0].path")]
    );
    // A shared name prefix is not a shared folder.
    assert!(with_second("data/a", "data/ab").is_empty());
    assert!(with_second("data/a", "data/b/a").is_empty());
    // Another spelling of the same path names the same file: the later input is flagged.
    for other in ["data//a", "data/a/", "data//a//"] {
        assert_eq!(
            codes_paths(&with_second("data/a", other)),
            nested,
            "{other}"
        );
        assert_eq!(
            codes_paths(&with_second(other, "data/a")),
            nested,
            "{other}"
        );
    }
}

#[test]
fn a_stored_input_whose_blob_is_gone_or_changed_is_not_held() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, _) = stored(dir.path(), b"abcdef");
    let blob = dir.path().join("store").join(&digest);
    let spec = with_input("data/none.txt", &digest, "calibration");
    assert!(named(&spec, dir.path()).is_empty());
    let store = ignorarium::store::Store::open(dir.path()).unwrap();
    let hsh = [("E-HSH-001", "inputs[0].sha256")];
    std::fs::remove_file(&blob).unwrap();
    assert_eq!(codes_paths(&named(&spec, dir.path())), hsh);
    // Another size: the check can afford a stat, not a read.
    std::fs::write(&blob, b"abc").unwrap();
    assert_eq!(codes_paths(&named(&spec, dir.path())), hsh);
    assert_eq!(
        ignorarium::inputs::spec_hashes(&store, dir.path(), &spec)[0].1,
        None
    );
    std::fs::remove_file(&blob).unwrap();
    std::fs::create_dir(&blob).unwrap();
    assert_eq!(codes_paths(&named(&spec, dir.path())), hsh);
}

#[test]
fn a_damaged_meta_is_reported_not_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, _) = stored(dir.path(), b"abc");
    let meta = dir.path().join("store/meta").join(format!("{digest}.json"));
    let mut perm = std::fs::metadata(&meta).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&meta, perm).unwrap();
    std::fs::write(&meta, b"not json").unwrap();
    let d = named(
        &with_input("data/none.txt", &digest, "calibration"),
        dir.path(),
    );
    assert_eq!(codes_paths(&d), [("E-HSH-001", "inputs[0].sha256")]);
    assert!(d[0].problem.contains("cannot be read"), "{}", d[0].problem);
}

#[test]
fn a_pin_on_an_unsafe_path_is_left_to_the_path_rule() {
    let dir = tempfile::tempdir().unwrap();
    let d = named(&with_input("../d.txt", ABC, "calibration"), dir.path());
    assert_eq!(codes_paths(&d), [("E-PTH-001", "inputs[0].path")]);
}

#[test]
fn two_inputs_with_one_path_are_not_nested() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = with_input("data/a", "", "calibration");
    let again = s["inputs"][0].clone();
    s["inputs"].as_array_mut().unwrap().insert(1, again);
    assert!(named(&s, dir.path()).is_empty());
}

// ---- clusters: content, units and strata ----

/// `ok()` with its selection input at `sel` and its first confirmation input at `conf`.
fn pair(sel: &str, conf: &str) -> Value {
    let mut s = ok();
    set(&mut s, "/inputs/1/path", j(json!(sel)));
    set(&mut s, "/inputs/2/path", j(json!(conf)));
    s
}

#[test]
fn two_paths_with_the_same_bytes_are_not_disjoint() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"one text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "data/d.txt", b"another text");
    let d = named(&pair("data/s.txt", "data/c.txt"), dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
    assert_eq!(
        d[0].problem,
        "The plan has no confirmation input, or a confirmation or reserve input holds the same data as a selection or calibration input, or a reserve input holds the data of a confirmation input or of an earlier reserve input. It holds the data of inputs[1], a selection input."
    );
    assert!(named(&pair("data/s.txt", "data/d.txt"), dir.path()).is_empty());
    // A selection input that is not there shares nothing.
    assert!(named(&pair("data/none.txt", "data/c.txt"), dir.path()).is_empty());
    // Only confirmation inputs are flagged: a calibration input may hold a selection
    // input's data.
    let mut s = pair("data/d.txt", "data/c.txt");
    set(&mut s, "/inputs/0/path", j(json!("data/d.txt")));
    assert!(named(&s, dir.path()).is_empty());
}

#[test]
fn a_calibration_input_with_the_confirmation_data_is_not_disjoint() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"selection text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "data/k.txt", b"one text");
    write(dir.path(), "data/u.txt", b"ONE  TEXT");
    write(dir.path(), "data/d.txt", b"another text");
    let mut s = pair("data/s.txt", "data/c.txt");
    set(&mut s, "/inputs/0/path", j(json!("data/k.txt")));
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
    assert!(
        d[0].problem
            .ends_with(" It holds the data of inputs[0], a calibration input."),
        "{}",
        d[0].problem
    );
    // The same text in other case and spacing.
    set(&mut s, "/inputs/0/path", j(json!("data/u.txt")));
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
    // Other data passes.
    set(&mut s, "/inputs/0/path", j(json!("data/d.txt")));
    assert!(named(&s, dir.path()).is_empty());
    // A calibration input that is not there shares nothing.
    set(&mut s, "/inputs/0/path", j(json!("data/none.txt")));
    assert!(named(&s, dir.path()).is_empty());
}

#[test]
fn a_folder_input_holds_no_data_to_share() {
    // The box never reads or links a folder as an input, so a folder that holds a copy of
    // the other input's text shares nothing with it. One that holds the confirmation input
    // itself is nested, which the path rule reports.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"selection text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "cal/c.txt", b"one text");
    write(dir.path(), "data/k.txt", b"one text");
    let mut s = pair("data/s.txt", "data/c.txt");
    set(&mut s, "/inputs/0/path", j(json!("data/k.txt")));
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("E-CNF-004", "inputs[2].sha256")]
    );
    // The calibration input is a folder with the confirmation text inside.
    set(&mut s, "/inputs/0/path", j(json!("cal")));
    assert!(named(&s, dir.path()).is_empty());
    // The confirmation input is a folder with the calibration text inside.
    set(&mut s, "/inputs/0/path", j(json!("data/c.txt")));
    set(&mut s, "/inputs/2/path", j(json!("cal")));
    assert!(named(&s, dir.path()).is_empty());
    // The calibration input is the folder that holds the confirmation input.
    let mut s = pair("data/s.txt", "data/c.txt");
    set(&mut s, "/inputs/0/path", j(json!("data")));
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [
            ("E-PTH-001", "inputs[1].path"),
            ("E-PTH-001", "inputs[2].path")
        ]
    );
}

#[test]
fn exploratory_triggers_need_disjoint_selection_and_confirmation_data() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"One  Text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "data/d.txt", b"another text");
    let with = |edits: Vec<Edit>, conf: &str| {
        let mut s = pair("data/s.txt", conf);
        for (p, v) in triggered(edits) {
            set(&mut s, p, v);
        }
        named(&s, dir.path())
    };
    // An exploratory plan with a trigger: the trigger decides on the selection data and the
    // children are tested on the confirmation data.
    let d = with(vec![], "data/c.txt");
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
    assert!(with(vec![], "data/d.txt").is_empty());
    // Without a trigger, or with only an inert legacy one, an exploratory plan may share.
    let none = with(vec![("/mutations/triggers", j(json!([])))], "data/c.txt");
    assert!(none.is_empty(), "{none:?}");
    let old = with(vec![legacy()], "data/c.txt");
    assert_eq!(codes_paths(&old), [("E-MUT-003", "mutations.triggers[0]")]);
    // The rule needs a confirmation input in any plan with a trigger.
    let mut s = pair("data/s.txt", "data/c.txt");
    for (p, v) in triggered(vec![(
        "/inputs",
        j(json!([input("data/s.txt", "selection", 5)])),
    )]) {
        set(&mut s, p, v);
    }
    let found = named(&s, dir.path());
    assert!(
        codes_paths(&found).contains(&("E-CNF-004", "inputs")),
        "{found:?}"
    );
}

#[test]
fn selection_inputs_without_a_stage_pass_when_triggers_exist() {
    let dir = study_dir();
    let at = |edits: Vec<Edit>| {
        let d = named(&edited(&unstaged(edits)), dir.path());
        (d.iter())
            .map(|x| (x.code.clone(), x.path.clone()))
            .collect::<Vec<_>>()
    };
    let pair = |c: &str, p: &str| vec![(c.to_string(), p.to_string())];
    assert!(at(triggered(vec![])).is_empty());
    assert_eq!(
        at(triggered(vec![("/mutations/triggers", j(json!([])))])),
        pair("E-SEL-001", "inputs[1].role")
    );
    // A legacy trigger is inert: it is refused by its own rule, and the stage rule still holds.
    let mut got = at(triggered(vec![legacy()]));
    got.sort();
    assert_eq!(
        got,
        [
            ("E-MUT-003".to_string(), "mutations.triggers[0]".to_string()),
            ("E-SEL-001".to_string(), "inputs[1].role".to_string()),
        ]
    );
}

#[test]
fn the_row_cap_counts_trigger_only_selection_rows_and_child_rows() {
    let dir = study_dir();
    // No stage: the selection rows run the reference and the two conditions the contrast
    // names, the confirmation rows the reference and arm-a, and the 2 children run on the
    // confirmation units. 7 rows per unit in all.
    let at = |units: u64| {
        edited(&triggered(unstaged(vec![
            ("/design/units_per_cluster", j(json!(units))),
            ("/inputs", j(inputs(1, units))),
            contrast(json!({ "arm-a": 1.0, "arm-b": -1.0 })),
        ])))
    };
    let count = |v: &Value| {
        let s = ignorarium::spec::model::Spec::from_value(v).unwrap();
        ignorarium::schedule::rows(&s, &[0; 32], false)
            .unwrap()
            .len()
    };
    let capped = |v: &Value| {
        named(v, dir.path())
            .into_iter()
            .filter(|d| d.code == "E-UNT-002")
            .map(|d| d.problem)
            .collect::<Vec<_>>()
    };
    let under = at(14_285);
    assert_eq!(count(&under), 99_995);
    assert!(capped(&under).is_empty());
    let over = at(14_286);
    assert_eq!(count(&over), 100_002);
    assert_eq!(
        capped(&over),
        [
            "The schedule has more rows than the box allows. It would hold 100002 rows; the cap is 100000."
        ]
    );
}

#[test]
fn an_exploratory_plan_may_calibrate_on_its_confirmation_text() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"selection text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "data/k.txt", b"one text");
    let mut s = pair("data/s.txt", "data/c.txt");
    set(&mut s, "/inputs/0/path", j(json!("data/k.txt")));
    assert_eq!(codes_paths(&named(&s, dir.path())).len(), 1);
    set(&mut s, "/study/mode", j(json!("exploratory")));
    assert!(
        named(&s, dir.path()).iter().all(|d| d.code != "E-CNF-004"),
        "{:?}",
        named(&s, dir.path())
    );
}

#[test]
fn a_case_and_space_copy_is_not_disjoint() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"Alpha  Beta\n");
    write(dir.path(), "data/c.txt", b"alpha beta");
    let d = named(&pair("data/s.txt", "data/c.txt"), dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
}

#[test]
fn binary_inputs_without_a_normalized_hash_are_compared_by_their_bytes() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.bin", &[0xff, 0x00]);
    write(dir.path(), "data/c.bin", &[0xfe, 0x01]);
    write(dir.path(), "data/d.bin", &[0xff, 0x00]);
    assert!(named(&pair("data/s.bin", "data/c.bin"), dir.path()).is_empty());
    let d = named(&pair("data/s.bin", "data/d.bin"), dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
}

#[test]
fn a_stored_selection_input_is_compared_by_its_stored_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let (digest, _) = stored(dir.path(), b"Shared  Text");
    write(dir.path(), "data/c.txt", b"shared text");
    let mut s = pair("data/s.txt", "data/c.txt");
    set(&mut s, "/inputs/1/sha256", j(json!(digest)));
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[2].sha256")]);
}

#[test]
fn a_confirmation_input_without_units_is_refused() {
    let dir = study_dir();
    let mut s = edited(&[("/inputs", j(inputs(36, 5)))]);
    set(&mut s, "/inputs/5/units", None);
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-UNT-001", "inputs[5].units")]);
    assert_eq!(
        d[0].problem,
        "The plan has no selection or confirmation input, or a selection, confirmation or reserve input does not declare its units, or its stratum while the design names strata."
    );
    // The same in exploratory mode.
    set(&mut s, "/study/mode", j(json!("exploratory")));
    set(&mut s, "/pins/deviations", None);
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-UNT-001", "inputs[5].units")]);
    // A mistyped count is the type rule's.
    set(&mut s, "/inputs/5/units", j(json!("five")));
    assert!(named(&s, dir.path()).is_empty());
}

#[test]
fn a_stratum_is_required_when_the_design_names_strata() {
    let dir = study_dir();
    // 37 clusters, so the 35 left in stratum fiction pass the power gate.
    let mut s = edited(&[("/inputs", j(inputs(37, 5)))]);
    set(&mut s, "/inputs/4/stratum", j(json!("")));
    set(&mut s, "/inputs/6/stratum", None);
    let want = [
        ("E-UNT-001", "inputs[4].stratum"),
        ("E-UNT-001", "inputs[6].stratum"),
    ];
    assert_eq!(codes_paths(&named(&s, dir.path())), want);
    set(&mut s, "/design/stratum", j(json!("")));
    assert!(named(&s, dir.path()).is_empty());
    // A mistyped stratum is the type rule's.
    set(&mut s, "/design/stratum", j(json!("genre")));
    set(&mut s, "/inputs/4/stratum", j(json!(7)));
    assert_eq!(
        codes_paths(&named(&s, dir.path())),
        [("E-UNT-001", "inputs[6].stratum")]
    );
}

#[test]
fn the_row_cap_counts_units_conditions_and_repeats_per_stage() {
    let dir = study_dir();
    // Exploratory: the power gate would refuse one confirmation cluster.
    let at = |upc: u64, units: u64, repeats: u64| {
        edited(&[
            ("/study/mode", j(json!("exploratory"))),
            UNDECLARED,
            ("/design/units_per_cluster", j(json!(upc))),
            ("/inputs", j(inputs(1, units))),
            ("/design/repeats", j(json!(repeats))),
        ])
    };
    let cap = [("E-UNT-002", "design.units_per_cluster")];
    // 20,000 selection units x (the reference + 2 candidates), then 20,000 confirmation
    // units x (the reference + the pick), 1 repeat: 100,000 rows.
    assert!(named(&at(20_000, 20_000, 1), dir.path()).is_empty());
    let over = at(20_001, 20_001, 1);
    let d = named(&over, dir.path());
    assert_eq!(codes_paths(&d), cap);
    assert_eq!(
        d[0].problem,
        "The schedule has more rows than the box allows. It would hold 100005 rows; the cap is 100000."
    );
    // The count is the count of the schedule `run` would write.
    let spec = ignorarium::spec::model::Spec::from_value(&over).unwrap();
    let rows = ignorarium::schedule::rows(&spec, &[0; 32], false).unwrap();
    assert_eq!(rows.len(), 100_005);
    // A cluster gives at most units_per_cluster, and at most its own units.
    assert!(named(&at(20_000, 4_000_000_000, 1), dir.path()).is_empty());
    assert!(named(&at(4_000_000_000, 20_000, 1), dir.path()).is_empty());
    // Repeats and each stage's conditions multiply; a condition no stage runs adds no row.
    let cap_only = |s: &Value| -> bool {
        let found = named(s, dir.path());
        codes_paths(&found)
            .into_iter()
            .filter(|c| c.0 != "E-CNF-003")
            .eq(cap.iter().copied())
    };
    assert!(cap_only(&at(20_000, 20_000, 2)));
    // The pilot also measured arm-c as the pick.
    let mut measured = pilot_estimates();
    measured.push(common::estimate(
        &[("arm-c", 1.0, json!({}))],
        "",
        4.0,
        Some(0.0),
    ));
    let grow = |stage: Option<&str>| {
        let mut s = at(20_000, 20_000, 1);
        let ids = s["design"]["conditions"].as_array_mut().unwrap();
        ids.push(json!({ "id": "arm-c" }));
        if let Some(stage) = stage {
            let list = s["design"][stage]["conditions"].as_array_mut().unwrap();
            list.push(json!("arm-c"));
        }
        let c = with_box(dir.path(), holding(measured.clone()));
        rules::check_named(&s, v0(), &c)
    };
    assert_eq!(codes_paths(&grow(Some("selection"))), cap);
    assert_eq!(codes_paths(&grow(Some("confirmation"))), cap);
    assert!(grow(None).is_empty());
    // Without a selection stage, the selection input runs nothing.
    let mut s = at(20_001, 50_000, 1);
    set(&mut s, "/design/selection", None);
    set(
        &mut s,
        "/design/confirmation/conditions",
        j(json!(["arm-a"])),
    );
    assert!(!codes_paths(&named(&s, dir.path())).contains(&cap[0]));
    // The largest counts do not overflow.
    let max = u64::from(u32::MAX);
    assert!(cap_only(&at(max, max, max)));
}

#[test]
fn the_template_selection_example_passes_once_uncommented() {
    let dir = study_dir();
    for t in ["numeric-ablation", "planted-spawn"] {
        let text = std::fs::read_to_string(format!("../../templates/{t}.toml")).unwrap();
        let (start, end) = ("# params = ", "# rule = \"best-mean\"");
        let from = text.find(start).unwrap();
        let to = from + text[from..].find(end).unwrap() + end.len();
        let block: Vec<&str> = text[from..to]
            .lines()
            .map(|l| l.strip_prefix("# ").unwrap())
            .collect();
        let text = format!("{}{}{}", &text[..from], block.join("\n"), &text[to..]);
        let mut v = ignorarium::spec::parse(text.as_bytes()).unwrap().value;
        // The stage needs a selection input, and its pick goes forward.
        set(&mut v, "/inputs/0/role", j(json!("selection")));
        set(&mut v, "/inputs/0/units", j(json!(3)));
        set(&mut v, "/inputs/0/stratum", j(json!("fiction")));
        set(
            &mut v,
            "/design/confirmation/conditions",
            j(json!(["selected"])),
        );
        set(
            &mut v,
            "/question/hypotheses/0/contrast",
            j(json!({ "selected": 1.0 })),
        );
        let (_, _, d) = rules::check_all(&v, v0(), &ctx(dir.path()));
        let errors: Vec<_> = d.iter().filter(|x| x.severity == Severity::Error).collect();
        assert!(errors.is_empty(), "{t}: {errors:?}");
        assert!(v["design"]["selection"].is_object(), "{t}");
    }
}

// ---- conditions taken from an earlier study ----

const BITS: &str = "/design/conditions/2/params/bits";

/// `ok()` with arm-b's `bits` taken from study `chooser`, checked against `b`.
fn param_diags(mode: &str, b: common::Studies) -> Vec<Diagnostic> {
    let dir = study_dir();
    let spec = edited(&[
        ("/study/mode", j(json!(mode))),
        (BITS, j(json!({ "from": "chooser" }))),
    ]);
    rules::check_named(&spec, v0(), &with_box(dir.path(), b))
        .into_iter()
        .filter(|d| d.path.contains(".params."))
        .collect()
}

fn chooser(records: &[(&'static str, Value)]) -> common::Studies {
    common::Studies(vec![(
        "chooser",
        Ok(common::records_for("chooser", records)),
    )])
}

#[test]
fn a_param_from_an_unfinished_study_is_pending() {
    let finished = common::finished_selecting("arm-a", vec![common::arm_a()]);
    // Registered with no analysis record; the analysis record promises an estimate not there.
    let unfinished = || {
        [
            (common::Studies(vec![]), "not registered"),
            (chooser(&finished[..1]), "not finished"),
            (chooser(&finished[..2]), "not finished"),
            (chooser(&finished[..3]), "not finished"),
        ]
    };
    for mode in ["confirmatory", "exploratory"] {
        for (b, which) in unfinished() {
            let d = param_diags(mode, b);
            assert_eq!(
                codes_paths(&d),
                [("W-REF-001", "design.conditions[2].params.bits")],
                "{mode} {which}"
            );
            assert_eq!(d[0].severity, Severity::Warning);
            assert_eq!(
                d[0].problem,
                format!(
                    "A value waits on a study that has not finished. Waits on study chooser, which is {which}."
                )
            );
        }
        // Finished with a selection: nothing waits, and nothing is refused.
        assert!(param_diags(mode, chooser(&finished)).is_empty(), "{mode}");
    }
}

#[test]
fn a_param_from_a_study_without_selection_is_refused() {
    let none = common::finished(vec![common::arm_a()]);
    let path = [("E-REF-002", "design.conditions[2].params.bits.from")];
    for mode in ["confirmatory", "exploratory"] {
        let d = param_diags(mode, chooser(&none));
        assert_eq!(codes_paths(&d), path, "{mode}");
        assert_eq!(d[0].severity, Severity::Error);
        assert_eq!(
            d[0].problem,
            "A reference names this study, or a study that recorded no selection. Study chooser recorded no selection."
        );
    }
    // A log the box cannot read refuses too.
    let broken = common::Studies(vec![("chooser", Err("bad signature".into()))]);
    let d = param_diags("confirmatory", broken);
    assert_eq!(codes_paths(&d), path);
    assert!(
        d[0].problem
            .ends_with("The box cannot read the records of study chooser: bad signature."),
        "{}",
        d[0].problem
    );
    // A study cannot take a condition from itself.
    let dir = study_dir();
    let own = edited(&[(BITS, j(json!({ "from": "my-study" })))]);
    let d = rules::check_named(&own, v0(), &ctx(dir.path()));
    let own: Vec<_> = d.iter().filter(|d| d.path.contains(".params.")).collect();
    assert_eq!(own.len(), 1);
    assert_eq!((own[0].code.as_str(), own[0].path.as_str()), path[0],);
    assert_eq!(
        own[0].problem,
        "A reference names this study, or a study that recorded no selection."
    );
}

#[test]
fn estimate_keys_match_across_studies_with_the_same_resolved_params() {
    // arm-b takes its bits from the condition `chooser` selected. The pilot measured arm-b with
    // bits = "arm-a".
    let measured = |bits: &str| {
        vec![common::estimate(
            &[("arm-b", 1.0, json!({ "bits": bits }))],
            "",
            4.0,
            Some(0.0),
        )]
    };
    let edits = unstaged(vec![
        (BITS, j(json!({ "from": "chooser" }))),
        ("/design/confirmation/conditions", j(json!(["arm-b"]))),
        hyp("contrast", j(json!({ "arm-b": 1.0 }))),
    ]);
    let boxed = |selected: &str, bits: &str| {
        common::Studies(vec![
            (
                "pilot",
                Ok(common::records_for(
                    "pilot",
                    &common::finished(measured(bits)),
                )),
            ),
            (
                "chooser",
                Ok(common::records_for(
                    "chooser",
                    &common::finished_selecting(selected, vec![]),
                )),
            ),
        ])
    };
    // The same resolved params match; another selection is another contrast.
    assert!(missing(&edits, boxed("arm-a", "arm-a")).is_empty());
    assert_eq!(missing(&edits, boxed("arm-b", "arm-a")).len(), 1);
    assert_eq!(missing(&edits, boxed("arm-a", "arm-b")).len(), 1);
    // A reference left pending gives no key to look for: W-REF-001 reports it alone.
    let waiting = common::Studies(vec![(
        "pilot",
        Ok(common::records_for(
            "pilot",
            &common::finished(measured("arm-a")),
        )),
    )]);
    assert!(missing(&edits, waiting).is_empty());
}

#[test]
fn an_estimates_study_that_has_not_finished_waits_while_a_param_waits_too() {
    // arm-b, the contrast's one term, takes its bits from `chooser`, which has not run: the
    // contrast's key is unknown, but a study that has not finished is pending whatever the key.
    let edits = unstaged(vec![
        (BITS, j(json!({ "from": "chooser" }))),
        ("/design/confirmation/conditions", j(json!(["arm-b"]))),
        hyp("contrast", j(json!({ "arm-b": 1.0 }))),
    ]);
    let waits = |b: common::Studies| -> Vec<(String, String)> {
        let dir = study_dir();
        rules::check_named(&edited(&edits), v0(), &with_box(dir.path(), b))
            .into_iter()
            .filter(|d| d.code == "W-REF-001")
            .map(|d| (d.path, d.problem))
            .collect()
    };
    let wait = |path: &str, study: &str, which: &str| {
        (
            path.to_string(),
            format!(
                "A value waits on a study that has not finished. Waits on study {study}, which is {which}."
            ),
        )
    };
    let bits = wait(
        "design.conditions[2].params.bits",
        "chooser",
        "not registered",
    );
    let pilot = common::finished(pilot_estimates());
    for (b, which) in [
        (common::Studies(vec![]), "not registered"),
        (
            common::Studies(vec![(
                "pilot",
                Ok(common::records_for("pilot", &pilot[..1])),
            )]),
            "not finished",
        ),
    ] {
        assert_eq!(
            waits(b),
            [
                wait("question.hypotheses[0].estimates", "pilot", which),
                bits.clone()
            ],
            "{which}"
        );
    }
    // A finished study waits on nothing; only the param does.
    let done = common::Studies(vec![("pilot", Ok(common::records_for("pilot", &pilot)))]);
    assert_eq!(waits(done), [bits]);
}

// ---- the code of a study the plan takes estimates from ----

const REF003: &str =
    "The plan takes estimates from a study that ran other code, and declares no deviation from it.";

/// The problem E-REF-003 states at a hypothesis whose study `pilot` ran `i`, when this plan
/// differs in `parts`: the inputs are listed when they differ, and `""` prints as `none`.
fn ran(i: &Instrument, parts: &str) -> String {
    let none = |x: &str| if x.is_empty() { "none" } else { x }.to_string();
    let listed: Vec<String> = (i.inputs.iter())
        .map(|(path, role, sha)| format!("{path} ({role}, {})", none(sha)))
        .collect();
    let inputs = match (parts.contains("inputs"), listed.is_empty()) {
        (false, _) => String::new(),
        (true, true) => ", and no model or calibration input".into(),
        (true, false) => format!(", and model and calibration inputs {}", listed.join(", ")),
    };
    format!(
        "{REF003} Study pilot ran payload {}, environment {}{inputs}; this plan differs in {parts}.",
        none(&i.payload),
        none(&i.environment)
    )
}

/// A box whose finished study `pilot` ran `instrument`.
fn ran_with(instrument: Instrument) -> common::Studies {
    let records = common::finished_with(instrument, None, pilot_estimates());
    common::Studies(vec![("pilot", Ok(common::records_for("pilot", &records)))])
}

/// The E-REF-003 diagnostics of the plan `edits` make, in a box whose `pilot` ran `instrument`.
fn ref003(dir: &Path, edits: &[Edit], instrument: Instrument) -> Vec<Diagnostic> {
    rules::check_named(&edited(edits), v0(), &with_box(dir, ran_with(instrument)))
        .into_iter()
        .filter(|d| d.code == "E-REF-003")
        .collect()
}

#[test]
fn matching_pins_need_no_deviation() {
    let dir = study_dir();
    let spec = edited(&matched(vec![]));
    assert!(named(&spec, dir.path()).is_empty());
    let analysis = hashes(pilot_estimates())[1].clone();
    assert_eq!(
        rules::borrowed(&spec, &ctx(dir.path())),
        [Borrowed {
            study: "pilot".into(),
            analysis: analysis.clone(),
            instrument: common::instrument(),
            recheck_passed: false,
            differs: vec![],
        }]
    );
    // The base plan pins none of pilot's code.
    assert_eq!(
        rules::borrowed(&ok(), &ctx(dir.path())),
        [Borrowed {
            study: "pilot".into(),
            analysis,
            instrument: common::instrument(),
            recheck_passed: false,
            differs: vec!["payload", "environment", "inputs"],
        }]
    );
}

#[test]
fn a_declared_deviation_clears_the_hit() {
    let dir = study_dir();
    let i = common::instrument();
    assert!(named(&ok(), dir.path()).is_empty());
    let d = named(&edited(&[("/pins/deviations", None)]), dir.path());
    assert_eq!(codes_paths(&d), [SAME]);
    assert_eq!(d[0].problem, ran(&i, "payload, environment, inputs"));
    // Each hypothesis that takes estimates from the study is reported, and one deviation
    // covers them all.
    let two = and(shared(&[0.5, 0.5]), vec![("/pins/deviations", None)]);
    assert_eq!(
        codes_paths(&named(&edited(&two), dir.path())),
        [SAME, ("E-REF-003", "question.hypotheses[1].estimates")]
    );
    assert!(named(&edited(&shared(&[0.5, 0.5])), dir.path()).is_empty());
    // A deviation from another study covers nothing, and names a study the plan takes no
    // estimates from.
    let d = named(
        &edited(&[("/pins/deviations/0/from", j(json!("nobody")))]),
        dir.path(),
    );
    assert_eq!(codes_paths(&d), [SAME, STRAY]);
    assert_eq!(
        d[1].problem,
        format!(
            "{REF003} Only a confirmatory hypothesis with a claim takes estimates, and none takes them from study nobody."
        )
    );
    // A hypothesis without a claim takes no estimates, whatever it names: it is not reported,
    // and a deviation from its study alone names a study the plan takes no estimates from.
    let mut p1 = descriptive("P1");
    p1["estimates"] = json!({ "from": "pilot" });
    let mut later = h1();
    later["estimates"] = json!({ "from": "later" });
    let reported = |edits: &[Edit]| -> Vec<(String, String)> {
        (named(&edited(edits), dir.path()).into_iter())
            .filter(|d| d.code == "E-REF-003")
            .map(|d| (d.code, d.path))
            .collect()
    };
    let both = ("/question/hypotheses", j(json!([h1(), p1.clone()])));
    assert_eq!(
        reported(&[both, ("/pins/deviations", None)]),
        [(SAME.0.to_string(), SAME.1.to_string())]
    );
    let apart = ("/question/hypotheses", j(json!([later, p1])));
    let declared = json!([deviation("later"), deviation("pilot")]);
    assert_eq!(
        reported(&[apart, ("/pins/deviations", j(declared))]),
        [(
            "E-REF-003".to_string(),
            "pins.deviations[1].from".to_string()
        )]
    );
}

#[test]
fn each_part_that_differs_is_named() {
    let dir = study_dir();
    let i = common::instrument();
    let other = "ab".repeat(32);
    let o = other.as_str();
    for (edits, parts) in [
        (vec![("/pins/payload", j(json!(o)))], "payload"),
        (vec![("/pins/environment", j(json!("")))], "environment"),
        (vec![("/pins/environment", j(json!(o)))], "environment"),
        // Another pin, path or role of the model input; another input of the code.
        (vec![("/inputs/0/sha256", j(json!(o)))], "inputs"),
        (vec![("/inputs/0/path", j(json!("model/n.bin")))], "inputs"),
        (vec![("/inputs/0/role", j(json!("calibration")))], "inputs"),
        (
            vec![
                ("/inputs/2", j(model_input())),
                ("/inputs/2/path", j(json!("model/n.bin"))),
            ],
            "inputs",
        ),
        (
            vec![
                ("/pins/payload", j(json!(o))),
                ("/inputs/0/sha256", j(json!(o))),
            ],
            "payload, inputs",
        ),
    ] {
        let d = ref003(dir.path(), &matched(edits.clone()), i.clone());
        assert_eq!(codes_paths(&d), [SAME], "{edits:?}");
        assert_eq!(d[0].problem, ran(&i, parts));
    }
    // The detail names the study's inputs, so the plan can pin them.
    let d = ref003(
        dir.path(),
        &matched(vec![("/inputs/0/sha256", j(json!(o)))]),
        i.clone(),
    );
    assert_eq!(
        d[0].problem,
        format!(
            "{REF003} Study pilot ran payload {}, environment {}, and model and calibration inputs model/m.bin (model, {}); this plan differs in inputs.",
            "cd".repeat(32),
            "ef".repeat(32),
            sha256_hex(common::MODEL)
        )
    );
    let d = ref003(
        dir.path(),
        &matched(vec![("/pins/payload", j(json!(o)))]),
        i.clone(),
    );
    assert!(!d[0].problem.contains("model/m.bin"), "{}", d[0].problem);
    // A path from the study's records prints on one line, in its order.
    let turned = Instrument {
        inputs: vec![("model/\u{202e}m.bin".into(), "model".into(), o.into())],
        ..i.clone()
    };
    let d = ref003(dir.path(), &matched(vec![]), turned);
    assert!(
        d[0].problem
            .contains(&format!("inputs model/\\u{{202e}}m.bin (model, {o});")),
        "{}",
        d[0].problem
    );
    // Selection and confirmation inputs are data, not code.
    let data = matched(vec![("/inputs/2/sha256", j(json!(o)))]);
    assert!(ref003(dir.path(), &data, i.clone()).is_empty());
    // The study's inputs are compared as a set, whatever order the plan lists them in.
    let two = Instrument {
        inputs: vec![
            ("model/a.bin".into(), "model".into(), other.clone()),
            (
                "model/m.bin".into(),
                "model".into(),
                sha256_hex(common::MODEL),
            ),
        ],
        ..i.clone()
    };
    let mut second = model_input();
    second["path"] = json!("model/a.bin");
    second["sha256"] = json!(o);
    let listed = matched(vec![("/inputs/2", j(second))]);
    assert!(ref003(dir.path(), &listed, two.clone()).is_empty());
    let missing = ref003(dir.path(), &matched(vec![]), two.clone());
    assert_eq!(missing[0].problem, ran(&two, "inputs"));
    // An empty pin pins nothing, even where the study names no digest.
    let unpinned = Instrument {
        inputs: vec![("model/m.bin".into(), "model".into(), String::new())],
        ..i.clone()
    };
    let empty = matched(vec![("/inputs/0/sha256", j(json!("")))]);
    let d = ref003(dir.path(), &empty, unpinned.clone());
    assert_eq!(d[0].problem, ran(&unpinned, "inputs"));
}

#[test]
fn a_source_without_one_environment_needs_a_deviation() {
    let dir = study_dir();
    let i = common::instrument();
    // Rows in two environments name none; rows on the host name no image a pin can name.
    for (theirs, shown) in [("", "none"), ("host", "host")] {
        for pin in [i.environment.as_str(), theirs] {
            let source = Instrument {
                environment: theirs.into(),
                ..i.clone()
            };
            let edits = matched(vec![("/pins/environment", j(json!(pin)))]);
            let d = ref003(dir.path(), &edits, source.clone());
            assert_eq!(codes_paths(&d), [SAME], "{theirs:?} {pin:?}");
            assert_eq!(d[0].problem, ran(&source, "environment"));
            assert!(d[0].problem.contains(&format!(", environment {shown};")));
        }
    }
    // A study recorded before its analysis named the code differs in every part.
    let d = ref003(dir.path(), &matched(vec![]), Instrument::default());
    assert_eq!(
        d[0].problem,
        format!(
            "{REF003} Study pilot ran payload none, environment none, and no model or calibration input; this plan differs in payload, environment, inputs."
        )
    );
}

#[test]
fn an_empty_payload_pin_stands_for_the_payload_folder() {
    let dir = study_dir();
    write(dir.path(), "payload/run", b"#!/bin/sh\n");
    let folder = ignorarium::payload::tree_hash(&dir.path().join("payload")).unwrap();
    let source = Instrument {
        payload: folder.clone(),
        ..common::instrument()
    };
    let pinned = |pin: &str| {
        ref003(
            dir.path(),
            &matched(vec![("/pins/payload", j(json!(pin)))]),
            source.clone(),
        )
    };
    assert!(pinned("").is_empty());
    assert!(pinned(&folder).is_empty());
    // A pin is the payload the plan names, whatever the folder holds.
    assert_eq!(codes_paths(&pinned(&"ab".repeat(32))), [SAME]);
    write(dir.path(), "payload/run", b"#!/bin/sh\nexit 1\n");
    assert_eq!(codes_paths(&pinned("")), [SAME]);
    assert!(pinned(&folder).is_empty());
}

#[test]
fn one_check_hashes_the_payload_folder_once() {
    let dir = study_dir();
    write(dir.path(), "payload/run", b"#!/bin/sh\n");
    let folder = ignorarium::payload::tree_hash(&dir.path().join("payload")).unwrap();
    let source = Instrument {
        payload: folder.clone(),
        ..common::instrument()
    };
    let (pilot, analysis) = checked("pilot", source, Some(passed_check()));
    let check = || with_box(dir.path(), common::Studies(vec![pilot.clone()]));
    let spec = edited(&steady(vec![("/pins/payload", j(json!("")))]));
    let named = |c: &CheckCtx| quiet(rules::check_named(&spec, v0(), c));
    let c = check();
    assert_eq!(rules::carried(&spec, &c), carry("pilot", &analysis));
    // The folder changes after the carry hashed it. The rest of this check, and the register
    // that freezes its hash, compare the code the carry compared.
    write(dir.path(), "payload/run", b"#!/bin/sh\nexit 1\n");
    let none: [(&str, &str); 0] = [];
    assert_eq!(codes_paths(&named(&c)), none);
    assert_eq!(rules::borrowed(&spec, &c)[0].differs, Vec::<&str>::new());
    assert_eq!(rules::carried(&spec, &c), carry("pilot", &analysis));
    assert_eq!(c.payload_hash().as_ref().unwrap(), &folder);
    // A new check reads the folder as it is now.
    let fresh = check();
    assert_eq!(codes_paths(&named(&fresh)), [SAME]);
    assert_eq!(rules::borrowed(&spec, &fresh)[0].differs, ["payload"]);
    assert_eq!(rules::carried(&spec, &fresh), None);
}

#[test]
fn a_pending_source_is_left_to_w_ref_001() {
    let dir = study_dir();
    let begun = common::records_for("pilot", &common::finished(pilot_estimates())[..1]);
    let wait = ("W-REF-001", "question.hypotheses[0].estimates");
    let unpinned = edited(&[("/pins/deviations", None)]);
    for registered in [false, true] {
        let held = if registered {
            vec![("pilot", Ok(begun.clone()))]
        } else {
            vec![]
        };
        let c = with_box(dir.path(), common::Studies(held));
        assert_eq!(
            codes_paths(&quiet(rules::check_named(&unpinned, v0(), &c))),
            [wait],
            "{registered}"
        );
        assert!(rules::borrowed(&unpinned, &c).is_empty());
        // A deviation from the study it waits on names a study it takes estimates from.
        assert_eq!(
            codes_paths(&quiet(rules::check_named(&ok(), v0(), &c))),
            [wait],
            "{registered}"
        );
    }
    // A record log that cannot be read is E-CNF-003's.
    let torn = common::Studies(vec![("pilot", Err("line 2 is not a whole record".into()))]);
    let c = with_box(dir.path(), torn);
    assert_eq!(
        codes_paths(&quiet(rules::check_named(&unpinned, v0(), &c))),
        [("E-CNF-003", "question.hypotheses[0].estimates")]
    );
    assert!(rules::borrowed(&unpinned, &c).is_empty());
}

#[test]
fn the_studies_borrowed_from_are_the_finished_ones_each_once_first_mention_first() {
    let dir = study_dir();
    let claimed = |id: &str, from: &str| {
        let mut h = h1();
        h["id"] = json!(id);
        h["estimates"] = json!({ "from": from });
        h["alpha_share"] = json!(0.25);
        h
    };
    let mut described = descriptive("P1");
    described["estimates"] = json!({ "from": "late" });
    let spec = edited(&[(
        "/question/hypotheses",
        j(json!([
            claimed("H1", "early"),
            claimed("H2", "pilot"),
            claimed("H3", "early"),
            claimed("H4", "pending"),
            described,
        ])),
    )]);
    let early = Instrument {
        payload: "aa".repeat(32),
        ..common::instrument()
    };
    let run = |id: &'static str, i: Instrument| {
        let records = common::records_for(id, &common::finished_with(i, None, pilot_estimates()));
        let analysis = records::hash(&records[1]);
        ((id, Ok::<_, String>(records)), analysis)
    };
    let (e, early_hash) = run("early", early.clone());
    let (p, pilot_hash) = run("pilot", common::instrument());
    let (l, _) = run("late", common::instrument());
    let pending = (
        "pending",
        Ok(common::records_for(
            "pending",
            &common::finished(vec![])[..1],
        )),
    );
    let c = with_box(dir.path(), common::Studies(vec![l, pending, p, e]));
    let parts = vec!["payload", "environment", "inputs"];
    assert_eq!(
        rules::borrowed(&spec, &c),
        [
            Borrowed {
                study: "early".into(),
                analysis: early_hash,
                instrument: early,
                recheck_passed: false,
                differs: parts.clone(),
            },
            Borrowed {
                study: "pilot".into(),
                analysis: pilot_hash,
                instrument: common::instrument(),
                recheck_passed: false,
                differs: parts,
            },
        ]
    );
    // An exploratory plan takes no estimates.
    let mut s = spec.clone();
    s["study"]["mode"] = json!("exploratory");
    assert!(rules::borrowed(&s, &c).is_empty());
}

#[test]
fn a_deviation_names_a_study_a_reason_and_a_known_timing() {
    type Found = Vec<(String, String)>;
    let dir = study_dir();
    let at = |edits: Vec<Edit>| -> Found {
        let (_, _, d) = rules::check_all(&edited(&edits), v0(), &ctx(dir.path()));
        (d.into_iter())
            .filter(|x| x.path.starts_with("pins"))
            .map(|x| (x.code, x.path))
            .collect()
    };
    let one = |code: &str, path: &str| vec![(code.to_string(), path.to_string())];
    const T: &str = "/pins/deviations/0/timing";
    for timing in [
        "before-collection",
        "during-collection",
        "after-collection-before-access",
        "after-access-before-results",
        "after-results",
    ] {
        assert!(at(vec![(T, j(json!(timing)))]).is_empty(), "{timing}");
    }
    assert!(at(vec![]).is_empty());
    let cases: Vec<(Vec<Edit>, Found)> = vec![
        (
            vec![(T, j(json!("later")))],
            one("E-ENM-001", "pins.deviations[0].timing"),
        ),
        (
            vec![(T, j(json!(3)))],
            one("E-TYP-001", "pins.deviations[0].timing"),
        ),
        (
            vec![(T, None)],
            one("E-REQ-001", "pins.deviations[0].timing"),
        ),
        (
            vec![("/pins/deviations/0/reason", j(json!("")))],
            one("E-REF-003", "pins.deviations[0].reason"),
        ),
        (
            vec![("/pins/deviations/0/reason", j(json!(["why"])))],
            one("E-TYP-001", "pins.deviations[0].reason"),
        ),
        (
            vec![("/pins/deviations/0/reason", None)],
            [
                one("E-REQ-001", "pins.deviations[0].reason"),
                one("E-REF-003", "pins.deviations[0].reason"),
            ]
            .concat(),
        ),
        (
            vec![("/pins/deviations/0/from", None)],
            one("E-REQ-001", "pins.deviations[0].from"),
        ),
        (
            vec![("/pins/deviations/0/from", j(json!(3)))],
            one("E-TYP-001", "pins.deviations[0].from"),
        ),
        (
            vec![("/pins/deviations/0/from", j(json!("Pilot")))],
            one("E-FMT-001", "pins.deviations[0].from"),
        ),
        (
            vec![("/pins/deviations/0/note", j(json!("x")))],
            one("E-KEY-001", "pins.deviations[0].note"),
        ),
        (
            vec![("/pins/deviations", j(json!("pilot")))],
            one("E-TYP-001", "pins.deviations"),
        ),
        (
            vec![("/pins/deviations", j(json!(["pilot"])))],
            one("E-TYP-001", "pins.deviations[0]"),
        ),
        (
            vec![(
                "/pins/deviations",
                j(json!([deviation("pilot"), deviation("pilot")])),
            )],
            one("E-UNQ-001", "pins.deviations[1].from"),
        ),
        // A plan with no deviation lists none.
        (vec![("/pins/deviations", j(json!([])))], vec![]),
    ];
    for (edits, want) in cases {
        assert_eq!(at(edits.clone()), want, "{edits:?}");
    }
    let rule = v0().iter().find(|r| r.code == "E-REF-003").unwrap();
    assert_eq!(
        rule.instruction,
        "Pin the source study's payload, environment and model and calibration inputs, or add a `[[pins.deviations]]` entry with `from`, `reason` and `timing`. A deviation names a study that a confirmatory hypothesis with a claim takes estimates from, and gives a reason."
    );
}

// ---- the determinism check a plan carries ----

/// A recheck whose two copies matched their originals.
fn passed_check() -> Recheck {
    Recheck {
        rows: 2,
        mismatched: vec![],
        uncompared: vec![],
        carried_from: None,
    }
}

/// A study in a hand-built box: its id and its records.
type Held = (&'static str, Result<Vec<records::Record>, String>);

/// The finished study `id` that ran `instrument` with `recheck`, and the hash of its
/// analysis record.
fn checked(id: &'static str, instrument: Instrument, recheck: Option<Recheck>) -> (Held, String) {
    let finished = common::finished_with(instrument, recheck, pilot_estimates());
    let records = common::records_for(id, &finished);
    let analysis = records::hash(&records[1]);
    ((id, Ok(records)), analysis)
}

/// `matched` with `pins.deterministic`, then `extra`.
fn steady(extra: Vec<Edit>) -> Vec<Edit> {
    matched(and(vec![("/pins/deterministic", j(json!(true)))], extra))
}

fn carry(study: &str, record: &str) -> Option<Carried> {
    Some(Carried {
        study: study.into(),
        record: record.into(),
    })
}

#[test]
fn a_borrower_with_other_inputs_still_carries() {
    let dir = study_dir();
    let i = common::instrument();
    let (pilot, analysis) = checked("pilot", i.clone(), Some(passed_check()));
    let c = with_box(dir.path(), common::Studies(vec![pilot]));
    let spec = edited(&steady(vec![]));
    let found = Borrowed {
        study: "pilot".into(),
        analysis: analysis.clone(),
        instrument: i.clone(),
        recheck_passed: true,
        differs: vec![],
    };
    assert_eq!(rules::borrowed(&spec, &c), [found]);
    assert_eq!(rules::carried(&spec, &c), carry("pilot", &analysis));
    // Other model or calibration inputs need a deviation, and the code that ran is the same.
    let other = Instrument {
        inputs: vec![],
        ..i.clone()
    };
    let declared = steady(vec![("/pins/deviations", j(json!([deviation("pilot")])))]);
    let (pilot, analysis) = checked("pilot", other, Some(passed_check()));
    let c = with_box(dir.path(), common::Studies(vec![pilot]));
    let spec = edited(&declared);
    assert_eq!(rules::borrowed(&spec, &c)[0].differs, ["inputs"]);
    assert!(quiet(rules::check_named(&spec, v0(), &c)).is_empty());
    assert_eq!(rules::carried(&spec, &c), carry("pilot", &analysis));
}

#[test]
fn only_a_deterministic_plan_whose_rows_run_in_the_pinned_environment_carries() {
    let dir = study_dir();
    let (pilot, analysis) = checked("pilot", common::instrument(), Some(passed_check()));
    let c = with_box(dir.path(), common::Studies(vec![pilot]));
    let carried = |edits: Vec<Edit>| rules::carried(&edited(&edits), &c);
    for level in [1, 2, 3] {
        let at = steady(vec![("/scope/min_isolation", j(json!(level)))]);
        assert_eq!(carried(at), carry("pilot", &analysis), "{level}");
    }
    // A plan that runs no recheck carries none.
    assert_eq!(carried(matched(vec![])), None);
    let unset = steady(vec![("/pins/deterministic", j(json!(false)))]);
    assert_eq!(carried(unset), None);
    // Level 0 runs rows on the host, whatever pins.environment names, and min_isolation 0
    // lets a host without level 1 run them there.
    let host = steady(vec![("/scope/min_isolation", j(json!(0)))]);
    assert_eq!(carried(host), None);
    // An exploratory plan takes no estimates.
    let exploring = steady(vec![("/study/mode", j(json!("exploratory")))]);
    assert_eq!(carried(exploring), None);
}

#[test]
fn a_borrower_with_another_payload_runs_its_own_rechecks() {
    let dir = study_dir();
    let i = common::instrument();
    let other = "ab".repeat(32);
    let o = other.as_str();
    let ran = |payload: &str, environment: &str| Instrument {
        payload: payload.into(),
        environment: environment.into(),
        ..i.clone()
    };
    let (p, e) = (i.payload.as_str(), i.environment.as_str());
    for (edits, source) in [
        // Another payload pinned, or another payload run.
        (vec![("/pins/payload", j(json!(o)))], ran(p, e)),
        (vec![], ran(o, e)),
        // Another environment, none pinned, or a study whose rows ran on the host or in two
        // environments.
        (vec![("/pins/environment", j(json!(o)))], ran(p, e)),
        (vec![("/pins/environment", j(json!("")))], ran(p, e)),
        (
            vec![("/pins/environment", j(json!("host")))],
            ran(p, "host"),
        ),
        (vec![("/pins/environment", j(json!("")))], ran(p, "")),
    ] {
        let declared = and(
            edits,
            vec![("/pins/deviations", j(json!([deviation("pilot")])))],
        );
        let (pilot, _) = checked("pilot", source.clone(), Some(passed_check()));
        let c = with_box(dir.path(), common::Studies(vec![pilot]));
        let found = rules::carried(&edited(&steady(declared.clone())), &c);
        assert_eq!(found, None, "{declared:?} {source:?}");
    }
    // A plan that takes estimates from two studies carries the check of the first that ran
    // its code.
    let claimed = |id: &str, from: &str| {
        let mut h = h1();
        h["id"] = json!(id);
        h["estimates"] = json!({ "from": from });
        h["alpha_share"] = json!(0.5);
        h
    };
    let both = |first: &str, second: &str| {
        let hs = json!([claimed("H1", first), claimed("H2", second)]);
        let ds = json!([deviation(first), deviation(second)]);
        edited(&steady(vec![
            ("/question/hypotheses", j(hs)),
            ("/pins/deviations", j(ds)),
        ]))
    };
    let (early, _) = checked("early", ran(o, e), Some(passed_check()));
    let (pilot, pilot_hash) = checked("pilot", ran(p, e), Some(passed_check()));
    let (late, late_hash) = checked("late", ran(p, e), Some(passed_check()));
    let c = with_box(dir.path(), common::Studies(vec![early, pilot, late]));
    let carried = |first: &str, second: &str| rules::carried(&both(first, second), &c);
    assert_eq!(carried("early", "pilot"), carry("pilot", &pilot_hash));
    assert_eq!(carried("late", "pilot"), carry("late", &late_hash));
}

#[test]
fn a_failed_check_is_not_carried() {
    let dir = study_dir();
    let spec = edited(&steady(vec![]));
    let failed = [
        // A study that declared no determinism, one whose copy differed, one whose copy was
        // not compared, and one that compared nothing.
        None,
        Some(Recheck {
            mismatched: vec![7],
            ..passed_check()
        }),
        Some(Recheck {
            rows: 1,
            uncompared: vec![6],
            ..passed_check()
        }),
        Some(Recheck {
            rows: 0,
            ..passed_check()
        }),
    ];
    for recheck in failed {
        let (pilot, _) = checked("pilot", common::instrument(), recheck.clone());
        let c = with_box(dir.path(), common::Studies(vec![pilot]));
        let b = rules::borrowed(&spec, &c);
        assert_eq!((b.len(), b[0].recheck_passed), (1, false), "{recheck:?}");
        assert_eq!(rules::carried(&spec, &c), None, "{recheck:?}");
    }
}

#[test]
fn a_study_that_carried_passes_it_on() {
    let dir = study_dir();
    let carried = Recheck {
        rows: 0,
        carried_from: Some("first".into()),
        ..passed_check()
    };
    let (pilot, analysis) = checked("pilot", common::instrument(), Some(carried));
    let c = with_box(dir.path(), common::Studies(vec![pilot]));
    let spec = edited(&steady(vec![]));
    assert!(rules::borrowed(&spec, &c)[0].recheck_passed);
    assert_eq!(rules::carried(&spec, &c), carry("pilot", &analysis));
}

// ---- reserve inputs and the re-size ----

/// The diagnostics of the re-size rules, as (code, path, problem).
fn rsv(d: &[Diagnostic]) -> Vec<(&str, &str, &str)> {
    (d.iter())
        .filter(|x| x.code.starts_with("E-RSV-"))
        .map(|x| (x.code.as_str(), x.path.as_str(), x.problem.as_str()))
        .collect()
}

#[test]
fn a_reserve_without_resize_is_refused() {
    let dir = study_dir();
    let d = named(&edited(&[plus(&[reserve(0, "fiction")])]), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-001",
            "inputs[37].role",
            "A reserve input is listed, and design.resize declares no re-size."
        )]
    );
    assert_eq!(d.len(), 1);
    assert!(named(&edited(&resized(vec![])), dir.path()).is_empty());
    // Only a reserve input needs the re-size.
    let mut extra = input("texts/r00.txt", "confirmation", 5);
    extra["sha256"] = json!(sha256_hex(RESERVES[0]));
    assert!(named(&edited(&[plus(&[extra])]), dir.path()).is_empty());
}

#[test]
fn a_resize_without_reserve_is_refused() {
    let dir = study_dir();
    let d = named(&edited(&[resize()]), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-002",
            "design.resize",
            "design.resize declares a re-size, and no input is a reserve."
        )]
    );
    assert_eq!(d.len(), 1);
    // A mistyped re-size is the type rule's.
    let d = named(
        &edited(&[("/design/resize", j(json!("blinded-once")))]),
        dir.path(),
    );
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn an_unpinned_reserve_input_is_refused() {
    let dir = study_dir();
    let d = named(
        &edited(&resized(vec![("/inputs/37/sha256", j(json!("")))])),
        dir.path(),
    );
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-003",
            "inputs[37].sha256",
            "A reserve input has no SHA-256 pin."
        )]
    );
    assert_eq!(d.len(), 1);
    // A malformed pin is the format rule's, and its file does not match it.
    let d = named(
        &edited(&resized(vec![("/inputs/37/sha256", j(json!("abc")))])),
        dir.path(),
    );
    assert_eq!(codes_paths(&d), [("E-HSH-001", "inputs[37].sha256")]);
    // Only a reserve input needs a pin: the base plan's confirmation inputs have none.
    assert_eq!(ok()["inputs"][2]["sha256"], "");
}

#[test]
fn a_claim_stratum_without_reserve_is_refused() {
    let dir = study_dir();
    let strata = |list: Value| resized(vec![hyp("strata", j(list))]);
    let d = named(&edited(&strata(json!(["fiction", "code"]))), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-004",
            "design.resize",
            "A stratum a claim lists has no reserve input, a reserve input's stratum is one no claim lists, or a claim with no strata has reserve inputs in more than one stratum. Stratum code has a claim and no reserve."
        )]
    );
    // A pooled claim holds every reserve input.
    let d = named(&edited(&strata(json!([]))), dir.path());
    assert!(rsv(&d).is_empty(), "{d:?}");
    // A hypothesis with no claim asks for no reserve; E-CNF-006 refuses it.
    let mut other = descriptive("P1");
    other["strata"] = json!(["code"]);
    let more = resized(vec![("/question/hypotheses", j(json!([h1(), other])))]);
    let d = named(&edited(&more), dir.path());
    assert_eq!(
        codes_paths(&d),
        [
            ("E-CNF-006", "question.hypotheses[1].claim"),
            ("E-HYP-002", "question.hypotheses[1].strata[0]")
        ]
    );
}

#[test]
fn a_reserve_stratum_no_claim_lists_is_refused() {
    let dir = study_dir();
    let two = resized(vec![plus(&[reserve(0, "fiction"), reserve(1, "news")])]);
    let d = named(&edited(&two), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-004",
            "design.resize",
            "A stratum a claim lists has no reserve input, a reserve input's stratum is one no claim lists, or a claim with no strata has reserve inputs in more than one stratum. Stratum news has a reserve and no claim."
        )]
    );
    assert_eq!(d.len(), 1);
    // A stratum is named once, however many reserve inputs it holds.
    let again = resized(vec![plus(&[
        reserve(0, "fiction"),
        reserve(1, "news"),
        reserve(1, "news"),
    ])]);
    assert_eq!(rsv(&named(&edited(&again), dir.path())).len(), 1);
    // A mistyped re-size is the type rule's.
    let mistyped = and(two.clone(), vec![("/design/resize", j(json!("x")))]);
    assert!(named(&edited(&mistyped), dir.path()).is_empty());
    // With a claim in news too, each stratum has both.
    let d = named(
        &edited(&and(
            two,
            vec![hyp("strata", j(json!(["fiction", "news"])))],
        )),
        dir.path(),
    );
    assert!(rsv(&d).is_empty(), "{d:?}");
}

#[test]
fn a_pooled_claim_whose_reserve_spans_strata_is_refused() {
    let dir = study_dir();
    let pooled = hyp("strata", j(json!([])));
    let two = vec![
        plus(&[reserve(0, "fiction"), reserve(1, "news")]),
        pooled.clone(),
    ];
    let d = named(&edited(&and(resize_design(), two)), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-004",
            "design.resize",
            "A stratum a claim lists has no reserve input, a reserve input's stratum is one no claim lists, or a claim with no strata has reserve inputs in more than one stratum. A pooled claim's reserve spans strata fiction and news; list the strata in the claim, or keep its reserve in one stratum."
        )]
    );
    assert_eq!(d.len(), 1);
    // Three strata are listed in order of first mention, each once.
    let three = vec![
        plus(&[
            reserve(0, "news"),
            reserve(1, "fiction"),
            reserve(0, "news"),
            reserve(1, "code"),
        ]),
        pooled.clone(),
    ];
    let d = named(&edited(&and(resize_design(), three)), dir.path());
    assert!(
        rsv(&d)[0].2.ends_with("spans strata news, fiction and code; list the strata in the claim, or keep its reserve in one stratum."),
        "{d:?}"
    );
    // A reserve input with no stratum is named `(none)`.
    let mut bare = reserve(1, "news");
    bare.as_object_mut().unwrap().remove("stratum");
    let d = named(
        &edited(&and(
            resize_design(),
            vec![plus(&[reserve(0, "news"), bare]), pooled.clone()],
        )),
        dir.path(),
    );
    assert!(rsv(&d)[0].2.ends_with("spans strata news and (none); list the strata in the claim, or keep its reserve in one stratum."), "{d:?}");
    // A pooled claim with its reserve in one stratum is accepted, however many inputs it holds.
    let one = vec![plus(&[reserve(0, "news"), reserve(1, "news")]), pooled];
    let d = named(&edited(&and(resize_design(), one)), dir.path());
    assert!(rsv(&d).is_empty(), "{d:?}");
}

#[test]
fn a_reserve_text_used_by_an_earlier_plan_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "d.txt", b"abc");
    let mut s = with_input("d.txt", ABC, "reserve");
    with_resize_design(&mut s);
    let (prior, seen) = fake(Some(ABC), None);
    let d = fresh(&s, dir.path(), prior);
    assert_eq!(codes_paths(&d), [("E-CNF-005", "inputs[0].path")]);
    assert!(
        d[0].problem.ends_with("The earlier entry is entry-exact."),
        "{}",
        d[0].problem
    );
    assert_eq!(seen.borrow().len(), 1);
    let (prior, _) = fake(Some("nope"), None);
    assert!(fresh(&s, dir.path(), prior).is_empty());
}

#[test]
fn a_reserve_text_that_is_a_confirmation_text_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "data/s.txt", b"selection text");
    write(dir.path(), "data/c.txt", b"one text");
    write(dir.path(), "data/r.txt", b"ONE  TEXT");
    write(dir.path(), "data/t.txt", b"selection text");
    write(dir.path(), "data/u.txt", b"another text");
    let with_reserve = |path: &str, bytes: &[u8]| {
        let mut s = pair("data/s.txt", "data/c.txt");
        let mut r = input(path, "reserve", 5);
        r["sha256"] = json!(sha256_hex(bytes));
        s["inputs"].as_array_mut().unwrap().push(r);
        with_resize_design(&mut s);
        s
    };
    // The confirmation text in other case and spacing.
    let d = named(&with_reserve("data/r.txt", b"ONE  TEXT"), dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[37].sha256")]);
    assert!(
        d[0].problem
            .ends_with(" It holds the data of inputs[2], a confirmation input."),
        "{}",
        d[0].problem
    );
    // The selection text.
    let d = named(&with_reserve("data/t.txt", b"selection text"), dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[37].sha256")]);
    assert!(
        d[0].problem
            .ends_with(" It holds the data of inputs[1], a selection input."),
        "{}",
        d[0].problem
    );
    assert!(named(&with_reserve("data/u.txt", b"another text"), dir.path()).is_empty());
}

/// `pair`'s plan with a re-size and the reserve inputs `(path, bytes)`, at inputs[37] on.
fn reserved_pair(dir: &Path, reserves: &[(&str, &[u8])]) -> Value {
    write(dir, "data/s.txt", b"selection text");
    write(dir, "data/c.txt", b"one text");
    let mut s = pair("data/s.txt", "data/c.txt");
    for (path, bytes) in reserves {
        write(dir, path, bytes);
        let mut r = input(path, "reserve", 5);
        r["sha256"] = json!(sha256_hex(bytes));
        s["inputs"].as_array_mut().unwrap().push(r);
    }
    with_resize_design(&mut s);
    s
}

#[test]
fn two_reserve_inputs_with_one_text_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let s = reserved_pair(
        dir.path(),
        &[
            ("data/r1.txt", b"same reserve"),
            ("data/r2.txt", b"same reserve"),
            ("data/r3.txt", b"other reserve"),
        ],
    );
    let d = named(&s, dir.path());
    // Only the later one is flagged, and it names the earlier.
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[38].sha256")]);
    assert!(
        d[0].problem
            .ends_with(" It holds the data of inputs[37], a reserve input."),
        "{}",
        d[0].problem
    );
    // Two reserve inputs of different texts, and a lone one, are fine.
    let s = reserved_pair(
        dir.path(),
        &[
            ("data/r1.txt", b"same reserve"),
            ("data/r3.txt", b"other reserve"),
        ],
    );
    assert!(named(&s, dir.path()).is_empty());
}

#[test]
fn a_reserve_text_in_other_case_and_spacing_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let s = reserved_pair(
        dir.path(),
        &[
            ("data/r1.txt", b"Same  Reserve"),
            ("data/r2.txt", b"same reserve\n"),
        ],
    );
    let d = named(&s, dir.path());
    assert_eq!(codes_paths(&d), [("E-CNF-004", "inputs[38].sha256")]);
    assert!(
        d[0].problem
            .ends_with(" It holds the data of inputs[37], a reserve input."),
        "{}",
        d[0].problem
    );
}

#[test]
fn a_spec_whose_reserve_pushes_it_past_the_row_cap_is_refused() {
    let dir = study_dir();
    // 365 rows before the reserve; a reserve cluster adds its units x 2 conditions.
    let at = |units: u64| {
        let mut r = reserve(0, "fiction");
        r["units"] = json!(units);
        edited(&resized(vec![
            plus(&[r]),
            ("/design/units_per_cluster", j(json!(50_000))),
        ]))
    };
    let cap = |units: u64| -> Vec<Diagnostic> {
        (named(&at(units), dir.path()).into_iter())
            .filter(|d| d.code == "E-UNT-002")
            .collect()
    };
    assert!(cap(49_817).is_empty());
    let d = cap(49_818);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].problem,
        "The schedule has more rows than the box allows. It would hold 100001 rows; the cap is 100000."
    );
    // The count is the schedule's.
    let spec = ignorarium::spec::model::Spec::from_value(&at(49_818)).unwrap();
    assert_eq!(
        ignorarium::schedule::rows(&spec, &[0; 32], false)
            .unwrap()
            .len(),
        100_001
    );
}

#[test]
fn an_exploratory_resize_is_refused() {
    let dir = study_dir();
    let d = named(&edited(&exploring(resized(vec![]))), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-005",
            "design.resize",
            "design.resize declares a re-size that no test can use. An exploratory study tests no claim."
        )]
    );
    assert_eq!(d.len(), 1);
    // A mistyped re-size is the type rule's.
    let mistyped = exploring(resized(vec![("/design/resize", j(json!("x")))]));
    assert!(named(&edited(&mistyped), dir.path()).is_empty());
    // A reserve input alone is no refusal in an exploratory study.
    let d = named(
        &edited(&exploring(vec![plus(&[reserve(0, "fiction")])])),
        dir.path(),
    );
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn a_resize_on_a_quantile_claim_is_refused() {
    let dir = study_dir();
    let quantile = resized(vec![hyp("statistic", j(json!({ "quantile": 0.5 })))]);
    let d = named(&edited(&quantile), dir.path());
    assert_eq!(
        rsv(&d),
        [(
            "E-RSV-005",
            "design.resize",
            "design.resize declares a re-size that no test can use. A re-size reads one observation per cluster; a quantile claim's bounds read different ones."
        )]
    );
    assert_eq!(d.len(), 1);
    // A quantile hypothesis with no claim is not tested, so it bars no re-size; E-CNF-006
    // refuses it.
    let mut other = descriptive("P1");
    other["statistic"] = json!({ "quantile": 0.5 });
    let d = named(
        &edited(&resized(vec![(
            "/question/hypotheses",
            j(json!([h1(), other])),
        )])),
        dir.path(),
    );
    assert_eq!(
        codes_paths(&d),
        [("E-CNF-006", "question.hypotheses[1].claim")]
    );
}

/// The resize fixture's folder: each input file holds its own path and a newline, and study
/// `my-pilot` has finished with the template contrast's pooled estimate.
fn resize_fixture() -> (Value, tempfile::TempDir, common::Studies) {
    let s = spec_at("tests/fixtures/specs/resize.toml");
    let dir = tempfile::tempdir().unwrap();
    for i in s["inputs"].as_array().unwrap() {
        let path = i["path"].as_str().unwrap();
        write(dir.path(), path, format!("{path}\n").as_bytes());
    }
    let pilot = common::finished(vec![common::arm_a()]);
    let b = common::Studies(vec![(
        "my-pilot",
        Ok(common::records_for("my-pilot", &pilot)),
    )]);
    (s, dir, b)
}

#[test]
fn the_resize_fixture_checks_clean_but_for_power() {
    let (s, dir, b) = resize_fixture();
    let c = with_box(dir.path(), b);
    let d = quiet(rules::check_all(&s, v0(), &c).2);
    let problems: Vec<&str> = d.iter().map(|x| x.problem.as_str()).collect();
    assert_eq!(codes_paths(&d), [POWER], "{problems:?}");
    assert_eq!(problems[0], format!("{WHOLE}0.00 of 0.80."));
}

/// `s` without its reserve inputs and its re-size.
fn unreserved(s: &Value) -> Value {
    let mut s = s.clone();
    let inputs = s["inputs"].as_array_mut().unwrap();
    inputs.retain(|i| i["role"] != "reserve");
    s["design"].as_object_mut().unwrap().remove("resize");
    s
}

#[test]
fn reserve_inputs_add_their_rows_after_the_confirmation_rows() {
    use ignorarium::estimate::estimate;
    use ignorarium::machine::Machine;
    use ignorarium::schedule;
    use ignorarium::spec::model::Spec;
    let (s, _, _) = resize_fixture();
    let without = unreserved(&s);
    assert_eq!(s["inputs"].as_array().unwrap().len(), 8);
    assert_eq!(without["inputs"].as_array().unwrap().len(), 4);
    let hash = [9; 32];
    let planned = |v: &Value| {
        let spec = Spec::from_value(v).unwrap();
        let rows = schedule::rows(&spec, &hash, false).unwrap();
        let cost = estimate(&spec, &Machine::default(), &rows);
        (rows, cost)
    };
    let (rows, cost) = planned(&s);
    // 4 clusters of 3 units, each running the reference and arm-a, then the 4 reserve
    // clusters the same way, after them.
    let (base_rows, base_cost) = planned(&without);
    assert_eq!(base_rows.len(), 24);
    assert_eq!(rows.len(), 48);
    assert_eq!(rows[..24], base_rows[..]);
    assert!(
        rows[..24]
            .iter()
            .all(|r| r.stage == "confirmation" && r.cluster.contains("-c"))
    );
    assert!(
        rows[24..]
            .iter()
            .all(|r| r.stage == "reserve" && r.cluster.contains("-r"))
    );
    assert_eq!((cost.rows, base_cost.rows), (48, 24));
    // The power report counts the first batch.
    let dir = study_dir();
    let found = rules::power(&edited(&resized(vec![])), &ctx(dir.path()));
    assert_eq!(found[0].clusters, [("fiction".to_string(), 35)]);
    assert!(found[0].resized);
}

#[test]
fn a_reserve_input_declares_its_units_and_stratum() {
    let dir = study_dir();
    let d = named(
        &edited(&resized(vec![("/inputs/37/units", None)])),
        dir.path(),
    );
    assert_eq!(codes_paths(&d), [("E-UNT-001", "inputs[37].units")]);
    let d = named(
        &edited(&resized(vec![("/inputs/37/stratum", j(json!("")))])),
        dir.path(),
    );
    assert_eq!(
        codes_paths(&d),
        [
            ("E-UNT-001", "inputs[37].stratum"),
            ("E-RSV-004", "design.resize"),
            ("E-RSV-004", "design.resize")
        ]
    );
    // A reserve input alone gives the schedule no rows, and the stratum no confirmation data.
    let d = named(
        &edited(&unstaged(vec![
            ("/study/mode", j(json!("exploratory"))),
            UNDECLARED,
            ("/inputs", j(json!([reserve(0, "fiction")]))),
        ])),
        dir.path(),
    );
    assert_eq!(
        codes_paths(&d),
        [
            ("E-UNT-001", "inputs"),
            ("E-HYP-002", "question.hypotheses[0].strata[0]")
        ]
    );
}

/// A re-size study: `ok()` with a re-size, `first` confirmation clusters of 5 units and
/// `reserve` reserve clusters in each of `strata`, which `h1()` claims, sized 1 below the
/// margin with cluster means in [-2, 2]. The reserve clusters give 5 and 4 units in turn, each
/// pinned to its file, which this writes under `dir`.
fn resize_study(dir: &Path, strata: &[&str], first: usize, reserve: usize) -> Value {
    let mut list = inputs(0, 5).as_array().unwrap().clone();
    for s in strata {
        for i in 0..first {
            let mut c = input(&format!("texts/c-{s}-{i:02}.txt"), "confirmation", 5);
            c["stratum"] = json!(s);
            list.push(c);
        }
    }
    for s in strata {
        for i in 0..reserve {
            let path = format!("texts/r-{s}-{i:02}.txt");
            write(dir, &path, format!("{path}\n").as_bytes());
            let mut r = input(&path, "reserve", 5 - (i % 2) as u64);
            r["sha256"] = json!(sha256_hex(format!("{path}\n").as_bytes()));
            r["stratum"] = json!(s);
            list.push(r);
        }
    }
    edited(&[
        resize(),
        ("/inputs", j(Value::Array(list))),
        hyp("strata", j(json!(strata))),
        hyp("power_at", j(json!(-1.0))),
        hyp("statistic", j(json!({ "mean": [-2.0, 2.0] }))),
    ])
}

/// The units of the reserve clusters of `stratum` in `spec`, in the order of their pins.
fn pinned_units(spec: &Value, stratum: &str) -> Vec<u32> {
    let mut held: Vec<(&str, u32)> = (spec["inputs"].as_array().unwrap().iter())
        .filter(|i| i["role"] == "reserve" && i["stratum"] == stratum)
        .map(|i| {
            let units = i["units"].as_u64().unwrap();
            (i["sha256"].as_str().unwrap(), units as u32)
        })
        .collect();
    held.sort();
    held.into_iter().map(|(_, u)| u).collect()
}

/// The whole-design sentence the gate states for a re-size study.
const WHOLE: &str = "The confirmation sample is too small. The whole design, re-size and reserve included, reaches power ";

#[test]
fn a_resize_study_with_ample_reserve_passes_the_gate() {
    use evidence::claim::{Bound, Statistic};
    use evidence::power::{Staged, StagedStratum, staged};
    let dir = study_dir();
    let strata = ["fiction", "news"];
    let spec = resize_study(dir.path(), &strata, 8, 80);
    let d = named(&spec, dir.path());
    assert!(d.is_empty(), "{d:?}");
    // The gate simulates the whole design: the first batch from the borrowed sd 2 and icc 0
    // about power_at, the re-size at power_at, each stratum at 0.8^(1/2), and the reserve
    // clusters appended in the order of their pins.
    let c = ctx(dir.path());
    let level = rules::granted(&spec, &c).unwrap().unwrap().level;
    let plan = Staged {
        stat: Statistic::Mean { lo: -2.0, hi: 2.0 },
        bounds: vec![Bound {
            tail: evidence::Tail::Lower,
            margin: 0.0,
        }],
        strata: (strata.iter())
            .map(|s| StagedStratum {
                first: vec![5; 8],
                reserve: pinned_units(&spec, s),
                sd: 2.0,
                icc: 0.0,
                unit_mean: -1.0,
                size_at: -1.0,
            })
            .collect(),
        level,
        target_each: 0.8f64.powf(1.0 / 2.0),
    };
    let seed = ignorarium::seed::seed(&[0; 32], "power/H1");
    let whole = staged(&plan, 4000, seed).unwrap();
    assert_eq!(whole, 0.938);
    assert_eq!(
        rules::power(&spec, &c),
        [Power {
            hypothesis: "H1".into(),
            power: whole,
            target: 0.8,
            clusters: vec![("fiction".into(), 8), ("news".into(), 8)],
            needed: None,
            resized: true,
        }]
    );
    // The pins, not the spec's order, fix the reserve's order.
    let mut turned = spec.clone();
    turned["inputs"].as_array_mut().unwrap()[18..].reverse();
    assert_eq!(rules::power(&turned, &c)[0].power, whole);
}

#[test]
fn a_resize_study_with_a_small_reserve_fails_with_the_whole_design_power() {
    let dir = study_dir();
    // 40 reserve clusters fall short of the count the re-size asks for in most replicates.
    let spec = resize_study(dir.path(), &["fiction"], 8, 40);
    assert_eq!(
        problems(&spec, dir.path()),
        [format!("{WHOLE}0.23 of 0.80.")]
    );
    let p = &rules::power(&spec, &ctx(dir.path()))[0];
    assert_eq!((p.power, p.needed, p.resized), (0.23125, None, true));
}

#[test]
fn a_resize_study_skips_the_z_floor() {
    // 8 clusters fall short of the z count of 10 a fixed study needs; the reserve makes up for
    // them.
    let dir = study_dir();
    let spec = resize_study(dir.path(), &["fiction"], 8, 60);
    let d = named(&spec, dir.path());
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(
        problems(&unreserved(&spec), dir.path()),
        [
            "The confirmation sample is too small. Stratum fiction has 8 of the 10 clusters the power gate needs."
        ]
    );
}

#[test]
fn the_gate_for_a_fixed_study_is_unchanged() {
    let dir = study_dir();
    // Reserve inputs without a re-size leave the gate's numbers as they were; E-RSV-001
    // refuses them.
    let mut e = two_strata(26);
    let mut list = e[0].1.clone().unwrap().as_array().unwrap().clone();
    list.extend([reserve(0, "code"), reserve(1, "article")]);
    e[0] = ("/inputs", j(Value::Array(list)));
    let spec = edited(&e);
    let fixed = Power {
        hypothesis: "H1".into(),
        power: 0.0,
        target: 0.8,
        clusters: vec![("code".into(), 26), ("article".into(), 26)],
        needed: Some(73),
        resized: false,
    };
    assert_eq!(rules::power(&spec, &ctx(dir.path())), [fixed]);
    let unasked = "A reserve input is listed, and design.resize declares no re-size.";
    assert_eq!(
        problems(&spec, dir.path()),
        [
            format!(
                "{SIM}0.00 with 26 clusters in code and 26 in article; about 73 per stratum reach 0.80."
            ),
            unasked.into(),
            unasked.into(),
        ]
    );
    // A mistyped re-size is the type rule's, and a re-size on a quantile claim E-RSV-005's:
    // the gate waits for them. 12 clusters pass the z floor, so a gate that ran would simulate.
    let mut mistyped = resize_study(dir.path(), &["fiction"], 12, 4);
    mistyped["design"]["resize"] = json!("x");
    assert!(rules::power(&mistyped, &ctx(dir.path())).is_empty());
    let mut quantile = resize_study(dir.path(), &["fiction"], 12, 4);
    quantile["question"]["hypotheses"][0]["statistic"] = json!({ "quantile": 0.5 });
    assert!(rules::power(&quantile, &ctx(dir.path())).is_empty());
}

#[test]
fn an_unknown_resize_rule_runs_no_simulation() {
    // The type rule refuses a rule other than blinded-once; the gate waits for it. 12 clusters
    // pass the z floor, so a gate that ran would simulate.
    let dir = study_dir();
    let mut spec = resize_study(dir.path(), &["fiction"], 12, 4);
    assert!(rules::power(&spec, &ctx(dir.path()))[0].resized);
    spec["design"]["resize"] = json!({ "rule": "blinded-twice" });
    assert!(rules::power(&spec, &ctx(dir.path())).is_empty());
}

#[test]
fn a_legacy_trigger_is_refused_with_the_new_shape_named() {
    let dir = study_dir();
    let d = named(&edited(&triggered(vec![legacy()])), dir.path());
    assert_eq!(codes_paths(&d), [("E-MUT-003", "mutations.triggers[0]")]);
    assert!(d[0].problem.ends_with(
        "This trigger names a metric. Declare outcome, contrast, claim, statistic and spawns instead."
    ));
}

#[test]
fn rule_base_empty_passes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    set(&mut s, "/pins/rule_base", Some(json!("")));
    let d = named(&s, dir.path());
    assert!(d.iter().all(|x| x.code != "E-HSH-002"), "{d:?}");
}

#[test]
fn rule_base_equal_to_the_rules_hash_passes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    set(
        &mut s,
        "/pins/rule_base",
        Some(json!(ignorarium::identity::rules_sha256())),
    );
    let d = named(&s, dir.path());
    assert!(d.iter().all(|x| x.code != "E-HSH-002"), "{d:?}");
}

#[test]
fn rule_base_other_value_raises_e_hsh_002() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec_at("../../templates/numeric-ablation.toml");
    for other in ["sha256:abc", "anything", &"0".repeat(64)] {
        set(&mut s, "/pins/rule_base", Some(json!(other)));
        let d = named(&s, dir.path());
        let got: Vec<_> = codes_paths(&d)
            .into_iter()
            .filter(|(c, _)| *c == "E-HSH-002")
            .collect();
        assert_eq!(got, [("E-HSH-002", "pins.rule_base")], "{other}");
    }
}

/// The log of the original `orig`: a finished study whose test of `H1` ended `verdict` on
/// `basis`, then, with `done`, its `done` record.
fn original_log(verdict: &str, basis: &str, done: bool) -> Vec<records::Record> {
    original_in("planlog", verdict, basis, done)
}

/// `original_log`, registered in the stream log `log`.
fn original_in(log: &str, verdict: &str, basis: &str, done: bool) -> Vec<records::Record> {
    let mut bodies = common::judged(verdict, basis, vec![common::arm_a()]);
    bodies[0].1["log"] = json!(log);
    let mut log = common::records_for("orig", &bodies);
    if done {
        let body = common::done_body(&log);
        log.push(common::record("orig", log.len() as u64, "done", body));
    }
    log
}

/// The hash of the `done` record of `log`.
fn done_hash(log: &[records::Record]) -> String {
    records::hash(log.iter().find(|r| r.kind == "done").unwrap())
}

/// A box with `pilot` and, when given, the original `orig` with `log`.
fn with_original(log: Option<Vec<records::Record>>) -> common::Studies {
    let pilot = common::records_for("pilot", &common::finished(pilot_estimates()));
    let mut all = vec![("pilot", Ok(pilot))];
    all.extend(log.map(|l| ("orig", Ok(l))));
    common::Studies(all)
}

/// `ok()` as a replication of `H1` of study `orig`, pinned to `done`, then `extra`.
fn replication(done: &str, extra: Vec<Edit>) -> Value {
    let link = json!({ "study": "orig", "done": done, "hypothesis": "H1", "criterion": "verdict" });
    edited(&and(vec![("/study/replicates", j(link))], extra))
}

/// The named diagnostics of `spec` at `study.replicates`, in the box `b`, as (code, problem).
fn at_link(spec: &Value, b: common::Studies) -> Vec<(String, String)> {
    let dir = study_dir();
    (rules::check_named(spec, v0(), &with_box(dir.path(), b)).into_iter())
        .filter(|d| d.path == "study.replicates")
        .map(|d| (d.code, d.problem))
        .collect()
}

fn codes(found: &[(String, String)]) -> Vec<&str> {
    found.iter().map(|(c, _)| c.as_str()).collect()
}

#[test]
fn a_replication_of_a_passed_test_passes() {
    let log = original_log("pass", "test", true);
    let spec = replication(&done_hash(&log), vec![]);
    let dir = study_dir();
    let d = quiet(rules::check_named(
        &spec,
        v0(),
        &with_box(dir.path(), with_original(Some(log))),
    ));
    assert_eq!(codes_paths(&d), []);
    // An older spec, with no replication, checks as before.
    assert_eq!(codes_paths(&named(&ok(), dir.path())), []);
}

#[test]
fn a_replication_waits_for_the_originals_done() {
    let log = original_log("pass", "test", false);
    let spec = replication(&"ab".repeat(32), vec![]);
    let dir = study_dir();
    let d = quiet(rules::check_named(
        &spec,
        v0(),
        &with_box(dir.path(), with_original(Some(log))),
    ));
    assert_eq!(codes_paths(&d), [("W-REF-001", "study.replicates")]);
    assert_eq!(d[0].severity, Severity::Warning);
    assert_eq!(
        d[0].problem,
        "A value waits on a study that has not finished. Waits on study orig, which is not done."
    );
    // Not registered here: pending too. A pending original raises no E-RPL-001 or E-RPL-002.
    let found = at_link(&spec, with_original(None));
    assert_eq!(
        found,
        [(
            "W-REF-001".to_string(),
            "A value waits on a study that has not finished. Waits on study orig, which is not registered.".to_string()
        )]
    );
}

#[test]
fn a_wrong_done_hash_is_e_rpl_001() {
    let log = original_log("pass", "test", true);
    let hash = done_hash(&log);
    let found = at_link(
        &replication(&"ab".repeat(32), vec![]),
        with_original(Some(log)),
    );
    assert_eq!(codes(&found), ["E-RPL-001"]);
    assert_eq!(
        found[0].1,
        format!(
            "study.replicates.done is not the hash of the original's done record. The done record of study orig has hash {hash}."
        )
    );
}

#[test]
fn an_original_that_failed_is_e_rpl_002() {
    let log = original_log("fail", "test", true);
    let found = at_link(
        &replication(&done_hash(&log), vec![]),
        with_original(Some(log)),
    );
    assert_eq!(codes(&found), ["E-RPL-002"]);
    assert_eq!(
        found[0].1,
        "The original's verdict for the hypothesis is not a pass on its test, or the original is in the test log and this study is not. Study orig's verdict for H1 is fail, on basis test."
    );
    // A wrong hash as well: both, the hash first.
    let log = original_log("fail", "test", true);
    let found = at_link(
        &replication(&"ab".repeat(32), vec![]),
        with_original(Some(log)),
    );
    assert_eq!(codes(&found), ["E-RPL-001", "E-RPL-002"]);
}

#[test]
fn an_original_that_passed_on_an_estimate_is_e_rpl_002() {
    let log = original_log("pass", "estimate", true);
    let found = at_link(
        &replication(&done_hash(&log), vec![]),
        with_original(Some(log)),
    );
    assert_eq!(codes(&found), ["E-RPL-002"]);
    assert!(
        found[0]
            .1
            .ends_with("Study orig's verdict for H1 is pass, on basis estimate."),
        "{found:?}"
    );
    // No verdict for the hypothesis at all.
    let mut log = original_log("pass", "test", false);
    for r in log.iter_mut().filter(|r| r.kind == "verdict") {
        r.body["hypothesis"] = json!("H2");
    }
    let body = common::done_body(&log);
    log.push(common::record("orig", log.len() as u64, "done", body));
    let found = at_link(
        &replication(&done_hash(&log), vec![]),
        with_original(Some(log)),
    );
    assert_eq!(codes(&found), ["E-RPL-002"]);
    assert!(
        found[0].1.ends_with("Study orig holds no verdict for H1."),
        "{found:?}"
    );
}

#[test]
fn an_exploratory_replication_is_e_rpl_003() {
    let log = original_log("pass", "test", true);
    let done = done_hash(&log);
    let exploratory = vec![("/study/mode", j(json!("exploratory")))];
    let found = at_link(
        &replication(&done, exploratory.clone()),
        with_original(Some(log.clone())),
    );
    assert_eq!(codes(&found), ["E-RPL-003"]);
    assert_eq!(
        found[0].1,
        "This study is not confirmatory, or has no hypothesis with a claim under the original's hypothesis id. This study is exploratory."
    );
    // No hypothesis of that id with a claim.
    let unclaimed = vec![hyp("id", j(json!("H2")))];
    let found = at_link(&replication(&done, unclaimed), with_original(Some(log)));
    assert_eq!(codes(&found), ["E-RPL-003"]);
    assert!(
        found[0]
            .1
            .ends_with("This study has no hypothesis H1 with a claim."),
        "{found:?}"
    );
    // E-RPL-003 is reported whatever the original's state.
    let pending = original_log("pass", "test", false);
    let found = at_link(
        &replication(&done, exploratory),
        with_original(Some(pending)),
    );
    assert_eq!(codes(&found), ["W-REF-001", "E-RPL-003"]);
}

#[test]
fn the_replication_table_is_typed() {
    let log = original_log("pass", "test", true);
    let mut spec = replication(&done_hash(&log), vec![]);
    let generic = |s: &Value| -> Vec<(String, String)> {
        (rules::check_generic(s, v0()).into_iter())
            .filter(|d| d.path.starts_with("study.replicates"))
            .map(|d| (d.code, d.path))
            .collect()
    };
    assert_eq!(generic(&spec), []);
    spec["study"]["replicates"]["criterion"] = json!("votes");
    spec["study"]["replicates"]["extra"] = json!(1);
    spec["study"]["replicates"]
        .as_object_mut()
        .unwrap()
        .remove("done");
    let found = generic(&spec);
    for want in [
        ("E-REQ-001", "study.replicates.done"),
        ("E-ENM-001", "study.replicates.criterion"),
        ("E-KEY-001", "study.replicates.extra"),
    ] {
        let want = (want.0.to_string(), want.1.to_string());
        assert!(found.contains(&want), "{want:?}: {found:?}");
    }
    spec["study"]["replicates"] =
        json!({ "study": "Orig!", "done": 1, "hypothesis": "H 1", "criterion": "verdict" });
    let found = generic(&spec);
    for want in [
        ("E-FMT-001", "study.replicates.study"),
        ("E-FMT-001", "study.replicates.hypothesis"),
        ("E-TYP-001", "study.replicates.done"),
    ] {
        let want = (want.0.to_string(), want.1.to_string());
        assert!(found.contains(&want), "{want:?}: {found:?}");
    }
}

#[test]
fn a_link_with_one_bad_id_gets_no_named_diagnostic() {
    // The format rule reports the bad id; the named rules read the link only when both ids
    // are well formed.
    let log = original_log("pass", "test", true);
    for (key, bad) in [("study", "Orig!"), ("hypothesis", "H 1")] {
        let mut spec = replication(&done_hash(&log), vec![]);
        spec["study"]["replicates"][key] = json!(bad);
        let found = at_link(&spec, with_original(Some(log.clone())));
        assert_eq!(found, [], "{key}");
    }
}

/// The diagnostics at `study.replicates` of a replication in the test log or not, of an original
/// that passed its test and registered in `log`.
fn across_logs(log: &str, test_log: bool) -> Vec<(String, String)> {
    let original = original_in(log, "pass", "test", true);
    let spec = replication(
        &done_hash(&original),
        vec![("/study/test_log", j(json!(test_log)))],
    );
    at_link(&spec, with_original(Some(original)))
}

#[test]
fn a_plan_log_original_backs_a_plan_log_replication() {
    assert_eq!(across_logs("planlog", false), []);
}

#[test]
fn a_plan_log_original_backs_a_test_log_replication() {
    assert_eq!(across_logs("planlog", true), []);
}

#[test]
fn a_test_log_original_backs_a_test_log_replication() {
    assert_eq!(across_logs("testlog", true), []);
}

#[test]
fn a_test_log_original_backs_no_plan_log_replication() {
    let found = across_logs("testlog", false);
    assert_eq!(codes(&found), ["E-RPL-002"]);
    assert!(
        found[0].1.ends_with(
            "Study orig is registered in the test log, which never counts, and this study is not."
        ),
        "{found:?}"
    );
    // The log decides before the verdict: a failed test-log original names the log.
    let original = original_in("testlog", "fail", "test", true);
    let spec = replication(&done_hash(&original), vec![]);
    let found = at_link(&spec, with_original(Some(original)));
    assert_eq!(codes(&found), ["E-RPL-002"]);
    assert!(found[0].1.contains("test log"), "{found:?}");
}

#[test]
fn a_replication_of_itself_is_e_ref_002() {
    let log = original_log("pass", "test", true);
    let mut spec = replication(&done_hash(&log), vec![]);
    spec["study"]["replicates"]["study"] = json!("my-study");
    let dir = study_dir();
    let d = quiet(rules::check_named(
        &spec,
        v0(),
        &with_box(dir.path(), with_original(Some(log))),
    ));
    assert_eq!(
        codes_paths(&d),
        [("E-REF-002", "study.replicates.study")],
        "{d:?}"
    );
}

#[test]
fn a_done_pin_is_a_bare_record_hash() {
    let log = original_log("pass", "test", true);
    let mut spec = replication(&done_hash(&log), vec![]);
    let at_done = |s: &Value| -> Vec<String> {
        (rules::check_generic(s, v0()).into_iter())
            .filter(|d| d.path == "study.replicates.done")
            .map(|d| d.code)
            .collect()
    };
    assert_eq!(at_done(&spec), Vec::<String>::new());
    for bad in [
        String::new(),
        format!("sha256:{}", "ab".repeat(32)),
        "AB".repeat(32),
        "ab".repeat(31),
    ] {
        spec["study"]["replicates"]["done"] = json!(bad);
        assert_eq!(at_done(&spec), ["E-FMT-003"], "{bad}");
    }
}
