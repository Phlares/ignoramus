use ignorarium::machine::Machine;
use ignorarium::schedule::{self, Row, Schedule, ScheduleError, expand};
use ignorarium::seed::seed;
use ignorarium::spec::model::{Pick, Role, Scalar, Spec};
use ignorarium::units::{self, Cluster};
use serde_json::{Value, json};
use std::path::Path;

const H: &str = "7ce680b26ed62ffb64d760b3842f3dd4b6272afee1b0d9c3050a489c62be0ab8";

fn hash() -> [u8; 32] {
    hex::decode(H).unwrap().try_into().unwrap()
}

fn template() -> Value {
    ignorarium::spec::load(Path::new("../../templates/numeric-ablation.toml"))
        .unwrap()
        .value
}

/// The template with `conds`, the confirmation stage running every one but the reference.
fn spec(conds: &[&str], reference: &str, repeats: u64) -> Spec {
    let mut v = template();
    v["design"]["conditions"] = Value::Array(conds.iter().map(|c| json!({"id": c})).collect());
    v["design"]["reference"] = json!(reference);
    v["design"]["repeats"] = json!(repeats);
    let others: Vec<_> = conds.iter().filter(|c| **c != reference).collect();
    v["design"]["confirmation"] = json!({ "conditions": others });
    Spec::from_value(&v).unwrap()
}

fn cluster(path: &str, stratum: &str, picked: &[u32]) -> Cluster {
    cluster_of(Role::Confirmation, path, stratum, picked)
}

fn cluster_of(role: Role, path: &str, stratum: &str, picked: &[u32]) -> Cluster {
    Cluster {
        path: path.into(),
        stratum: stratum.into(),
        role,
        picked: picked.to_vec(),
    }
}

/// Candidates `a` and `b` against the reference `exact` in a selection stage; the
/// confirmation stage runs the pick.
fn staged(repeats: u64) -> Spec {
    let mut v = template();
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }, { "id": "b" }]);
    v["design"]["repeats"] = json!(repeats);
    v["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": ["b", "a"], "rule": "best-mean" });
    v["design"]["confirmation"] = json!({ "conditions": ["selected"] });
    Spec::from_value(&v).unwrap()
}

/// A selection cluster in stratum `z` and confirmation clusters in strata that sort before it.
fn stage_clusters() -> Vec<Cluster> {
    vec![
        cluster("c2", "a", &[1]),
        cluster_of(Role::Selection, "s", "z", &[0, 4]),
        cluster("c1", "a", &[0]),
    ]
}

/// (stage, unit, condition, repeat) of each row.
fn stage_rows(rows: &[Row]) -> Vec<(&str, &str, &str, u32)> {
    rows.iter()
        .map(|r| (&r.stage[..], &r.unit[..], &r.condition[..], r.repeat))
        .collect()
}

#[test]
fn the_selection_stage_runs_its_candidates_on_selection_inputs_only() {
    let rows = expand(&staged(1), &hash(), &stage_clusters()).unwrap();
    // The selection stage comes first, whatever the strata; the reference, then the
    // candidates in the order the stage lists them.
    assert_eq!(
        stage_rows(&rows[..6]),
        [
            ("selection", "s#0", "exact", 0),
            ("selection", "s#0", "b", 0),
            ("selection", "s#0", "a", 0),
            ("selection", "s#4", "exact", 0),
            ("selection", "s#4", "b", 0),
            ("selection", "s#4", "a", 0),
        ]
    );
    assert!(rows[..6].iter().all(|r| r.cluster == "s"));
    assert!(rows[6..].iter().all(|r| r.stage == "confirmation"));
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.index, i as u64);
        assert_eq!(r.seed_hex, hex::encode(seed(&hash(), &format!("row/{i}"))));
    }
}

#[test]
fn the_confirmation_stage_runs_selected_on_confirmation_inputs_only() {
    let rows = expand(&staged(2), &hash(), &stage_clusters()).unwrap();
    assert_eq!(rows.len(), 2 * 3 * 2 + 2 * 2 * 2);
    assert_eq!(
        stage_rows(&rows[12..]),
        [
            ("confirmation", "c1#0", "exact", 0),
            ("confirmation", "c1#0", "exact", 1),
            ("confirmation", "c1#0", "selected", 0),
            ("confirmation", "c1#0", "selected", 1),
            ("confirmation", "c2#1", "exact", 0),
            ("confirmation", "c2#1", "exact", 1),
            ("confirmation", "c2#1", "selected", 0),
            ("confirmation", "c2#1", "selected", 1),
        ]
    );
    // Without a selection stage, a selection input runs nothing.
    let rows = expand(
        &spec(&["exact", "a"], "exact", 1),
        &hash(),
        &stage_clusters(),
    )
    .unwrap();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|r| r.stage == "confirmation" && r.cluster != "s")
    );
}

#[test]
fn the_estimate_counts_each_stage() {
    // Two stages: 4 candidates on 8 texts, then the pick on 52 texts, 4 units per text.
    let mut v = template();
    let ids = ["exact", "c1", "c2", "c3", "c4"];
    v["design"]["conditions"] = json!(ids.map(|id| json!({ "id": id })));
    v["design"]["units_per_cluster"] = json!(4);
    v["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": &ids[1..], "rule": "best-mean" });
    v["design"]["confirmation"] = json!({ "conditions": ["selected"] });
    let texts = |role: &str, n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| input(&format!("data/{role}-{i:02}.txt"), role, 10))
            .collect()
    };
    let mut inputs = texts("selection", 8);
    inputs.extend(texts("confirmation", 52));
    v["inputs"] = json!(inputs);
    let s = Spec::from_value(&v).unwrap();
    let rows = schedule::rows(&s, &hash(), false).unwrap();
    let e = ignorarium::estimate::estimate(&s, &Machine::default(), &rows);
    // 5 conditions x 8 texts x 4 units, then 2 x 52 x 4.
    assert_eq!(e.rows, 5 * 8 * 4 + 2 * 52 * 4);
    assert_eq!(e.rows, 576);
    let per: Vec<(&str, u64)> = e
        .rows_per_condition
        .iter()
        .map(|(id, n)| (id.as_str(), *n))
        .collect();
    assert_eq!(
        per,
        [
            ("exact", 32 + 208),
            ("c1", 32),
            ("c2", 32),
            ("c3", 32),
            ("c4", 32),
            ("selected", 208)
        ]
    );
}

/// One cluster `c` whose units are 0..n.
fn units(n: u32) -> Vec<Cluster> {
    vec![cluster("c", "s", &(0..n).collect::<Vec<_>>())]
}

#[test]
fn seed_known_vector() {
    assert_eq!(
        hex::encode(seed(&hash(), "row/0")),
        "fa5756770dff6ffcafe01f76a66a5afbe23765faefd65eeabee1a9d845514ce9"
    );
}

#[test]
fn seed_depends_on_hash_and_path() {
    let mut other = hash();
    other[0] ^= 1;
    assert_ne!(seed(&hash(), "row/0"), seed(&hash(), "row/1"));
    assert_ne!(seed(&hash(), "row/0"), seed(&other, "row/0"));
}

#[test]
fn expansion_count_and_order() {
    let s = spec(&["a", "ref"], "ref", 2);
    let rows = expand(&s, &hash(), &units(3)).unwrap();
    assert_eq!(rows.len(), 12);
    assert_eq!(rows[0].condition, "ref");
    let first: Vec<_> = rows[..4]
        .iter()
        .map(|r| (r.unit.as_str(), r.condition.as_str(), r.repeat))
        .collect();
    assert_eq!(
        first,
        [
            ("c#0", "ref", 0),
            ("c#0", "ref", 1),
            ("c#0", "a", 0),
            ("c#0", "a", 1)
        ]
    );
    assert_eq!(rows[4].unit, "c#1");
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.index, i as u64);
        assert_eq!(r.shard, 0);
    }
}

#[test]
fn row_count_for_second_shape() {
    let s = spec(&["a", "b", "c"], "b", 1);
    let rows = expand(&s, &hash(), &units(2)).unwrap();
    assert_eq!(rows.len(), 6);
    let conds: Vec<_> = rows[..3].iter().map(|r| r.condition.as_str()).collect();
    assert_eq!(conds, ["b", "a", "c"]);
}

#[test]
fn rows_name_units_by_path_and_index() {
    let s = spec(&["r"], "r", 1);
    let rows = expand(&s, &hash(), &[cluster("data/a.txt", "code", &[3, 7])]).unwrap();
    let got: Vec<_> = rows
        .iter()
        .map(|r| (&r.unit[..], &r.cluster[..], &r.stratum[..]))
        .collect();
    assert_eq!(
        got,
        [
            ("data/a.txt#3", "data/a.txt", "code"),
            ("data/a.txt#7", "data/a.txt", "code")
        ]
    );
}

#[test]
fn clusters_sort_by_stratum_then_path_and_their_order_is_irrelevant() {
    let s = spec(&["r"], "r", 1);
    let a = vec![
        cluster("c2", "s1", &[0]),
        cluster("c1", "s1", &[1, 4]),
        cluster("c9", "s0", &[2]),
    ];
    let mut b = a.clone();
    b.reverse();
    let ra = expand(&s, &hash(), &a).unwrap();
    assert_eq!(ra, expand(&s, &hash(), &b).unwrap());
    let order: Vec<_> = ra
        .iter()
        .map(|r| (&r.stratum[..], &r.cluster[..], &r.unit[..]))
        .collect();
    assert_eq!(
        order,
        [
            ("s0", "c9", "c9#2"),
            ("s1", "c1", "c1#1"),
            ("s1", "c1", "c1#4"),
            ("s1", "c2", "c2#0")
        ]
    );
}

fn input(path: &str, role: &str, units: u32) -> Value {
    json!({
        "path": path, "sha256": "", "role": role, "stratum": "fiction", "units": units,
        "licence": { "spdx": "", "type": "unspecified", "source": "", "creators": [] }
    })
}

#[test]
fn the_schedule_of_a_spec_holds_each_clusters_picked_units() {
    let mut v: Value = ignorarium::spec::load(Path::new("../../templates/numeric-ablation.toml"))
        .unwrap()
        .value;
    v["design"]["units_per_cluster"] = json!(5);
    v["design"]["repeats"] = json!(2);
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }, { "id": "b" }]);
    v["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": ["a", "b"], "rule": "best-mean" });
    v["design"]["confirmation"] = json!({ "conditions": ["a", "b"] });
    v["inputs"] = json!([
        input("data/cal.txt", "calibration", 40),
        input("data/s.txt", "selection", 2),
        input("data/c.txt", "confirmation", 7),
    ]);
    let s = Spec::from_value(&v).unwrap();
    let rows = schedule::rows(&s, &hash(), false).unwrap();
    assert_eq!(
        rows,
        expand(&s, &hash(), &units::clusters(&s, &hash())).unwrap()
    );
    // (2 + 5 units) × 3 conditions × 2 repeats: the count the row cap rule computes.
    assert_eq!(rows.len(), 42);
    let picked = units::pick(5, 7, Pick::Seeded, seed(&hash(), "units/data/c.txt"));
    let want: Vec<String> = ["data/s.txt#0".to_string(), "data/s.txt#1".into()]
        .into_iter()
        .chain(picked.iter().map(|i| format!("data/c.txt#{i}")))
        .collect();
    let mut got: Vec<String> = rows.iter().map(|r| r.unit.clone()).collect();
    got.dedup();
    assert_eq!(got, want);
}

#[test]
fn row_seeds_follow_the_row_path() {
    let s = spec(&["r"], "r", 1);
    let rows = expand(&s, &hash(), &units(2)).unwrap();
    assert_eq!(rows[0].seed_hex, hex::encode(seed(&hash(), "row/0")));
    assert_eq!(rows[1].seed_hex, hex::encode(seed(&hash(), "row/1")));
    assert_ne!(rows[0].seed_hex, rows[1].seed_hex);
}

#[test]
fn unknown_reference_is_an_error() {
    let s = spec(&["a", "b"], "zzz", 1);
    let e = expand(&s, &hash(), &units(1)).unwrap_err();
    assert_eq!(e.to_string(), "design.reference `zzz` names no condition");
}

#[test]
fn huge_repeats_with_no_units_do_not_overflow() {
    let s = spec(&["a", "b"], "a", u32::MAX as u64);
    assert!(expand(&s, &hash(), &[]).unwrap().is_empty());
}

fn sched(n: u32) -> Schedule {
    let rows: Vec<Row> = expand(&spec(&["r"], "r", 1), &hash(), &units(n)).unwrap();
    Schedule::new(&hash(), rows)
}

#[test]
fn schedule_write_once_refuses_a_different_schedule() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (sched(1), sched(2));
    schedule::write_once(dir.path(), &a).unwrap();
    schedule::write_once(dir.path(), &a).unwrap();
    let before = std::fs::read(dir.path().join("schedule.json")).unwrap();
    assert!(matches!(
        schedule::write_once(dir.path(), &b),
        Err(ScheduleError::Differs)
    ));
    assert_eq!(
        std::fs::read(dir.path().join("schedule.json")).unwrap(),
        before
    );
    assert!(!dir.path().join("schedule.json.tmp").exists());
}

#[test]
fn a_schedule_of_another_box_version_stays() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("schedule.json");
    let mut old = sched(1);
    old.box_version = "0.0.0".into();
    schedule::write_once(dir.path(), &old).unwrap();
    let before = std::fs::read(&file).unwrap();
    schedule::write_once(dir.path(), &sched(1)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // Only the version may differ: not the rows, not the form, not a file with no version.
    let spaced = String::from_utf8(before).unwrap().replace(':', ": ");
    old.rows = sched(2).rows;
    let rows = String::from_utf8(old.to_bytes().unwrap()).unwrap();
    for other in [spaced.as_str(), rows.as_str(), "{}\n", "not JSON"] {
        std::fs::write(&file, other).unwrap();
        assert!(
            matches!(
                schedule::write_once(dir.path(), &sched(1)),
                Err(ScheduleError::Differs)
            ),
            "{other}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
    }
}

#[test]
fn schedule_file_is_canonical_json_with_one_trailing_lf() {
    let dir = tempfile::tempdir().unwrap();
    let s = sched(1);
    schedule::write_once(dir.path(), &s).unwrap();
    let bytes = std::fs::read(dir.path().join("schedule.json")).unwrap();
    assert_eq!(bytes.last(), Some(&b'\n'));
    assert_ne!(bytes[bytes.len() - 2], b'\n');
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["box_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["spec_hash"], format!("sha256:{H}"));
    assert_eq!(v["rows"][0]["seed_hex"], s.rows[0].seed_hex);
    let mut canon = ignorarium::canon::to_canonical(&v).unwrap();
    canon.push(b'\n');
    assert_eq!(bytes, canon);
}

#[cfg(unix)]
#[test]
fn symlinked_schedule_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, b"x").unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join("schedule.json")).unwrap();
    assert!(matches!(
        schedule::write_once(dir.path(), &sched(1)),
        Err(ScheduleError::Symlink)
    ));
    assert_eq!(std::fs::read(&target).unwrap(), b"x");
}

#[test]
fn schedule_spec_hash_matches_the_raw_spec_hash() {
    let raw = ignorarium::spec::load(Path::new("../../templates/numeric-ablation.toml")).unwrap();
    let digest: [u8; 32] = hex::decode(raw.hash.strip_prefix("sha256:").unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(Schedule::new(&digest, vec![]).spec_hash, raw.hash);
}

/// The template with 3 of its confirmation input's units: 3 units x 2 conditions = 6 rows.
fn three_units() -> Spec {
    let mut v = template();
    v["design"]["units_per_cluster"] = json!(3);
    Spec::from_value(&v).unwrap()
}

#[test]
fn rechecks_take_one_row_per_condition_after_its_original() {
    let s = three_units();
    let base = schedule::rows(&s, &hash(), false).unwrap();
    assert_eq!(base.len(), 6);
    assert!(base.iter().all(|r| r.recheck_of.is_none()));
    let rows = schedule::rows(&s, &hash(), true).unwrap();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows, schedule::with_rechecks(base.clone(), &hash()));
    // Without its copies the schedule is the one without rechecks, in its order.
    let originals: Vec<Row> = (rows.iter())
        .filter(|r| r.recheck_of.is_none())
        .cloned()
        .collect();
    assert_eq!(originals, base);
    // One copy per condition id, numbered after the last row in order of first appearance.
    let mut copies: Vec<(usize, &Row)> = (rows.iter().enumerate())
        .filter(|(_, r)| r.recheck_of.is_some())
        .collect();
    copies.sort_by_key(|(_, c)| c.index);
    let ids: Vec<(u64, &str)> = (copies.iter())
        .map(|(_, c)| (c.index, &c.condition[..]))
        .collect();
    assert_eq!(ids, [(6, "exact"), (7, "arm-a")]);
    // Each copy sits right after its original and is the original in all but its index.
    for (at, copy) in copies {
        let original = &rows[at - 1];
        assert_eq!(copy.recheck_of, Some(original.index), "{at}");
        let undone = Row {
            index: original.index,
            recheck_of: None,
            ..copy.clone()
        };
        assert_eq!(&undone, original, "{at}");
    }
}

#[test]
fn the_recheck_pick_is_fixed_by_the_spec_hash() {
    let s = spec(&["a", "ref"], "ref", 1);
    // For each condition, the place among its own rows of the row its copy repeats.
    let picks = |h: &[u8; 32]| -> Vec<u32> {
        let rows = expand(&s, h, &units(10)).unwrap();
        let checked = schedule::with_rechecks(rows.clone(), h);
        assert_eq!(checked, schedule::with_rechecks(rows.clone(), h));
        let place = |c: &str| {
            let of: Vec<u64> = (rows.iter())
                .filter(|r| r.condition == c)
                .map(|r| r.index)
                .collect();
            let copy = (checked.iter())
                .find(|r| r.recheck_of.is_some() && r.condition == c)
                .unwrap();
            let at = of.iter().position(|i| Some(*i) == copy.recheck_of).unwrap();
            let want = units::pick(1, 10, Pick::Seeded, seed(h, &format!("recheck/{c}")));
            assert_eq!(vec![at as u32], want, "{c}");
            at as u32
        };
        vec![place("ref"), place("a")]
    };
    let seen: std::collections::BTreeSet<Vec<u32>> = (0u8..8).map(|b| picks(&[b; 32])).collect();
    assert!(seen.len() > 1, "another hash, another pick: {seen:?}");
}

#[test]
fn a_plan_without_determinism_keeps_its_schedule_bytes() {
    let s = three_units();
    let text = |rows: Vec<Row>| {
        String::from_utf8(Schedule::new(&hash(), rows).to_bytes().unwrap()).unwrap()
    };
    let keys = |text: &str| -> Vec<Vec<String>> {
        let v: Value = serde_json::from_str(text).unwrap();
        (v["rows"].as_array().unwrap().iter())
            .map(|r| r.as_object().unwrap().keys().cloned().collect())
            .collect()
    };
    let fields: Vec<String> = [
        "cluster",
        "condition",
        "index",
        "repeat",
        "seed_hex",
        "shard",
        "stage",
        "stratum",
        "unit",
    ]
    .map(String::from)
    .to_vec();
    let plain = text(schedule::rows(&s, &hash(), false).unwrap());
    assert!(!plain.contains("recheck_of"), "{plain}");
    assert_eq!(keys(&plain), vec![fields.clone(); 6]);
    // A copy alone adds the key, with its original's index.
    let checked = schedule::rows(&s, &hash(), true).unwrap();
    let v: Value = serde_json::from_str(&text(checked.clone())).unwrap();
    for (r, row) in v["rows"].as_array().unwrap().iter().zip(&checked) {
        let want = match row.recheck_of {
            Some(of) => json!(of),
            None => Value::Null,
        };
        assert_eq!(r.get("recheck_of").cloned().unwrap_or(Value::Null), want);
    }
    assert_eq!(text(checked).matches("\"recheck_of\"").count(), 2);
}

// ---- reserve rows ----

/// A reserve input pinned to `pin`.
fn reserve_input(path: &str, stratum: &str, pin: &str) -> Value {
    let mut r = input(path, "reserve", 4);
    r["stratum"] = json!(stratum);
    r["sha256"] = json!(pin);
    r
}

/// The template with 2 units per cluster, a re-size, one confirmation input `data/c.txt` in
/// `fiction` and the inputs `more`.
fn reserved(more: &[Value]) -> Spec {
    let mut v = template();
    v["design"]["units_per_cluster"] = json!(2);
    let mut inputs = vec![input("data/c.txt", "confirmation", 4)];
    inputs.extend_from_slice(more);
    v["inputs"] = json!(inputs);
    v["design"]["resize"] = json!({ "rule": "blinded-once" });
    Spec::from_value(&v).unwrap()
}

fn rows_of(s: &Spec) -> Vec<Row> {
    schedule::rows(s, &hash(), false).unwrap()
}

#[test]
fn reserve_rows_follow_every_confirmation_row() {
    let mut v = template();
    v["design"]["units_per_cluster"] = json!(1);
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }, { "id": "b" }]);
    v["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": ["a", "b"], "rule": "best-mean" });
    v["design"]["confirmation"] = json!({ "conditions": ["a"] });
    v["design"]["resize"] = json!({ "rule": "blinded-once" });
    // The reserve input sorts first by stratum and path; its rows still come last.
    let mut r = reserve_input("data/a.txt", "a-stratum", "11");
    r["units"] = json!(1);
    let mut c = input("data/z.txt", "confirmation", 1);
    c["stratum"] = json!("z-stratum");
    let mut s = input("data/s.txt", "selection", 1);
    s["stratum"] = json!("z-stratum");
    v["inputs"] = json!([r, c, s]);
    let rows = rows_of(&Spec::from_value(&v).unwrap());
    let got: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|r| (&r.stage[..], &r.cluster[..], &r.condition[..]))
        .collect();
    assert_eq!(
        got,
        [
            ("selection", "data/s.txt", "exact"),
            ("selection", "data/s.txt", "a"),
            ("selection", "data/s.txt", "b"),
            ("confirmation", "data/z.txt", "exact"),
            ("confirmation", "data/z.txt", "a"),
            ("reserve", "data/a.txt", "exact"),
            ("reserve", "data/a.txt", "a"),
        ]
    );
    assert_eq!(schedule::RESERVE_STAGE, "reserve");
    let indices: Vec<u64> = rows.iter().map(|r| r.index).collect();
    assert_eq!(indices, (0..7).collect::<Vec<_>>());
}

#[test]
fn reserve_rows_go_by_stratum_then_pin_not_path() {
    // Paths ascend a, b, c, d; the order is stratum x before y, then the lower pin first.
    let inputs = [
        reserve_input("data/a.txt", "y", "02"),
        reserve_input("data/b.txt", "x", "09"),
        reserve_input("data/c.txt", "y", "01"),
        reserve_input("data/d.txt", "x", "03"),
    ];
    let rows = rows_of(&reserved(&inputs));
    let mut order: Vec<(&str, &str)> = rows
        .iter()
        .filter(|r| r.stage == "reserve")
        .map(|r| (&r.stratum[..], &r.cluster[..]))
        .collect();
    order.dedup();
    assert_eq!(
        order,
        [
            ("x", "data/d.txt"),
            ("x", "data/b.txt"),
            ("y", "data/c.txt"),
            ("y", "data/a.txt")
        ]
    );
    // The inputs listed the other way give the same rows.
    let mut flipped = inputs.to_vec();
    flipped.reverse();
    assert_eq!(rows_of(&reserved(&flipped)), rows);
}

#[test]
fn reserve_rows_run_the_confirmation_conditions() {
    let mut v = template();
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }, { "id": "b" }]);
    v["design"]["confirmation"] = json!({ "conditions": ["b"] });
    v["design"]["repeats"] = json!(2);
    v["design"]["units_per_cluster"] = json!(2);
    v["design"]["resize"] = json!({ "rule": "blinded-once" });
    v["inputs"] = json!([
        input("data/c.txt", "confirmation", 4),
        reserve_input("data/r.txt", "fiction", "05")
    ]);
    let rows = rows_of(&Spec::from_value(&v).unwrap());
    let per = |stage: &str| -> Vec<(String, u32)> {
        (rows.iter())
            .filter(|r| r.stage == stage)
            .map(|r| (r.condition.clone(), r.repeat))
            .collect()
    };
    // Two units x (the reference, then b) x two repeats, for both stages.
    assert_eq!(per("reserve").len(), 8);
    assert_eq!(per("reserve"), per("confirmation"));
    assert!(rows.iter().all(|r| r.condition != "a"));
}

#[test]
fn rechecks_never_copy_a_reserve_row() {
    let s = reserved(&[reserve_input("data/r.txt", "fiction", "05")]);
    let base = rows_of(&s);
    assert_eq!(base.iter().filter(|r| r.stage == "reserve").count(), 4);
    for b in 0u8..16 {
        let h = [b; 32];
        let rows = schedule::rows(&s, &h, true).unwrap();
        let copies: Vec<&Row> = rows.iter().filter(|r| r.recheck_of.is_some()).collect();
        assert_eq!(copies.len(), 2, "hash byte {b}");
        for copy in copies {
            let of = (rows.iter())
                .find(|r| Some(r.index) == copy.recheck_of && r.recheck_of.is_none())
                .unwrap();
            assert_eq!(
                (&of.stage[..], &copy.stage[..]),
                ("confirmation", "confirmation")
            );
        }
    }
    // The draw is over the condition's non-reserve rows: the place among them.
    let checked = schedule::with_rechecks(base.clone(), &hash());
    let copy = (checked.iter())
        .find(|r| r.recheck_of.is_some() && r.condition == "arm-a")
        .unwrap();
    let own: Vec<u64> = (base.iter())
        .filter(|r| r.condition == "arm-a" && r.stage != "reserve")
        .map(|r| r.index)
        .collect();
    assert_eq!(own.len(), 2);
    let at = units::pick(1, 2, Pick::Seeded, seed(&hash(), "recheck/arm-a"));
    assert_eq!(copy.recheck_of, Some(own[at[0] as usize]));
    // The copies are numbered after every row, reserve rows included.
    let mut idx: Vec<u64> = checked
        .iter()
        .filter(|r| r.recheck_of.is_some())
        .map(|r| r.index)
        .collect();
    idx.sort();
    assert_eq!(idx, [8, 9]);
}

#[test]
fn a_schedule_without_reserve_keeps_its_bytes() {
    assert_eq!(
        pinned_hash(rows_of(&three_units())),
        "f9ddb14692d56ddc21aed6c98f95690313b3dd8805a93c710ac4bee780b461d4"
    );
}

#[test]
fn the_estimate_charges_every_reserve_row() {
    let cost = |s: &Spec| ignorarium::estimate::estimate(s, &Machine::default(), &rows_of(s));
    let without = cost(&reserved(&[]));
    // 2 units x (the reference and arm-a), once for the confirmation cluster.
    assert_eq!(without.rows, 4);
    let with = cost(&reserved(&[reserve_input("data/r.txt", "fiction", "05")]));
    assert_eq!(with.rows, 8);
    assert_eq!(with.cpu_hours, 2.0 * without.cpu_hours);
    assert_eq!(
        with.rows_per_condition,
        [("exact".to_string(), 4), ("arm-a".to_string(), 4)]
    );
}
#[test]
fn a_text_that_reads_as_a_number_is_its_own_child() {
    // a holds m = "64", a text. 64 and 64.0 are one number child; "64" is the parent's own
    // value; "64.0" is a text child, shown quoted so its id differs from the number's.
    let mut v = template();
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a", "params": { "m": "64" } }]);
    v["mutations"]["operators"] =
        json!([{ "name": "m", "type": "enum", "range": [64, "64", "64.0"], "acts_on": "a" }]);
    v["mutations"]["triggers"] = json!([trigger(
        "T1",
        json!({ "a": 1.0 }),
        json!([{ "operator": "m", "values": [64, "64", "64.0", 64.0, "x"] }])
    )]);
    let s = Spec::from_value(&v).unwrap();
    assert_eq!(child_ids(&s), ["a~m=64", "a~m=\"64.0\"", "a~m=x"]);
    let values: Vec<Scalar> = schedule::children(&s)
        .into_iter()
        .map(|c| c.value)
        .collect();
    assert_eq!(
        values,
        [
            Scalar::Int(64),
            Scalar::Text("64.0".into()),
            Scalar::Text("x".into())
        ]
    );
}

/// The hash of the schedule bytes of `s` from its own clusters.
fn schedule_hash(s: &Spec, rechecks: bool) -> String {
    pinned_hash(schedule::rows(s, &hash(), rechecks).unwrap())
}

/// The hash of `rows` as box 0.0.1 wrote them: the file names the box version, and the pinned
/// hashes are of that box's files.
fn pinned_hash(rows: Vec<Row>) -> String {
    let mut s = Schedule::new(&hash(), rows);
    s.box_version = "0.0.1".into();
    ignorarium::canon::sha256_hex(&s.to_bytes().unwrap())
}

#[test]
fn a_spec_without_triggers_has_an_identical_schedule() {
    // The hashes are those of the schedules the box wrote before triggers spawned children.
    let plain = template();
    let mut staged = template();
    staged["design"]["units_per_cluster"] = json!(2);
    staged["design"]["repeats"] = json!(2);
    staged["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }, { "id": "b" }]);
    staged["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": ["a", "b"], "rule": "best-mean" });
    staged["design"]["confirmation"] = json!({ "conditions": ["selected"] });
    staged["inputs"] = json!([
        input("data/s.txt", "selection", 3),
        input("data/c.txt", "confirmation", 3),
    ]);
    let legacy = json!([{ "id": "T1", "metric": "ppl-ratio", "threshold_e": 2.0 }]);
    for (v, rechecks, want) in [
        (
            plain,
            false,
            "2d7ecf159ddf1fd564bc875114b6a58cdf8042f43c86f02ab2bb0d95366625c3",
        ),
        (
            staged,
            true,
            "e2bdc05dfe97d7cad9520b16868b9b72d9807257b37db7ef613ba4e4f05d941f",
        ),
    ] {
        let mut with_legacy = v.clone();
        with_legacy["mutations"]["triggers"] = legacy.clone();
        // A selection input with no stage and only a legacy trigger runs nothing.
        let mut unstaged = with_legacy.clone();
        if unstaged["design"].get("selection").is_none() {
            let mut inputs = unstaged["inputs"].as_array().unwrap().clone();
            inputs.push(input("data/s.txt", "selection", 3));
            unstaged["inputs"] = json!(inputs);
        }
        for v in [v, with_legacy, unstaged] {
            let s = Spec::from_value(&v).unwrap();
            assert_eq!(schedule_hash(&s, rechecks), want, "{}", v["mutations"]);
        }
    }
}

// ---- triggers: the trigger-only selection stage and the spawn stage ----

/// A declared trigger `id` on `contrast` that spawns `spawns`.
fn trigger(id: &str, contrast: Value, spawns: Value) -> Value {
    json!({
        "id": id, "outcome": "ppl-ratio", "contrast": contrast, "claim": { "below": 0.0 },
        "statistic": { "quantile": 0.5 }, "threshold_e": 2.0, "spawns": spawns,
    })
}

/// The conditions `exact`, `a` (with `w = 128`), `b` and `c`; the confirmation stage runs `a`
/// `repeats` times. The operators `w` (int, acts on `a`) and `m` (enum, acts on `b`); then
/// `triggers`.
fn spawning(triggers: Value, repeats: u32) -> Spec {
    let mut v = template();
    v["design"]["repeats"] = json!(repeats);
    v["design"]["conditions"] = json!([
        { "id": "exact" }, { "id": "a", "params": { "w": 128 } }, { "id": "b" }, { "id": "c" }
    ]);
    v["design"]["confirmation"] = json!({ "conditions": ["a"] });
    v["mutations"]["operators"] = json!([
        { "name": "w", "type": "int", "range": [64, 512], "acts_on": "a" },
        { "name": "m", "type": "enum", "range": ["x", "y", 64], "acts_on": "b" },
    ]);
    v["mutations"]["triggers"] = triggers;
    Spec::from_value(&v).unwrap()
}

/// One selection cluster `s`, two confirmation clusters and one reserve cluster `r`.
fn spawn_clusters() -> Vec<Cluster> {
    vec![
        cluster_of(Role::Reserve, "r", "a", &[0]),
        cluster("c2", "a", &[1]),
        cluster_of(Role::Selection, "s", "z", &[0]),
        cluster("c1", "a", &[0]),
    ]
}

/// The child ids of `s`, in declared order.
fn child_ids(s: &Spec) -> Vec<String> {
    schedule::children(s).into_iter().map(|c| c.id).collect()
}

#[test]
fn a_trigger_only_stage_runs_the_reference_and_the_contrast_conditions() {
    // T1 names c, T2 names b and c: the stage runs them in the order design.conditions lists
    // them, once each, after the reference. No trigger names a, so a runs no selection row.
    let s = spawning(
        json!([
            trigger("T1", json!({ "c": 1.0 }), json!([])),
            trigger("T2", json!({ "c": 1.0, "b": -1.0 }), json!([])),
        ]),
        1,
    );
    let rows = expand(&s, &hash(), &spawn_clusters()).unwrap();
    assert_eq!(
        stage_rows(&rows[..3]),
        [
            ("selection", "s#0", "exact", 0),
            ("selection", "s#0", "b", 0),
            ("selection", "s#0", "c", 0),
        ]
    );
    assert!(rows[3..].iter().all(|r| r.stage != "selection"));
    // A legacy trigger is inert: the selection input runs nothing.
    let mut v = template();
    v["mutations"]["triggers"] = json!([{ "id": "T1", "metric": "ppl-ratio", "threshold_e": 2.0 }]);
    let legacy = Spec::from_value(&v).unwrap();
    let rows = expand(&legacy, &hash(), &spawn_clusters()).unwrap();
    assert!(rows.iter().all(|r| r.cluster != "s"), "{rows:?}");
}

#[test]
fn spawn_rows_follow_confirmation_and_reserve_rows_in_declared_order() {
    let s = spawning(
        json!([
            trigger(
                "T1",
                json!({ "a": 1.0 }),
                json!([{ "operator": "w", "values": [256, 64] }])
            ),
            trigger(
                "T2",
                json!({ "b": 1.0 }),
                json!([{ "operator": "m", "values": ["y"] }, { "operator": "w", "values": [64] }])
            ),
        ]),
        2,
    );
    assert_eq!(schedule::SPAWN_STAGE, "spawn");
    // Trigger order, then spawns order, then values order; T2's a~w=64 is T1's.
    let children = schedule::children(&s);
    assert_eq!(child_ids(&s), ["a~w=256", "a~w=64", "b~m=y"]);
    let triggers: Vec<Vec<String>> = children.iter().map(|c| c.triggers.clone()).collect();
    assert_eq!(
        triggers,
        [
            vec!["T1".to_string()],
            vec!["T1".into(), "T2".into()],
            vec!["T2".into()]
        ]
    );
    let first = &children[0];
    assert_eq!((&first.parent[..], &first.operator[..]), ("a", "w"));
    assert_eq!(first.value, Scalar::Int(256));
    let rows = expand(&s, &hash(), &spawn_clusters()).unwrap();
    // 1 selection unit x (exact, a, b) x 2, 2 confirmation units x (exact, a) x 2, 1 reserve
    // unit x (exact, a) x 2, then 3 children x 2 confirmation units x 2.
    assert_eq!(rows.len(), 6 + 8 + 4 + 12);
    assert!(rows[14..18].iter().all(|r| r.stage == "reserve"));
    let mut want = vec![];
    for child in ["a~w=256", "a~w=64", "b~m=y"] {
        for unit in ["c1#0", "c2#1"] {
            for repeat in 0..2 {
                want.push(("spawn", unit, child, repeat));
            }
        }
    }
    assert_eq!(stage_rows(&rows[18..]), want);
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.index, i as u64);
        assert_eq!(r.seed_hex, hex::encode(seed(&hash(), &format!("row/{i}"))));
    }
    assert!(rows[18..].iter().all(|r| r.stratum == "a"));
}

#[test]
fn one_child_declared_twice_expands_once() {
    // 64 and 64.0 are one value, inside one trigger and across two.
    let s = spawning(
        json!([
            trigger(
                "T1",
                json!({ "b": 1.0 }),
                json!([{ "operator": "m", "values": [64, "x", 64.0] }])
            ),
            trigger(
                "T2",
                json!({ "b": 1.0 }),
                json!([{ "operator": "m", "values": [64.0, "x"] }])
            ),
        ]),
        1,
    );
    assert_eq!(child_ids(&s), ["b~m=64", "b~m=x"]);
    let children = schedule::children(&s);
    assert_eq!(children[0].value, Scalar::Int(64));
    assert_eq!(children[0].triggers, ["T1", "T2"]);
    let rows = expand(&s, &hash(), &spawn_clusters()).unwrap();
    let spawned: Vec<&str> = (rows.iter())
        .filter(|r| r.stage == "spawn")
        .map(|r| &r.condition[..])
        .collect();
    assert_eq!(spawned, ["b~m=64", "b~m=64", "b~m=x", "b~m=x"]);
    // A float shows as the shortest decimal that reads back to it; -0.0 shows as 0.
    let mut v = template();
    v["design"]["conditions"] = json!([{ "id": "exact" }, { "id": "a" }]);
    v["mutations"]["operators"] =
        json!([{ "name": "f", "type": "float", "range": [-1.0, 1.0], "acts_on": "a" }]);
    v["mutations"]["triggers"] = json!([trigger(
        "T1",
        json!({ "a": 1.0 }),
        json!([{ "operator": "f", "values": [0.25, -0.0, 0.0, 1.0, 1] }])
    )]);
    let s = Spec::from_value(&v).unwrap();
    assert_eq!(child_ids(&s), ["a~f=0.25", "a~f=0", "a~f=1"]);
}

#[test]
fn a_value_equal_to_the_parents_param_expands_no_child() {
    // a holds w = 128: 128 and 128.0 expand nothing. b has no m, so every m value expands.
    let s = spawning(
        json!([trigger(
            "T1",
            json!({ "a": 1.0 }),
            json!([
                { "operator": "w", "values": [128, 64, 128.0] },
                { "operator": "m", "values": ["x"] }
            ])
        )]),
        1,
    );
    assert_eq!(child_ids(&s), ["a~w=64", "b~m=x"]);
    // A child of `selected` waits for the pick: no value is compared yet.
    let mut v = template();
    v["design"]["conditions"] = json!([
        { "id": "exact" }, { "id": "a", "params": { "w": 128 } }, { "id": "b", "params": { "w": 64 } }
    ]);
    v["design"]["selection"] =
        json!({ "metric": "ppl-ratio", "conditions": ["a", "b"], "rule": "best-mean" });
    v["design"]["confirmation"] = json!({ "conditions": ["selected"] });
    v["mutations"]["operators"] =
        json!([{ "name": "w", "type": "int", "range": [64, 512], "acts_on": "selected" }]);
    v["mutations"]["triggers"] = json!([trigger(
        "T1",
        json!({ "selected": 1.0 }),
        json!([{ "operator": "w", "values": [128, 64] }])
    )]);
    let s = Spec::from_value(&v).unwrap();
    assert_eq!(child_ids(&s), ["selected~w=128", "selected~w=64"]);
    // With a selection stage, the selection rows are the stage's.
    let rows = expand(&s, &hash(), &spawn_clusters()).unwrap();
    let selection: Vec<&str> = (rows.iter())
        .filter(|r| r.stage == "selection")
        .map(|r| &r.condition[..])
        .collect();
    assert_eq!(selection, ["exact", "a", "b"]);
}
