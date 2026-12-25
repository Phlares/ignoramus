mod common;

use assert_cmd::Command;
use ignorarium::cli::check::HomeRecords;
use ignorarium::home::Home;
use ignorarium::inputs;
use ignorarium::keys;
use ignorarium::rules::BoxRecords;
use ignorarium::stream::{self, LogName};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const TEMPLATE: &str = "../../templates/numeric-ablation.toml";

/// The binary with its own box home; the test process env stays untouched.
fn bin(home: &Path) -> Command {
    let mut c = Command::cargo_bin("ignorarium").unwrap();
    c.env("IGNORARIUM_HOME", home);
    c
}

fn stdout(a: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(a.get_output().stdout.clone()).unwrap()
}

fn stderr(a: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&a.get_output().stderr).into_owned()
}

/// The `check --json` output of `a`, checked against its schema.
fn json_out(a: &assert_cmd::assert::Assert) -> Value {
    let v = serde_json::from_str(&stdout(a)).unwrap();
    common::schema::valid("check", &v);
    v
}

/// A box home with `max_level = 1`, and a spec file made from the template.
fn setup(edit: impl Fn(String) -> String) -> (TempDir, PathBuf, PathBuf) {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("machine.toml"), "max_level = 1\n").unwrap();
    let spec = dir.path().join("spec.toml");
    let text = std::fs::read_to_string(TEMPLATE).unwrap();
    std::fs::write(&spec, edit(text)).unwrap();
    (dir, home, spec)
}

fn no_unit(t: String) -> String {
    t.replace("unit = \"ratio\"", "unit = \"\"")
}

/// Drops the power line so the default fills it.
fn no_power(t: String) -> String {
    t.replace("power = 0.8\n", "")
}

#[test]
fn guide_json_lists_every_step_with_its_output() {
    let steps = common::guide_steps();
    let ids: Vec<&str> = steps.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "brief", "template", "fill", "payload", "import", "check", "review", "register", "run",
            "status", "report", "stamp", "verify"
        ]
    );
    for s in &steps {
        for key in ["title", "does", "produces", "command"] {
            assert!(!s[key].as_str().unwrap().is_empty(), "{s}");
        }
    }
    let produces = |id: &str| {
        let s = steps.iter().find(|s| s["id"] == id).unwrap();
        s["produces"].as_str().unwrap().to_string()
    };
    assert!(produces("payload").contains("payload/run"));
    for part in ["payload", "store"] {
        assert!(produces("register").contains(part), "{part}");
    }
    let report = steps.iter().find(|s| s["id"] == "report").unwrap();
    assert!(
        report["does"]
            .as_str()
            .unwrap()
            .contains("waits until the study is finished")
    );
}

#[test]
fn guide_prints_steps_in_order() {
    let dir = TempDir::new().unwrap();
    let a = bin(dir.path()).arg("guide").assert().success();
    let out = stdout(&a);
    let at = |id: &str| {
        out.find(&format!(". {id}: "))
            .unwrap_or_else(|| panic!("{id}"))
    };
    assert!(at("brief") < at("template") && at("template") < at("report"));
    assert!(at("fill") < at("payload") && at("payload") < at("import"));
    assert!(at("import") < at("check"));
    assert!(out.contains("ignorarium check"));
}

#[test]
fn check_passes_the_template_and_prints_the_estimate() {
    let (_d, home, spec) = setup(no_power);
    let a = bin(&home).arg("check").arg(&spec).assert().code(0);
    let out = stdout(&a);
    for want in [
        "exact: 1 rows",
        "arm-a: 1 rows",
        "rows: 2",
        "cpu hours: 0.03",
        "wall hours: 0.03",
        "money: $0.00",
        "long job: no",
        "label: signal",
        "design.power = 0.8",
    ] {
        assert!(out.contains(want), "missing {want:?} in:\n{out}");
    }
    // The hash is over the author's file, not the defaulted value.
    let hash = ignorarium::spec::load(&spec).unwrap().hash;
    assert!(out.contains(&format!("spec: {hash}")), "{out}");
    let rules = ignorarium::identity::rules_sha256();
    assert!(out.contains(&format!("rules: {rules}")), "{out}");
}

#[test]
fn check_fails_bad_fixture_with_code_and_instruction() {
    let (_d, home, spec) = setup(no_unit);
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    let out = stdout(&a);
    assert!(out.contains("error[E-OUT-001]"), "{out}");
    assert!(out.contains("fix:"));
    assert!(out.contains("docs/rules/E-OUT-001.md"));
    assert!(!out.contains("label:"), "no estimate when the plan fails");
}

#[test]
fn check_json_is_machine_readable() {
    let (_d, home, spec) = setup(no_unit);
    let a = bin(&home)
        .arg("check")
        .arg(&spec)
        .arg("--json")
        .assert()
        .code(1);
    let v = json_out(&a);
    let d = &v["diagnostics"][0];
    assert_eq!(d["code"], "E-OUT-001");
    assert_eq!(d["path"], "outcomes[0].unit");
    assert!(!d["instruction"].as_str().unwrap().is_empty());
    assert!(v["estimate"].is_null());
    assert_eq!(v["hash"], ignorarium::spec::load(&spec).unwrap().hash);
    assert_eq!(v["rules_sha256"], ignorarium::identity::rules_sha256());
}

#[test]
fn check_json_passing_plan_has_estimate_and_defaults() {
    let (_d, home, spec) = setup(no_power);
    let a = bin(&home)
        .arg("check")
        .arg(&spec)
        .arg("--json")
        .assert()
        .code(0);
    let v = json_out(&a);
    let codes: Vec<&str> = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["W-LIC-001", "W-LIC-001", "W-HSH-001", "W-HSH-001"]);
    assert_eq!(v["estimate"]["rows"], 2);
    assert_eq!(v["estimate"]["label"], "signal");
    assert_eq!(v["estimate"]["long_job"], false);
    assert!(
        v["defaults"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["path"] == "design.power" && d["value"] == 0.8)
    );
}

/// `setup` with the planted-spawn template.
fn planted(edit: impl Fn(String) -> String) -> (TempDir, PathBuf, PathBuf) {
    let planted = std::fs::read_to_string("../../templates/planted-spawn.toml").unwrap();
    setup(move |_| edit(planted.clone()))
}

#[test]
fn check_lists_the_derivative_set_and_its_worst_case_cost() {
    let (_d, home, spec) = planted(|t| t);
    let out = check_out(&home, &spec, 0);
    // 1 selection unit and 1 confirmation unit run the reference and arm-a; each child runs
    // on the confirmation unit. 6 rows at 60 s in all.
    let listed = "derivative set:\n  arm-a~window_tokens=64: 1 rows, from T1\n  arm-a~window_tokens=512: 1 rows, from T1\n  worst case: 2 rows, cpu hours 0.03, wall hours 0.03, money $0.00\n";
    assert!(out.contains(listed), "{out}");
    assert!(out.contains("rows: 6\n"), "{out}");
    assert!(!out.contains("W-MUT-002"), "{out}");
    let v = check_json(&home, &spec, 0);
    assert_eq!(v["estimate"]["rows"], 6);
    let set = &v["derivative_set"];
    assert_eq!(set["rows"], 2);
    assert_eq!(
        set["children"][1],
        json!({
            "id": "arm-a~window_tokens=512", "parent": "arm-a", "operator": "window_tokens",
            "value": 512, "triggers": ["T1"], "rows": 1,
        })
    );
    for key in ["cpu_hours", "wall_hours", "money_usd"] {
        assert!(set[key].is_number(), "{set}");
    }
    // A plan without triggers lists none.
    let (_d, home, spec) = setup(|t| t);
    assert!(!check_out(&home, &spec, 0).contains("derivative set:"));
    assert!(check_json(&home, &spec, 0)["derivative_set"].is_null());
}

#[test]
fn review_lists_the_derivative_set_and_its_cost() {
    let (_d, home, spec) = planted(|t| t);
    let a = bin(&home).arg("review").arg(&spec).assert().code(0);
    let out = stdout(&a);
    let listed = "## Derivative set\n\n- arm-a~window_tokens=64: 1 rows, from T1\n- arm-a~window_tokens=512: 1 rows, from T1\n- worst case: 2 rows, cpu hours 0.03, wall hours 0.03, money $0.00\n";
    assert!(out.contains(listed), "{out}");
    let at = |h: &str| out.find(h).unwrap();
    assert!(at("## Conditions") < at("## Derivative set"), "{out}");
    assert!(at("## Derivative set") < at("## Estimate"), "{out}");
    // A plan without triggers has no such section.
    let (_d, home, spec) = setup(|t| t);
    let a = bin(&home).arg("review").arg(&spec).assert().code(0);
    assert!(!stdout(&a).contains("## Derivative set"));
}

#[test]
fn a_derivative_set_over_budget_warns() {
    // 4 rows without children are 0.067 cpu hours; the first child takes it to 0.083, the
    // second to 0.1, over the cap of 0.09.
    let tight = |t: String| t.replace("cpu_hours = 1.0", "cpu_hours = 0.09");
    let (_d, home, spec) = planted(tight);
    let v = check_json(&home, &spec, 0);
    let warned = with_code(&v, "W-MUT-002");
    assert_eq!(warned.len(), 1, "{v}");
    assert_eq!(warned[0]["severity"], "warning");
    assert_eq!(warned[0]["path"], "mutations.triggers");
    assert!(
        warned[0]["problem"]
            .as_str()
            .unwrap()
            .ends_with(" A run where every trigger fires skips arm-a~window_tokens=512."),
        "{}",
        warned[0]["problem"]
    );
    let out = check_out(&home, &spec, 0);
    assert!(out.contains("warning[W-MUT-002]"), "{out}");
    // Each cap binds: wall time too.
    let wall = |t: String| t.replace("wall_hours = 1.0", "wall_hours = 0.07");
    let (_d, home, spec) = planted(wall);
    let v = check_json(&home, &spec, 0);
    assert!(
        with_code(&v, "W-MUT-002")[0]["problem"]
            .as_str()
            .unwrap()
            .ends_with(" skips arm-a~window_tokens=64, arm-a~window_tokens=512."),
        "{v}"
    );
}

#[test]
fn check_uses_the_machine_level_from_the_box() {
    let (_d, home, spec) = setup(|t| t);
    std::fs::remove_file(home.join("machine.toml")).unwrap();
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stdout(&a).contains("error[E-ISO-001]"));
}

#[test]
fn check_io_and_usage_errors_exit_2() {
    let dir = TempDir::new().unwrap();
    bin(dir.path())
        .args(["check", "missing.toml"])
        .assert()
        .code(2);
    bin(dir.path()).arg("check").assert().code(2);
    bin(dir.path()).arg("nonsense").assert().code(2);
}

#[test]
fn check_refuses_a_spec_that_is_not_toml() {
    let (_d, home, spec) = setup(|_| "[study\n".into());
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stderr(&a).contains("TOML error at 1:"), "{}", stderr(&a));
}

#[test]
fn review_has_all_sections_and_the_hash() {
    let (_d, home, spec) = setup(|t| t);
    let a = bin(&home).arg("review").arg(&spec).assert().code(0);
    let out = stdout(&a);
    let mut at = 0;
    for h in [
        "## Plan",
        "## Conditions",
        "## Estimate",
        "## Claim label",
        "## Defaults",
        "## Warnings",
        "## Inputs and licences",
    ] {
        let i = out[at..]
            .find(h)
            .unwrap_or_else(|| panic!("{h} in order:\n{out}"));
        at += i + h.len();
    }
    let hash = ignorarium::spec::load(&spec).unwrap().hash;
    assert!(out.contains(&format!("Spec hash: {hash}")));
    assert!(out.contains("- exact: 1 rows"));
    assert!(out.contains("data/example.txt"));
}

#[test]
fn review_lists_each_claim_with_its_strata_and_statistic() {
    let second = "[[question.hypotheses]]
id = \"P1\"
statement = \"The spread per text.\"
rival = \"none\"
outcome = \"ppl-ratio\"
contrast = { arm-a = 1.0, exact = 0.5 }

[[outcomes]]";
    let (_d, home, spec) = setup(|t| {
        common::with_claim(t)
            .replacen("statement = \"\"", "statement = \"The arm lowers it.\"", 1)
            .replacen("rival = \"\"", "rival = \"Chance.\"", 1)
            .replace("strata = []", "strata = [\"fiction\"]")
            .replacen("\n[[outcomes]]", &format!("\n{second}"), 1)
    });
    // P1's contrast names the reference: review still prints the plan as written.
    let a = bin(&home).arg("review").arg(&spec).assert().code(1);
    let out = stdout(&a);
    let lines = [
        "- H1: The arm lowers it. (rival: Chance.); outcome: ppl-ratio; contrast: arm-a 1.0; \
         strata: fiction; claim: below 0.0; statistic: quantile 0.5; alpha share: 1.0\n",
        "- P1: The spread per text. (rival: none); outcome: ppl-ratio; contrast: arm-a 1.0, \
         exact 0.5; strata: pooled; claim: none (descriptive)\n",
    ];
    let hypotheses = &out[out.find("Hypotheses:").expect(&out)..out.find("Outcomes:").unwrap()];
    assert_eq!(
        hypotheses,
        format!("Hypotheses:\n\n{}{}\n", lines[0], lines[1])
    );
    assert!(
        out.contains("E-HYP-001 at `question.hypotheses[1].contrast.exact`"),
        "{out}"
    );
}

#[test]
fn review_of_a_failing_plan_lists_the_errors() {
    let (_d, home, spec) = setup(no_unit);
    let a = bin(&home).arg("review").arg(&spec).assert().code(1);
    let out = stdout(&a);
    let warnings = &out[out.find("## Warnings").unwrap()..];
    let (errors, rest) = warnings.split_once("### Warnings").expect(&out);
    assert!(errors.contains("### Errors"), "{out}");
    assert!(errors.contains("E-OUT-001") && !errors.contains("W-HSH-001"));
    assert!(rest.contains("W-HSH-001") && !rest.contains("E-OUT-001"));
    assert!(out.contains("## Estimate"));
    assert!(out.contains("not available"));
}

#[test]
fn new_copies_a_template_with_the_given_id() {
    let dir = TempDir::new().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let home = dir.path().join("home");
    bin(&home)
        .current_dir(&work)
        .args(["new", "--template", "numeric-ablation", "--id", "my-run-2"])
        .assert()
        .code(0);
    let path = work.join("studies/my-run-2/spec.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("id = \"my-run-2\"                 # ASCII kebab-case"));
    assert_eq!(text.matches("my-study").count(), 0);
    // The folder now exists: a second call refuses and leaves the file alone.
    bin(&home)
        .current_dir(&work)
        .args(["new", "--template", "numeric-ablation", "--id", "my-run-2"])
        .assert()
        .code(1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn new_rejects_unknown_template_and_bad_id() {
    let dir = TempDir::new().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let home = dir.path().join("home");
    let a = bin(&home)
        .current_dir(&work)
        .args(["new", "--template", "nope", "--id", "a"])
        .assert()
        .code(2);
    let err = stderr(&a);
    assert!(err.contains("numeric-ablation") && err.contains("planted-spawn"));
    for bad in ["My Study", "../x", "a--b", "é"] {
        bin(&home)
            .current_dir(&work)
            .args(["new", "--template", "numeric-ablation", "--id", bad])
            .assert()
            .code(2);
    }
    assert!(!work.join("studies").exists());
}

#[test]
fn each_verb_emits_a_start_and_an_end_event() {
    let (_d, home, spec) = setup(|t| t);
    bin(&home).arg("check").arg(&spec).assert().code(0);
    let lines = all_events(&home);
    assert_eq!(lines.len(), 2);
    let (start, end) = (&lines[0], &lines[1]);
    assert_eq!(start["name"], "call.start");
    assert_eq!(start["attrs"]["verb"], "check");
    assert!(start["attrs"]["pid"].as_u64().unwrap() > 0);
    assert_eq!(start["attrs"]["stdin_tty"], false);
    assert!(start["attrs"].get("parent").is_some());
    assert!(start["attrs"].get("study").is_none());
    assert_eq!(end["name"], "check");
    assert_eq!(end["attrs"]["exit"], 0);
    let hash = ignorarium::spec::load(&spec).unwrap().hash;
    assert_eq!(end["attrs"]["spec_hash"], hash.as_str());
    assert_eq!(end["trace_id"].as_str().unwrap().len(), 32);
    assert_eq!(start["trace_id"], end["trace_id"]);
    assert_eq!(start["span_id"].as_str().unwrap().len(), 16);
    assert_eq!(start["span_id"], end["span_id"]);
    assert!(end["attrs"]["duration_ms"].is_u64());
    assert!(end["attrs"]["peak_rss_kib"].as_u64().unwrap() > 0);
}

#[test]
fn a_box_home_that_cannot_open_warns_once_per_call() {
    let (dir, _, spec) = setup(|t| t);
    let file = dir.path().join("not-a-folder");
    std::fs::write(&file, "").unwrap();
    let a = bin(&file).arg("check").arg(&spec).assert();
    let err = stderr(&a);
    assert_eq!(
        err.matches("warning: cannot write the event log").count(),
        1,
        "{err}"
    );
}

#[test]
fn a_start_event_names_the_study_a_verb_takes() {
    let dir = TempDir::new().unwrap();
    bin(dir.path()).args(["status", "nope"]).assert().code(1);
    let lines = all_events(dir.path());
    assert_eq!(lines[0]["attrs"]["verb"], "status");
    assert_eq!(lines[0]["attrs"]["study"], "nope");
}

#[test]
fn verify_names_its_study_only_when_given_one() {
    let dir = TempDir::new().unwrap();
    let _ = bin(dir.path()).args(["verify", "--study", "s-1"]).assert();
    let _ = bin(dir.path()).arg("verify").assert();
    let lines = all_events(dir.path());
    let starts: Vec<_> = lines.iter().filter(|e| e["name"] == "call.start").collect();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0]["attrs"]["verb"], "verify");
    assert_eq!(starts[0]["attrs"]["study"], "s-1");
    assert_eq!(starts[1]["attrs"]["verb"], "verify");
    assert!(starts[1]["attrs"].get("study").is_none());
}

#[test]
fn the_start_event_names_the_parent_and_the_end_event_the_memory() {
    let (_d, home, spec) = setup(|t| t);
    bin(&home).arg("check").arg(&spec).assert().code(0);
    let lines = all_events(&home);
    // The test binary spawned the box; the kernel keeps 15 bytes of a name.
    let comm = std::fs::read_to_string("/proc/self/comm").unwrap();
    assert_eq!(lines[0]["attrs"]["parent"], comm.trim_end_matches('\n'));
    // A Rust binary holds well over 1 MiB resident.
    assert!(lines[1]["attrs"]["peak_rss_kib"].as_u64().unwrap() > 1024);
}

#[test]
fn a_failed_event_write_warns_and_keeps_the_exit_code() {
    let (dir, _, spec) = setup(|t| t);
    let home = dir.path().join("evhome");
    std::fs::create_dir_all(home.join("events.jsonl")).unwrap();
    let ok = bin(&dir.path().join("okhome"))
        .arg("check")
        .arg(&spec)
        .assert();
    let want = ok.get_output().status.code().unwrap();
    let a = bin(&home).arg("check").arg(&spec).assert().code(want);
    let err = stderr(&a);
    assert!(err.contains("warning: cannot write the event log"), "{err}");
}

#[test]
fn a_parse_error_and_selftest_leave_no_event() {
    let dir = TempDir::new().unwrap();
    bin(dir.path()).arg("no-such-verb").assert().code(2);
    assert!(!dir.path().join("events.jsonl").exists());
    let _ = bin(dir.path()).args(["dev", "selftest"]).assert();
    assert!(!dir.path().join("events.jsonl").exists());
}

#[test]
fn an_unreadable_plan_log_surfaces_as_a_diagnostic() {
    let (dir, home, _) = setup(|t| t);
    let study = dir.path().join("study");
    std::fs::create_dir_all(study.join("data")).unwrap();
    std::fs::write(study.join("data/example.txt"), "hello").unwrap();
    // A torn last line: the log cannot be read.
    std::fs::create_dir_all(home.join("planlog")).unwrap();
    std::fs::write(home.join("planlog/leaves.jsonl"), "{").unwrap();
    let sha = ignorarium::canon::sha256_hex(b"hello");
    let text = std::fs::read_to_string(TEMPLATE)
        .unwrap()
        .replace("mode = \"exploratory\"", "mode = \"confirmatory\"")
        .replace("label = \"signal\"", "label = \"confirmed\"")
        .replace("sha256 = \"\"", &format!("sha256 = \"{sha}\""))
        .replace("role = \"calibration\"", "role = \"confirmation\"");
    std::fs::write(study.join("spec.toml"), text).unwrap();
    let a = bin(&home)
        .arg("check")
        .arg(study.join("spec.toml"))
        .assert()
        .code(1);
    let out = stdout(&a);
    assert!(out.contains("E-CNF-005"), "{out}");
    assert!(out.contains("cannot be read"), "{out}");
}

#[cfg(unix)]
#[test]
fn an_empty_home_variable_falls_back_to_the_user_home() {
    let (dir, _, spec) = setup(|t| t);
    let user = dir.path().join("user");
    std::fs::create_dir(&user).unwrap();
    Command::cargo_bin("ignorarium")
        .unwrap()
        .env("IGNORARIUM_HOME", "")
        .env("HOME", &user)
        .arg("check")
        .arg(&spec)
        .output()
        .unwrap();
    assert!(user.join(".ignorarium").is_dir());
}

#[test]
fn new_reports_a_folder_it_cannot_create_apart_from_one_that_exists() {
    let dir = TempDir::new().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    // 300 characters pass the id rule but exceed a file name limit.
    let a = bin(&dir.path().join("home"))
        .current_dir(&work)
        .args([
            "new",
            "--template",
            "numeric-ablation",
            "--id",
            &"a".repeat(300),
        ])
        .assert()
        .code(2);
    let err = stderr(&a);
    assert!(err.contains("cannot create the study folder"), "{err}");
    assert!(!err.contains("already exists"), "{err}");
}

fn token() -> String {
    format!("AKIA{}", "ABCDEFGHIJKLMNOP")
}

#[test]
fn review_withholds_a_flagged_value() {
    let t = token();
    let (_d, home, spec) =
        setup(|s| s.replace("population = \"\"", &format!("population = \"key {t}\"")));
    let a = bin(&home).arg("review").arg(&spec).assert().code(1);
    let out = stdout(&a);
    assert!(!out.contains(&t), "{out}");
    assert!(out.contains("Population: (withheld: E-SEC-001)"), "{out}");
}

#[test]
fn an_unknown_key_that_looks_like_a_token_is_never_printed() {
    let t = token();
    let (_d, home, spec) = setup(|s| {
        s.replace(
            "test_log = false",
            &format!("test_log = false\n\"{t}\" = 1"),
        )
    });
    for args in [vec!["check"], vec!["check", "--json"], vec!["review"]] {
        let mut c = bin(&home);
        c.args(&args).arg(&spec);
        let a = c.assert().code(1);
        let out = stdout(&a);
        assert!(!out.contains(&t), "{args:?}: {out}");
        assert!(!stderr(&a).contains(&t));
        assert!(out.contains("study.<key>"), "{args:?}: {out}");
    }
}

#[test]
fn new_changes_only_the_study_id_and_the_result_checks() {
    for name in ["numeric-ablation", "planted-spawn"] {
        let dir = TempDir::new().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("machine.toml"), "max_level = 1\n").unwrap();
        bin(&home)
            .current_dir(&work)
            .args(["new", "--template", name, "--id", "zz-1"])
            .assert()
            .code(0);
        let spec = work.join("studies/zz-1/spec.toml");
        let made = std::fs::read_to_string(&spec).unwrap();
        let orig = std::fs::read_to_string(format!("../../templates/{name}.toml")).unwrap();
        let diff: Vec<(&str, &str)> = orig
            .lines()
            .zip(made.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(orig.lines().count(), made.lines().count());
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(diff[0].1.starts_with("id = \"zz-1\""));
        assert!(made.contains("id = \"H1\"") && made.contains("id = \"exact\""));
        bin(&home).arg("check").arg(&spec).assert().code(0);
    }
}

#[test]
fn check_resolves_inputs_from_a_bare_filename() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("machine.toml"), "max_level = 1\n").unwrap();
    std::fs::create_dir(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/example.txt"), "hello").unwrap();
    let text = std::fs::read_to_string(TEMPLATE).unwrap();
    let write = |sha: &str| {
        std::fs::write(
            dir.path().join("spec.toml"),
            text.replacen("sha256 = \"\"", &format!("sha256 = \"{sha}\""), 1),
        )
        .unwrap();
    };
    write(&ignorarium::canon::sha256_hex(b"hello"));
    let a = bin(&home)
        .current_dir(dir.path())
        .args(["check", "spec.toml"])
        .assert()
        .code(0);
    assert!(!stdout(&a).contains("E-HSH-001"));
    // A wrong pin fails with the same call: the file was found and hashed.
    write(&"0".repeat(64));
    let a = bin(&home)
        .current_dir(dir.path())
        .args(["check", "spec.toml"])
        .assert()
        .code(1);
    assert!(stdout(&a).contains("E-HSH-001"));
}

/// A study root with `ignorarium.toml`, the input at `root/data/example.txt`, and a
/// spec in `root/spec/` made from the template.
fn rooted(edit: impl Fn(String) -> String) -> (TempDir, PathBuf, PathBuf) {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(
        home.join("machine.toml"),
        "max_level = 1
",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir_all(root.join("spec")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(root.join("ignorarium.toml"), "").unwrap();
    std::fs::write(root.join("data/example.txt"), "hello").unwrap();
    let text = std::fs::read_to_string(TEMPLATE).unwrap();
    let spec = root.join("spec/s.toml");
    std::fs::write(&spec, edit(text)).unwrap();
    (dir, home, spec)
}

/// The first input pinned to the bytes `hello`.
fn pinned(t: String) -> String {
    t.replacen(
        "sha256 = \"\"",
        &format!("sha256 = \"{}\"", ignorarium::canon::sha256_hex(b"hello")),
        1,
    )
}

#[test]
fn a_spec_in_spec_reads_inputs_from_the_root() {
    let (_d, home, spec) = rooted(pinned);
    let a = bin(&home).arg("check").arg(&spec).assert().code(0);
    assert!(!stdout(&a).contains("E-HSH-001"));
    // A wrong pin fails with the same call: the file was found and hashed.
    std::fs::write(
        &spec,
        pinned(std::fs::read_to_string(TEMPLATE).unwrap())
            .replace(&ignorarium::canon::sha256_hex(b"hello"), &"0".repeat(64)),
    )
    .unwrap();
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stdout(&a).contains("E-HSH-001"));
}

#[test]
fn follow_on_specs_resolve_from_the_root() {
    let follow = |t: String| {
        t.replace(
            "follow_on = []",
            "follow_on = [{ when = \"done\", spec = \"spec/next.toml\" }]",
        )
    };
    let (_d, home, spec) = rooted(follow);
    let root = spec.parent().unwrap().parent().unwrap();
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stdout(&a).contains("E-END-002"), "{}", stdout(&a));
    std::fs::write(
        root.join("spec/next.toml"),
        "x = 1
",
    )
    .unwrap();
    let a = bin(&home).arg("check").arg(&spec).assert().code(0);
    assert!(!stdout(&a).contains("E-END-002"));
}

/// A temp folder that holds `.git`, so the root search stops inside it and a stray
/// marker in `/tmp` or above cannot reach the test.
fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

fn mark(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("ignorarium.toml"), "").unwrap();
}

#[test]
fn no_marker_keeps_the_spec_folder() {
    let dir = repo();
    let spec = dir.path().join("a/b/s.toml");
    assert_eq!(inputs::study_root(&spec), dir.path().join("a/b"));
}

#[test]
fn a_relative_spec_without_a_marker_roots_at_the_current_folder() {
    let dir = repo();
    std::fs::write(dir.path().join("s.toml"), "").unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let a = bin(&home)
        .current_dir(dir.path())
        .args(["review", "s.toml"])
        .assert();
    assert!(
        stdout(&a).contains(
            "Study root: .
"
        ),
        "{}",
        stdout(&a)
    );
}

#[test]
fn the_nearest_marker_above_the_spec_wins() {
    let dir = repo();
    let inner = dir.path().join("outer/inner");
    std::fs::create_dir_all(inner.join("deep")).unwrap();
    mark(&dir.path().join("outer"));
    let spec = inner.join("deep/s.toml");
    assert_eq!(inputs::study_root(&spec), dir.path().join("outer"));
    mark(&inner);
    assert_eq!(inputs::study_root(&spec), inner);
    mark(&inner.join("deep"));
    assert_eq!(inputs::study_root(&spec), inner.join("deep"));
}

#[test]
fn a_marker_that_is_a_folder_or_a_link_is_not_a_marker() {
    let dir = repo();
    let folder = dir.path().join("f");
    std::fs::create_dir_all(folder.join("spec/ignorarium.toml")).unwrap();
    assert_eq!(
        inputs::study_root(&folder.join("spec/s.toml")),
        folder.join("spec")
    );
    #[cfg(unix)]
    {
        let linked = dir.path().join("l");
        std::fs::create_dir_all(linked.join("spec")).unwrap();
        std::fs::write(linked.join("real.toml"), "").unwrap();
        std::os::unix::fs::symlink(linked.join("real.toml"), linked.join("ignorarium.toml"))
            .unwrap();
        assert_eq!(
            inputs::study_root(&linked.join("spec/s.toml")),
            linked.join("spec")
        );
    }
}

#[test]
fn the_search_stops_at_the_repo_root_but_checks_it() {
    let dir = TempDir::new().unwrap();
    mark(dir.path());
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("sub/spec")).unwrap();
    let spec = repo.join("sub/spec/s.toml");
    // The marker above the repo is out of reach.
    assert_eq!(inputs::study_root(&spec), repo.join("sub/spec"));
    // A marker in the repo root itself counts.
    mark(&repo);
    assert_eq!(inputs::study_root(&spec), repo);
}

#[test]
fn the_search_never_uses_a_marker_in_the_home_folder() {
    let dir = repo();
    let home = dir.path().join("home");
    mark(&home);
    let spec = home.join("study/s.toml");
    assert_eq!(
        inputs::study_root_in(&spec, Some(&home)),
        home.join("study")
    );
    assert_eq!(inputs::study_root_in(&spec, None), home);
}

#[test]
fn dotdot_in_the_spec_argument_is_folded_before_the_walk() {
    let dir = repo();
    mark(&dir.path().join("a"));
    std::fs::create_dir_all(dir.path().join("b")).unwrap();
    let spec = dir.path().join("a/../b/s.toml");
    assert_eq!(inputs::study_root(&spec), dir.path().join("b"));
}

#[test]
fn review_shows_the_root_relative_to_the_current_folder_when_inside_it() {
    let (d, home, spec) = rooted(|t| t);
    let root = spec.parent().unwrap().parent().unwrap();
    let a = bin(&home).arg("review").arg(&spec).assert();
    assert!(stdout(&a).contains(&format!(
        "Study root: {}
",
        root.display()
    )));
    let a = bin(&home)
        .current_dir(d.path())
        .args(["review", "root/spec/s.toml"])
        .assert();
    assert!(
        stdout(&a).contains(
            "Study root: root
"
        ),
        "{}",
        stdout(&a)
    );
}

#[test]
fn dotdot_is_still_refused_under_a_root() {
    let (_d, home, spec) = rooted(|t| t.replace("data/example.txt", "../x"));
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stdout(&a).contains("E-PTH-001"), "{}", stdout(&a));
}

#[test]
fn check_json_reports_a_load_failure_as_one_object() {
    let (_d, home, spec) = setup(|_| "[study\n".into());
    let a = bin(&home)
        .arg("check")
        .arg(&spec)
        .arg("--json")
        .assert()
        .code(1);
    let v = json_out(&a);
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 0);
    assert!(v["error"].as_str().unwrap().contains("TOML error at 1:"));
    assert!(v["hash"].is_null());
    assert!(v.get("estimate").is_none());
    let a = bin(&home)
        .args(["check", "--json", "missing.toml"])
        .assert()
        .code(2);
    assert!(
        json_out(&a)["error"]
            .as_str()
            .unwrap()
            .contains("missing.toml")
    );
}

#[test]
fn guide_wording_is_public() {
    let dir = TempDir::new().unwrap();
    let a = bin(dir.path()).arg("guide").assert().success();
    let out = stdout(&a);
    assert!(
        !regex::Regex::new(r"Plan \d").unwrap().is_match(&out),
        "{out}"
    );
    assert!(!out.contains("not available yet"), "{out}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_stdout_write_error_other_than_a_closed_pipe_exits_2() {
    let dir = TempDir::new().unwrap();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_ignorarium"))
        .env("IGNORARIUM_HOME", dir.path())
        .arg("guide")
        .stdout(full)
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert_eq!(st.code(), Some(2));
}

/// A hung-up terminal fails every write, as `/dev/full` does here.
#[cfg(target_os = "linux")]
#[test]
fn an_error_that_cannot_reach_stderr_keeps_its_exit_code_and_its_event() {
    let dir = TempDir::new().unwrap();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_ignorarium"))
        .env("IGNORARIUM_HOME", dir.path())
        .args(["status", "nope"])
        .stdout(std::process::Stdio::null())
        .stderr(full)
        .status()
        .unwrap();
    assert_eq!(st.code(), Some(1));
    let ev = events(dir.path());
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["name"], "status");
    assert_eq!(ev[0]["attrs"]["exit"], 1);
}

fn all_events(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(home.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The end events: one per call, after its `call.start`.
fn events(home: &Path) -> Vec<Value> {
    let mut ev = all_events(home);
    ev.retain(|e| e["name"] != "call.start");
    ev
}

#[test]
fn register_refuses_without_a_terminal() {
    let (_d, home, spec) = setup(|t| t);
    let a = bin(&home)
        .arg("register")
        .arg(&spec)
        .write_stdin("00000000\n")
        .assert()
        .code(1);
    let err = stderr(&a);
    assert!(err.contains("E-REG-001"), "{err}");
    assert!(err.contains("docs/rules/E-REG-001.md"), "{err}");
    assert!(!home.join("studies/my-study").exists());
    let ev = events(&home);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["name"], "register");
    assert_eq!(ev[0]["attrs"]["exit"], 1);
}

/// A confirmatory spec in `dir` whose selection input is `data.txt`.
fn reuse_spec(dir: &Path, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/example.txt"), bytes).unwrap();
    let text = std::fs::read_to_string(TEMPLATE)
        .unwrap()
        .replace("mode = \"exploratory\"", "mode = \"confirmatory\"")
        .replace("label = \"signal\"", "label = \"confirmed\"")
        .replace(
            "sha256 = \"\"",
            &format!("sha256 = \"{}\"", ignorarium::canon::sha256_hex(bytes)),
        )
        .replace("role = \"calibration\"", "role = \"confirmation\"");
    let spec = dir.join("spec.toml");
    std::fs::write(&spec, text).unwrap();
    spec
}

#[test]
fn import_history_then_confirmatory_reuse_fails_check() {
    let (d, home, _) = setup(|t| t);
    let old = d.path().join("old.txt");
    std::fs::write(&old, "Some  Earlier TEXT").unwrap();
    let a = bin(&home)
        .args(["import-history", "--phase", "pilot"])
        .arg(&old)
        .assert()
        .code(0);
    assert_eq!(stdout(&a), "leaf 0\n");
    // Same bytes, and the same text with other case and spacing.
    for bytes in [&b"Some  Earlier TEXT"[..], b"some earlier\ntext"] {
        let spec = reuse_spec(&d.path().join("study"), bytes);
        let a = bin(&home).arg("check").arg(&spec).assert().code(1);
        let out = stdout(&a);
        assert!(out.contains("error[E-CNF-005]"), "{out}");
        assert!(out.contains("leaf 0 (legacy)"), "{out}");
    }
    let ev = events(&home);
    assert_eq!(ev[0]["name"], "import-history");
    assert_eq!(ev[0]["attrs"]["exit"], 0);
    assert_eq!(ev[0]["attrs"]["leaf"], 0);
}

fn leaf_lines(home: &Path, log: &str) -> Vec<Value> {
    std::fs::read_to_string(home.join(log).join("leaves.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn import_history_records_one_leaf_with_every_files_hashes() {
    let (d, home, _) = setup(|t| t);
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.bin"));
    std::fs::write(&a, "Hello  World").unwrap();
    std::fs::write(&b, [0xff, 0xfe, 0x00]).unwrap();
    bin(&home)
        .args(["import-history", "--phase", "pilot"])
        .args([&a, &b])
        .assert()
        .code(0);
    let leaves = leaf_lines(&home, "planlog");
    assert_eq!(leaves.len(), 1);
    let l = &leaves[0];
    assert_eq!(l["kind"], "legacy");
    assert_eq!(l["label"], "pilot");
    assert!(l["commitment"].is_null() && l["family"].is_null() && l["mode"].is_null());
    let sha = ignorarium::canon::sha256_hex;
    assert_eq!(
        l["data_hashes"],
        serde_json::json!([
            [sha(b"Hello  World"), sha(b"hello world")],
            [sha(&[0xff, 0xfe, 0x00]), ""]
        ])
    );
    // A second call adds a second leaf.
    let a2 = bin(&home)
        .args(["import-history", "--phase", "later"])
        .arg(&a)
        .assert()
        .code(0);
    assert_eq!(stdout(&a2), "leaf 1\n");
}

#[test]
fn import_history_refuses_a_bad_file_before_appending() {
    let (d, home, _) = setup(|t| t);
    let good = d.path().join("good.txt");
    std::fs::write(&good, "x").unwrap();
    for bad in [d.path().join("missing.txt"), d.path().to_path_buf()] {
        let a = bin(&home)
            .args(["import-history", "--phase", "p"])
            .arg(&good)
            .arg(&bad)
            .assert()
            .code(2);
        assert!(stderr(&a).contains(&bad.display().to_string()));
    }
    assert!(leaf_lines(&home, "planlog").is_empty());
}

#[test]
fn import_history_refuses_a_phase_in_the_form_of_a_studys_own_label() {
    let (d, home, _) = setup(|t| t);
    let file = d.path().join("rows.csv");
    std::fs::write(&file, "x").unwrap();
    let a = bin(&home)
        .args(["import-history", "--phase", "study:pilot"])
        .arg(&file)
        .assert()
        .code(2);
    assert!(stderr(&a).contains("study:"), "{}", stderr(&a));
    assert!(leaf_lines(&home, "planlog").is_empty());
    // A colon elsewhere is a plain phase name.
    bin(&home)
        .args(["import-history", "--phase", "pilot:study:1"])
        .arg(&file)
        .assert()
        .code(0);
    let help = bin(&home)
        .args(["import-history", "--help"])
        .assert()
        .success();
    assert!(stdout(&help).contains("Must not start with `study:`"));
}

/// Give the study root of `spec` a payload folder, as `register` needs.
fn give_payload(spec: &Path) {
    let dir = spec.parent().unwrap().join("payload");
    std::fs::create_dir_all(&dir).unwrap();
    common::write_exec(&dir.join("run"), common::PAYLOAD);
}

/// Register the template through the library, then return the box. The box's payload copy
/// is made writable again, so the temp folder can be removed.
fn registered() -> (TempDir, PathBuf, PathBuf) {
    let (d, home, spec) = setup(|t| t);
    give_payload(&spec);
    let h = ignorarium::home::Home::open_at(&home).unwrap();
    let typed = format!("{}\n", &ignorarium::spec::load(&spec).unwrap().hash[7..15]);
    let mut out = Vec::new();
    ignorarium::cli::register::run(
        &spec,
        &h,
        &mut std::io::Cursor::new(typed.into_bytes()),
        &mut out,
        true,
    )
    .unwrap();
    common::unseal(&home);
    (d, home, spec)
}

#[test]
fn verify_passes_after_a_register_and_counts_leaves() {
    let (_d, home, _) = registered();
    let a = bin(&home)
        .args(["verify", "--study", "my-study"])
        .assert()
        .code(0);
    let out = stdout(&a);
    assert!(out.contains("planlog: 1 signed, 1 leaves"), "{out}");
    assert!(out.contains("testlog: 0 signed, 0 leaves"), "{out}");
    assert!(out.contains("study my-study: 1 records"), "{out}");
    assert!(!out.contains("warning"), "{out}");
    let ev = events(&home);
    assert_eq!(ev.last().unwrap()["name"], "verify");
    assert_eq!(ev.last().unwrap()["attrs"]["exit"], 0);
}

#[test]
fn verify_warns_about_unsigned_leaves() {
    let (_d, home, _) = registered();
    let p = home.join("planlog/leaves.jsonl");
    let mut text = std::fs::read_to_string(&p).unwrap();
    let again = text.clone();
    text.push_str(&again);
    std::fs::write(&p, text).unwrap();
    let a = bin(&home).arg("verify").assert().code(0);
    let out = stdout(&a);
    assert!(out.contains("planlog: 1 signed, 2 leaves"), "{out}");
    assert!(
        out.contains("warning: planlog has 1 unsigned leaves"),
        "{out}"
    );
}

#[test]
fn verify_fails_on_a_tampered_leaf_naming_the_log() {
    let (_d, home, _) = registered();
    let p = home.join("planlog/leaves.jsonl");
    let text = std::fs::read_to_string(&p).unwrap();
    assert!(text.contains("signal"));
    std::fs::write(&p, text.replace("signal", "signaL")).unwrap();
    let a = bin(&home).arg("verify").assert().code(1);
    assert!(stderr(&a).contains("planlog"), "{}", stderr(&a));
}

#[test]
fn verify_study_fails_on_a_tampered_record() {
    let (_d, home, _) = registered();
    bin(&home).arg("verify").assert().code(0);
    let p = home.join("studies/my-study/records.jsonl");
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, text.replace("register", "regista")).unwrap();
    // Without --study the record chain is not read.
    bin(&home).arg("verify").assert().code(0);
    let a = bin(&home)
        .args(["verify", "--study", "my-study"])
        .assert()
        .code(2);
    assert!(stderr(&a).contains("my-study"), "{}", stderr(&a));
}

#[test]
fn verify_study_fails_on_a_folder_with_no_register_record() {
    let (_d, home, _) = registered();
    let rp = home.join("studies/my-study/records.jsonl");
    std::fs::write(&rp, b"").unwrap();
    let a = bin(&home)
        .args(["verify", "--study", "my-study"])
        .assert()
        .code(1);
    assert!(stderr(&a).contains("no register record"), "{}", stderr(&a));
    // A folder with no records file at all is the same.
    std::fs::remove_file(&rp).unwrap();
    bin(&home)
        .args(["verify", "--study", "my-study"])
        .assert()
        .code(1);
}

#[test]
fn verify_study_needs_a_known_id() {
    let (_d, home, _) = registered();
    for id in ["nope", "../x", ".."] {
        bin(&home).args(["verify", "--study", id]).assert().code(1);
    }
}

#[test]
fn review_never_prints_an_unsafe_key_or_a_flagged_array_value() {
    let (k, v, c) = (
        token(),
        format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"),
        token().replace("AKIA", "AKIB"),
    );
    let (_d, home, spec) = setup(|s| {
        s.replace(
            "test_log = false",
            &format!(
                "test_log = false
\"UP_{k}\" = \"{v}\""
            ),
        )
        .replace("creators = []", &format!("creators = [\"owner {c}\"]"))
    });
    let a = bin(&home).arg("review").arg(&spec).assert().code(1);
    let out = stdout(&a);
    for secret in [&k, &v, &c] {
        assert!(!out.contains(secret.as_str()), "{out}");
    }
}

#[test]
fn register_checks_for_a_terminal_before_opening_the_home() {
    let d = TempDir::new().unwrap();
    let not_a_dir = d.path().join("file");
    std::fs::write(&not_a_dir, "x").unwrap();
    let a = bin(&not_a_dir)
        .arg("register")
        .arg(d.path().join("spec.toml"))
        .write_stdin("")
        .assert()
        .code(1);
    assert!(stderr(&a).contains("E-REG-001"), "{}", stderr(&a));
}

#[cfg(unix)]
#[test]
fn import_history_refuses_a_symlink() {
    let (d, home, _) = setup(|t| t);
    let real = d.path().join("real.txt");
    std::fs::write(&real, "x").unwrap();
    let link = d.path().join("link.txt");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    bin(&home)
        .args(["import-history", "--phase", "p"])
        .arg(&link)
        .assert()
        .code(2);
    assert!(leaf_lines(&home, "planlog").is_empty());
}

#[test]
fn verify_never_creates_a_box_key() {
    let (_d, home, _) = setup(|t| t);
    let a = bin(&home).arg("verify").assert().code(0);
    assert!(stdout(&a).contains("nothing to verify"), "{}", stdout(&a));
    assert!(!home.join("keys/box.ed25519").exists());
    // With log entries and no key, verify fails and still makes no key.
    let (_d2, home2, _) = registered();
    std::fs::remove_file(home2.join("keys/box.ed25519")).unwrap();
    let a = bin(&home2).arg("verify").assert().code(1);
    assert!(stderr(&a).contains("no box key"), "{}", stderr(&a));
    assert!(!home2.join("keys/box.ed25519").exists());
}

#[test]
fn verify_reports_every_failure_even_for_an_unknown_study() {
    let (_d, home, _) = registered();
    let p = home.join("planlog/leaves.jsonl");
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, text.replace("signal", "signaL")).unwrap();
    let a = bin(&home)
        .args(["verify", "--study", "nope"])
        .assert()
        .code(1);
    let err = stderr(&a);
    assert!(err.contains("planlog") && err.contains("nope"), "{err}");
}

#[test]
fn verify_names_a_broken_study_log_beside_another_failure() {
    let (_d, home, _) = registered();
    for (log, from, to) in [
        ("planlog/leaves.jsonl", "signal", "signaL"),
        ("studies/my-study/records.jsonl", "register", "regista"),
    ] {
        let p = home.join(log);
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, text.replace(from, to)).unwrap();
    }
    let a = bin(&home)
        .args(["verify", "--study", "my-study"])
        .assert()
        .code(2);
    let err = stderr(&a);
    assert!(
        err.contains("planlog: ") && err.contains("study my-study: record 0"),
        "{err}"
    );
}

#[test]
fn check_finds_a_secret_in_a_comment_and_never_echoes_it() {
    let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let edit = |t: String| {
        let t = t.replacen(
            "cpu_hours = 1.0",
            &format!("cpu_hours = 1.0  # see {token}"),
            1,
        );
        format!(
            "{t}
# old = \"{token}\"
"
        )
    };
    let (_d, home, spec) = setup(edit);
    let text = std::fs::read_to_string(&spec).unwrap();
    let line = |needle: &str| 1 + text.lines().position(|l| l.contains(needle)).unwrap();
    let a = bin(&home)
        .arg("check")
        .arg(&spec)
        .arg("--json")
        .assert()
        .code(1);
    assert!(!stdout(&a).contains(&token));
    let got: Vec<_> = json_out(&a)["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "E-SEC-001")
        .map(|d| {
            (
                d["code"].as_str().unwrap().to_string(),
                d["path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "E-SEC-001".to_string(),
                format!("line {}", line("cpu_hours"))
            ),
            ("E-SEC-001".to_string(), format!("line {}", line("old ="))),
        ]
    );
}

#[test]
fn content_faults_that_break_the_model_exit_1_with_a_code() {
    type Case = (fn(String) -> String, &'static str, &'static str);
    let cases: [Case; 4] = [
        (
            |t| t.replace("units = 3 ", "units = [3] "),
            "E-TYP-001",
            "inputs[1].units",
        ),
        (
            |t| t.replace("creators = []", "creators = [1]"),
            "E-TYP-001",
            "inputs[0].licence.creators[0]",
        ),
        (
            |t| {
                format!(
                    "\"design.alpha\" = 0.1
{t}"
                )
            },
            "E-KEY-001",
            "<key>",
        ),
        (
            |t| {
                t.replace("operators = []", "operators = [{ name = \"k\", type = \"int\", range = [true], acts_on = \"arm-a\" }]")
            },
            "E-TYP-001",
            "spec",
        ),
    ];
    for (edit, code, path) in cases {
        let (_d, home, spec) = setup(edit);
        let a = bin(&home)
            .arg("check")
            .arg(&spec)
            .arg("--json")
            .assert()
            .code(1);
        let v = json_out(&a);
        let hit = v["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == code)
            .unwrap_or_else(|| panic!("{code} missing: {v}"));
        assert_eq!(hit["path"], path);
        assert!(!hit["instruction"].as_str().unwrap().is_empty());
        assert!(v["estimate"].is_null());
        assert!(stderr(&a).is_empty(), "{}", stderr(&a));
        let a = bin(&home).arg("review").arg(&spec).assert().code(1);
        assert!(stdout(&a).contains(code), "{}", stdout(&a));
    }
}

fn check_out(home: &Path, spec: &Path, code: i32) -> String {
    stdout(&bin(home).arg("check").arg(spec).assert().code(code))
}

fn with_code<'a>(v: &'a Value, code: &str) -> Vec<&'a Value> {
    v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == code)
        .collect()
}

#[test]
fn an_unfinished_study_is_pending_and_check_exits_3() {
    let (_d, home, spec) = setup(common::confirmatory);
    let box_home = Home::open_at(&home).unwrap();
    // Not registered; registered with no analysis record; an analysis record that promises
    // an estimate the log does not hold yet.
    let all = common::finished(vec![common::arm_a()]);
    for (planted, which) in [
        (&all[..0], "not registered"),
        (&all[..1], "not finished"),
        (&all[1..2], "not finished"),
    ] {
        common::plant(&box_home, "my-pilot", planted);
        let a = bin(&home)
            .arg("check")
            .arg(&spec)
            .arg("--json")
            .assert()
            .code(3);
        let v = json_out(&a);
        assert_eq!(v["pending"], json!(["question.hypotheses[0].estimates"]));
        let w = with_code(&v, "W-REF-001");
        assert_eq!(w.len(), 1, "{v}");
        assert_eq!(w[0]["severity"], "warning");
        assert_eq!(
            w[0]["problem"],
            format!(
                "A value waits on a study that has not finished. Waits on study my-pilot, which is {which}."
            )
        );
        assert!(
            !v["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["severity"] == "error"),
            "{v}"
        );
        // Values pending, no errors: the plan still gets its estimate and review.
        assert!(v["estimate"].is_object());
        let out = check_out(&home, &spec, 3);
        assert!(out.contains("warning[W-REF-001]"), "{out}");
        let a = bin(&home).arg("review").arg(&spec).assert().code(3);
        assert!(stdout(&a).contains("W-REF-001"));
    }
    // The last estimate arrives: the study is finished, and the plan passes.
    common::plant(&box_home, "my-pilot", &all[2..]);
    let a = bin(&home)
        .arg("check")
        .arg(&spec)
        .arg("--json")
        .assert()
        .code(0);
    assert_eq!(json_out(&a)["pending"], json!([]));
    // An error wins over a pending value.
    std::fs::write(
        &spec,
        common::confirmatory(std::fs::read_to_string(TEMPLATE).unwrap())
            .replace("from = \"my-pilot\"", "from = \"later\"")
            .replace("unit = \"ratio\"", "unit = \"\""),
    )
    .unwrap();
    let v = json_out(
        &bin(&home)
            .arg("check")
            .arg(&spec)
            .arg("--json")
            .assert()
            .code(1),
    );
    assert_eq!(v["pending"], json!(["question.hypotheses[0].estimates"]));
}

/// A `curve` entry of `check --json`: from `at` toward `margin`, with these powers.
fn curve(margin: f64, at: f64, powers: [f64; 5]) -> Value {
    let points: Vec<Value> = ([0.0, 0.25, 0.5, 0.75, 1.0].into_iter().zip(powers))
        .map(|(f, power)| json!({ "fraction": f, "mean": (1.0 - f) * at + f * margin, "power": power }))
        .collect();
    json!({ "margin": margin, "points": points })
}

/// The `power` list with the consequence, which each item must have, taken out.
fn without_consequence(mut power: Value) -> Value {
    for p in power.as_array_mut().unwrap() {
        p.as_object_mut().unwrap().remove("consequence").unwrap();
    }
    power
}

#[test]
fn the_gate_gives_the_same_verdict_on_every_check() {
    // The median claim sized 3 below the margin: about 93% of units lie at or below it, so
    // some replicates of 15 clusters pass and some do not.
    let near = |t: String| common::confirmatory(t).replace("power_at = -20.0", "power_at = -3.0");
    let (_d, home, spec) = setup(near);
    common::pilot(&Home::open_at(&home).unwrap(), vec![common::arm_a()]);
    let power = |code: i32| {
        let a = bin(&home)
            .arg("check")
            .arg(&spec)
            .arg("--json")
            .assert()
            .code(code);
        without_consequence(json_out(&a)["power"].clone())
    };
    let first = power(1);
    assert_eq!(
        first,
        json!([{
            "hypothesis": "H1", "power": 0.6405, "target": 0.8, "clusters": { "": 15 },
            "needed": 20, "curve": [curve(0.0, -3.0, [0.6405, 0.33525, 0.09475, 0.01225, 0.00025])]
        }])
    );
    assert_eq!(power(1), first);
    let sentence =
        "Simulated power 0.64 with 15 clusters in the pooled group; about 20 clusters reach 0.80.";
    assert!(check_out(&home, &spec, 1).contains(sentence));
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert().code(1));
    assert!(
        page.contains(&format!(
            "## Power

- H1: {sentence}
"
        )),
        "{page}"
    );
    // Another spec hash draws other replicates for the same plan.
    let text = std::fs::read_to_string(&spec).unwrap();
    std::fs::write(
        &spec,
        text.replace("population = \"\"", "population = \"texts\""),
    )
    .unwrap();
    let other = power(1);
    assert_ne!(other[0]["power"], first[0]["power"]);
    assert_eq!(other[0]["clusters"], first[0]["clusters"]);
    // Sized 20 below the margin, every replicate passes, and nothing more is needed.
    std::fs::write(
        &spec,
        common::confirmatory(std::fs::read_to_string(TEMPLATE).unwrap()),
    )
    .unwrap();
    assert_eq!(
        power(0),
        json!([{
            "hypothesis": "H1", "power": 1.0, "target": 0.8, "clusters": { "": 15 },
            "needed": null, "curve": [curve(0.0, -20.0, [1.0, 1.0, 1.0, 0.97225, 0.0005])]
        }])
    );
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert().code(0));
    assert!(
        page.contains(
            "- H1: Simulated power 1.00 with 15 clusters in the pooled group; the target is 0.80.
"
        ),
        "{page}"
    );
    // Sized just below the margin, half the units lie on each side, and 16,384 clusters do
    // not reach the target: `needed` says so, apart from the null of a plan that passes.
    let edge = |t: String| common::confirmatory(t).replace("power_at = -20.0", "power_at = -0.01");
    std::fs::write(&spec, edge(std::fs::read_to_string(TEMPLATE).unwrap())).unwrap();
    let beyond = power(1);
    assert_eq!(beyond[0]["needed"], ">16384", "{beyond}");
    assert!(
        check_out(&home, &spec, 1).contains("; 16384 clusters do not reach 0.80."),
        "{beyond}"
    );
}

/// No power on `points` rises. Without a re-size every point reuses the gate's seed; in a
/// single-group design, as in these fixtures, every point draws the same random numbers and
/// the curve falls in practice. A stratified design shares draws only until a stratum fails,
/// so there a small rise is simulation noise.
fn falls(points: &[[f64; 3]]) -> bool {
    points.windows(2).all(|w| w[1][2] <= w[0][2])
}

/// The power curves `check --json` gives one hypothesis, as (margin, [fraction, mean, power]),
/// after checking what every curve holds: the fractions 0 to 1 by quarters, means moved from
/// `at` toward the margin, a first power equal to the gate's to the bit, and a last power at
/// the margin of at most `level` + 0.02.
fn curves_of(p: &Value, at: f64, level: f64) -> Vec<(f64, Vec<[f64; 3]>)> {
    let curves: Vec<(f64, Vec<[f64; 3]>)> = (p["curve"].as_array().expect("a curve").iter())
        .map(|c| {
            let points = (c["points"].as_array().unwrap().iter())
                .map(|q| ["fraction", "mean", "power"].map(|k| q[k].as_f64().unwrap()))
                .collect();
            (c["margin"].as_f64().unwrap(), points)
        })
        .collect();
    for (margin, points) in &curves {
        let fractions: Vec<f64> = points.iter().map(|q| q[0]).collect();
        assert_eq!(fractions, [0.0, 0.25, 0.5, 0.75, 1.0], "{p}");
        for [f, mean, _] in points {
            assert_eq!(*mean, (1.0 - f) * at + f * margin, "{p}");
        }
        assert_eq!(points[0][2], p["power"].as_f64().unwrap(), "{p}");
        assert!(points[4][2] <= level + 0.02, "{p}");
    }
    curves
}

#[test]
fn the_curve_starts_at_the_gates_power_and_falls_toward_the_margin() {
    let near = |t: String| common::confirmatory(t).replace("power_at = -20.0", "power_at = -3.0");
    let (_d, home, spec) = setup(near);
    common::pilot(&Home::open_at(&home).unwrap(), vec![common::arm_a()]);
    let v = json_out(&bin(&home).arg("check").arg(&spec).arg("--json").assert());
    let level = v["stream"]["level"].as_f64().unwrap();
    let curves = curves_of(&v["power"][0], -3.0, level);
    assert_eq!(curves.iter().map(|c| c.0).collect::<Vec<_>>(), [0.0]);
    assert!(falls(&curves[0].1), "{v}");
    // The review shows the curve under the hypothesis, with powers as the sentence shows them.
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert());
    let sentence =
        "Simulated power 0.64 with 15 clusters in the pooled group; about 20 clusters reach 0.80.";
    let line = format!("- H1: {sentence}\n  - toward margin 0: 0.64, ");
    let start = page.find(&line).unwrap_or_else(|| panic!("{page}"));
    let rest = &page[start + line.len()..];
    let end = rest.find('\n').unwrap();
    assert!(
        rest[..end].ends_with(" at 0, 25, 50, 75 and 100%"),
        "{page}"
    );
    // A quantile other than the median: on every point, as in the gate, the units' mean is
    // the truth - sd z(q).
    let text = std::fs::read_to_string(&spec).unwrap();
    std::fs::write(
        &spec,
        text.replace("{ quantile = 0.5 }", "{ quantile = 0.25 }"),
    )
    .unwrap();
    let v = json_out(&bin(&home).arg("check").arg(&spec).arg("--json").assert());
    let curves = curves_of(&v["power"][0], -3.0, level);
    assert!(falls(&curves[0].1), "{v}");
}

#[test]
fn a_within_claim_has_one_curve_per_margin() {
    let within = |t: String| {
        common::confirmatory(t)
            .replace(
                "claim = { below = 0.0 }",
                "claim = { within = [-6.0, 6.0] }",
            )
            .replace("power_at = -20.0", "power_at = 0.5")
    };
    let (_d, home, spec) = setup(within);
    common::pilot(&Home::open_at(&home).unwrap(), vec![common::arm_a()]);
    let v = json_out(&bin(&home).arg("check").arg(&spec).arg("--json").assert());
    let level = v["stream"]["level"].as_f64().unwrap();
    let curves = curves_of(&v["power"][0], 0.5, level);
    assert_eq!(curves.iter().map(|c| c.0).collect::<Vec<_>>(), [-6.0, 6.0]);
    assert!(curves.iter().all(|c| falls(&c.1)), "{v}");
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert());
    for m in ["-6", "6"] {
        assert!(
            page.contains(&format!("\n  - toward margin {m}: ")),
            "{page}"
        );
    }
}

#[test]
fn a_resized_design_moves_the_truth_not_the_sizing() {
    use evidence::claim::{Bound, Statistic};
    use evidence::power::{Staged, StagedStratum, staged, staged_detail};
    // The re-size study with 30 reserve clusters and a unit sd of 1, so its power lies between
    // 0 and 1 and the re-size count depends on where it sizes.
    let (_d, home, spec) = setup(common::resize_plan(30));
    let pilot = common::estimate(&[("arm-a", 1.0, json!({}))], "", 1.0, Some(0.1));
    common::pilot(&Home::open_at(&home).unwrap(), vec![pilot]);
    let v = json_out(&bin(&home).arg("check").arg(&spec).arg("--json").assert());
    let level = v["stream"]["level"].as_f64().unwrap();
    let curves = curves_of(&v["power"][0], -1.0, level);
    let [(0.0, points)] = &curves[..] else {
        panic!("{v}")
    };
    let hash = ignorarium::spec::hash_bytes(v["hash"].as_str().unwrap()).unwrap();
    let seed = ignorarium::seed::seed(&hash, "power/H1");
    let plan = |unit_mean: f64, size_at: f64| Staged {
        stat: Statistic::Mean { lo: -2.0, hi: 2.0 },
        bounds: vec![Bound {
            tail: evidence::Tail::Lower,
            margin: 0.0,
        }],
        strata: vec![StagedStratum {
            first: vec![1; 15],
            reserve: vec![1; 30],
            sd: 1.0,
            icc: 0.1,
            unit_mean,
            size_at,
        }],
        level,
        target_each: 0.8,
    };
    let power =
        |unit_mean, size_at| staged(&plan(unit_mean, size_at), ignorarium::rules::REPS, seed).ok();
    // Each point draws its units about the moved mean; the re-size still sizes at power_at.
    for [_, mean, p] in points {
        assert_eq!(power(*mean, -1.0), Some(*p), "{v}");
    }
    // Sizing at the moved mean too would give another curve.
    assert!(
        (points[1..4].iter()).any(|[_, mean, p]| power(*mean, *mean) != Some(*p)),
        "{v}"
    );
    // A re-sized curve can rise. The blinded spread is taken about 0, so it grows with the
    // true mean's distance from 0. At power_at the re-size asks for more clusters than the
    // reserve holds more often than a quarter of the way on, and each such run stops.
    let stop =
        |mean| (staged_detail(&plan(mean, -1.0), ignorarium::rules::REPS, seed).unwrap()).stop;
    assert!(points[1][2] > points[0][2], "{v}");
    assert!(stop(points[0][1]) > stop(points[1][1]), "{v}");
}

/// The scan for a newer record format stops a check only on that fault (0036).
#[test]
fn a_studies_folder_that_cannot_be_listed_fails_only_the_checks_that_need_a_record() {
    let (_d, home, spec) = setup(|t| t);
    // A `studies` entry that is not a folder cannot be listed. This home holds no study yet.
    std::fs::write(home.join("studies"), "x").unwrap();
    // An exploratory plan reads no record.
    assert!(!check_out(&home, &spec, 0).contains("E-CNF-003"));
}

#[test]
fn a_broken_key_fails_only_the_checks_that_need_a_record() {
    let (_d, home, spec) = setup(|t| t);
    let box_home = Home::open_at(&home).unwrap();
    common::pilot(&box_home, vec![common::arm_a()]);
    std::fs::write(home.join("keys/box.ed25519"), b"short").unwrap();
    // An exploratory plan reads no record, so the key is never read.
    assert!(!check_out(&home, &spec, 0).contains("E-CNF-003"));
    let text = common::confirmatory(std::fs::read_to_string(TEMPLATE).unwrap());
    std::fs::write(&spec, &text).unwrap();
    let out = check_out(&home, &spec, 1);
    assert!(out.contains("error[E-CNF-003]"), "{out}");
    assert!(
        out.contains(
            "The box cannot read the records of study my-pilot: key file has 5 bytes, expected 32."
        ),
        "{out}"
    );
    // A study with no log in the box needs no key to be not registered. The stream still
    // needs it: each study log's register record must be checked against the stream.
    std::fs::write(
        &spec,
        text.replace("from = \"my-pilot\"", "from = \"later\""),
    )
    .unwrap();
    let out = check_out(&home, &spec, 1);
    assert!(
        out.contains("Waits on study later, which is not registered."),
        "{out}"
    );
    assert!(
        out.contains(
            "The planlog stream cannot be read: study my-pilot: key file has 5 bytes, expected 32."
        ),
        "{out}"
    );
    // With no study log in the box, no key is read at all.
    std::fs::rename(home.join("studies/my-pilot"), home.join("moved-pilot")).unwrap();
    assert!(check_out(&home, &spec, 3).contains("Waits on study later, which is not registered."));
}

#[test]
fn logs_without_a_box_key_cannot_answer() {
    let (_d, home, spec) = setup(common::confirmatory);
    Home::open_at(&home).unwrap();
    std::fs::create_dir(home.join("studies/my-pilot")).unwrap();
    std::fs::write(home.join("studies/my-pilot/records.jsonl"), "{}\n").unwrap();
    let out = check_out(&home, &spec, 1);
    assert!(
        out.contains("The box cannot read the records of study my-pilot: the box key is missing."),
        "{out}"
    );
    // With a key, the same log is not a whole record.
    keys::load_or_create(&Home::open_at(&home).unwrap()).unwrap();
    let out = check_out(&home, &spec, 1);
    assert!(
        out.contains(
            "The box cannot read the records of study my-pilot: line 1 is not a whole record."
        ),
        "{out}"
    );
}

#[test]
fn a_log_without_a_register_record_is_not_a_registered_study() {
    let (_d, home, spec) = setup(common::confirmatory);
    let box_home = Home::open_at(&home).unwrap();
    // A log whose only record does not parse as a register record.
    common::plant(
        &box_home,
        "my-pilot",
        &[("register", json!({ "spec_hash": "x" }))],
    );
    let out = check_out(&home, &spec, 3);
    assert!(
        out.contains("Waits on study my-pilot, which is not registered."),
        "{out}"
    );
}

// ---- stream ----

fn check_json(home: &Path, spec: &Path, code: i32) -> Value {
    json_out(
        &bin(home)
            .arg("check")
            .arg(spec)
            .arg("--json")
            .assert()
            .code(code),
    )
}

#[test]
fn check_shows_the_slot_and_level_the_stream_would_give() {
    let (_d, home, spec) = setup(common::confirmatory);
    let box_home = Home::open_at(&home).unwrap();
    common::pilot(&box_home, vec![common::arm_a()]);
    let out = check_out(&home, &spec, 0);
    assert!(
        out.contains(
            "\nstream: slot 1, level 0.005\nplan stream: slots left 10, reserved 0\nbasis: 3 values, 0 none, 3 absent\nspec: "
        ),
        "{out}"
    );
    let v = check_json(&home, &spec, 0);
    assert_eq!(
        v["stream"],
        json!({ "log": "planlog", "slot": 1, "level": 0.005000000000000001 })
    );
    // A check writes nothing to the stream.
    assert!(!home.join("stream/planlog.jsonl").exists());
    // Once a study holds slot 1, the next is slot 2; the review page shows it too.
    let key = keys::load_or_create(&box_home).unwrap();
    stream::Log::of(&box_home, LogName::Plan)
        .open(&key, "other", 0.0, 0)
        .unwrap();
    assert!(check_out(&home, &spec, 0).contains("\nstream: slot 2, level 0.005\n"));
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert().code(0));
    assert!(
        page.contains("\n## Level\n\n- stream: slot 2, level 0.005\n\n## Power\n"),
        "{page}"
    );
    // A test study reads the test stream, which is still empty.
    let text = std::fs::read_to_string(&spec).unwrap();
    std::fs::write(&spec, text.replace("test_log = false", "test_log = true")).unwrap();
    assert_eq!(
        check_json(&home, &spec, 0)["stream"],
        json!({ "log": "testlog", "slot": 1, "level": 0.005000000000000001 })
    );
    // An exploratory plan takes no slot.
    let (_d, home, spec) = setup(|t| t);
    assert!(!check_out(&home, &spec, 0).contains("stream:"));
    assert_eq!(check_json(&home, &spec, 0)["stream"], Value::Null);
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert().code(0));
    assert!(page.contains("\n## Level\n\n- none\n"), "{page}");
}

#[test]
fn check_shows_where_determinism_comes_from() {
    // A confirmatory plan that declares determinism and pins the payload and environment
    // my-pilot ran, in a box where my-pilot's check passed, or holds none.
    let i = common::instrument();
    let pinned = |t: String| {
        common::confirmatory(t)
            .replace("# deterministic = true", "deterministic = true")
            .replace("payload = \"\"", &format!("payload = \"{}\"", i.payload))
            .replace(
                "environment = \"\"",
                &format!("environment = \"{}\"", i.environment),
            )
    };
    let passed = ignorarium::derived::Recheck {
        rows: 2,
        mismatched: vec![],
        uncompared: vec![],
        carried_from: None,
    };
    let checked = |edit: &dyn Fn(String) -> String, recheck| {
        let (d, home, spec) = setup(edit);
        let pilot = common::finished_with(i.clone(), recheck, vec![common::arm_a()]);
        common::plant(&Home::open_at(&home).unwrap(), "my-pilot", &pilot);
        (check_out(&home, &spec, 0), check_json(&home, &spec, 0), d)
    };
    let (out, v, _d) = checked(&pinned, Some(passed.clone()));
    assert!(
        out.contains("\n\ndeterminism: carried from my-pilot\nstream: slot 1, level 0.005\n"),
        "{out}"
    );
    assert_eq!(
        v["recheck"],
        json!({ "carried_from": "my-pilot", "rows": 0 })
    );
    assert_eq!(v["estimate"]["rows"], 30);
    // The check reads the plan with its defaults filled: without a min_isolation line the
    // plan runs at the default level 1, so it carries; without pins.deterministic too, it
    // declares no determinism.
    let unset = |key: &'static str| {
        move |t: String| {
            let kept: Vec<&str> = (t.lines()).filter(|l| !l.starts_with(key)).collect();
            format!("{}\n", kept.join("\n"))
        }
    };
    let (no_level, no_flag) = (unset("min_isolation"), unset("deterministic"));
    let (out, v, _d) = checked(&|t: String| no_level(pinned(t)), Some(passed.clone()));
    let level = json!({ "path": "scope.min_isolation", "value": 1 });
    assert!(v["defaults"].as_array().unwrap().contains(&level), "{v}");
    assert!(
        out.contains("\ndeterminism: carried from my-pilot\n"),
        "{out}"
    );
    let (out, v, _d) = checked(&|t: String| no_flag(no_level(pinned(t))), Some(passed));
    assert!(v["defaults"].as_array().unwrap().contains(&level), "{v}");
    assert!(!out.contains("determinism"), "{out}");
    assert_eq!(v["recheck"], Value::Null);
    // A source without a passed check: the plan runs its own, one copy per condition id.
    let (out, v, _d) = checked(&pinned, None);
    assert!(
        out.contains("\n\ndeterminism: 2 recheck rows\nstream: slot 1, level 0.005\n"),
        "{out}"
    );
    assert_eq!(v["recheck"], json!({ "carried_from": null, "rows": 2 }));
    assert_eq!(v["estimate"]["rows"], 32);
    // A plan without determinism has no recheck.
    let (out, v, _d) = checked(&common::confirmatory, None);
    assert!(!out.contains("determinism"), "{out}");
    assert_eq!(v["recheck"], Value::Null);
    assert_eq!(v["estimate"]["rows"], 30);
}

#[test]
fn check_refuses_a_plan_beyond_the_tenth_slot() {
    let (_d, home, spec) = setup(common::confirmatory);
    let box_home = Home::open_at(&home).unwrap();
    common::pilot(&box_home, vec![common::arm_a()]);
    let key = keys::load_or_create(&box_home).unwrap();
    let log = stream::Log::of(&box_home, LogName::Plan);
    for i in 1..=10 {
        log.open(&key, &format!("s{i:02}"), 0.0, 0).unwrap();
    }
    let v = check_json(&home, &spec, 1);
    let errors: Vec<&Value> = (v["diagnostics"].as_array().unwrap().iter())
        .filter(|d| d["severity"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{v}");
    assert_eq!(
        (&errors[0]["code"], &errors[0]["path"]),
        (&json!("E-STR-001"), &json!("study.mode"))
    );
    assert_eq!(
        errors[0]["problem"],
        "The stream gives this confirmatory study no level. Slot 11 is beyond the 10 slots of the planlog stream."
    );
    assert_eq!(
        v["stream"],
        json!({ "log": "planlog", "slot": 11, "level": 0.0 })
    );
    assert_eq!(v["power"], json!([]));
    let out = check_out(&home, &spec, 1);
    assert!(out.contains("error[E-STR-001]"), "{out}");
    assert!(out.contains("\nstream: slot 11, level 0\n"), "{out}");
    // A damaged stream log fails the check closed.
    std::fs::write(home.join("stream/planlog.jsonl"), "{}\n").unwrap();
    let v = check_json(&home, &spec, 1);
    assert_eq!(
        with_code(&v, "E-STR-001")[0]["problem"],
        "The stream gives this confirmatory study no level. The planlog stream cannot be read: the log fails verification: line 1 is not a whole record."
    );
    assert_eq!(v["stream"], Value::Null);
}

#[test]
fn a_study_reference_never_names_a_path() {
    let (d, home, _) = setup(|t| t);
    let box_home = Home::open_at(&home).unwrap();
    // A record log where each of these ids would lead: beside the studies folder, in it, in a
    // folder with a capital letter, and one folder down. Without a key, a log that is read
    // is an error, so `Ok(None)` shows that none was read.
    for (id, folder) in [
        ("../outside", "outside"),
        ("", "studies"),
        ("My-Pilot", "studies/My-Pilot"),
        ("a/b", "studies/a/b"),
    ] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
        std::fs::write(home.join(folder).join("records.jsonl"), "{}\n").unwrap();
        let records = HomeRecords::new(box_home.clone(), Ok(None));
        assert_eq!(records.study(id), Ok(None), "{id}");
    }
    // The same reader does read a study id's log.
    std::fs::create_dir_all(home.join("studies/my-pilot")).unwrap();
    std::fs::write(home.join("studies/my-pilot/records.jsonl"), "{}\n").unwrap();
    let records = HomeRecords::new(box_home, Ok(None));
    assert_eq!(
        records.study("my-pilot"),
        Err("the box key is missing".to_string())
    );
    drop(d);
}

#[test]
fn a_study_folder_that_cannot_be_read_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, home, _) = setup(|t| t);
    let box_home = Home::open_at(&home).unwrap();
    common::pilot(&box_home, vec![common::arm_a()]);
    let folder = home.join("studies/my-pilot");
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if folder.join("records.jsonl").symlink_metadata().is_ok() {
        mode(0o755);
        println!("skip unreadable study folder: this user reads a mode-000 folder (root)");
        return;
    }
    let key = keys::load(&box_home).unwrap().map(|k| k.verifying_key());
    let got = HomeRecords::new(box_home, Ok(key)).study("my-pilot");
    mode(0o755);
    // Not "not registered": the box cannot tell.
    let e = got.unwrap_err();
    assert!(e.contains("Permission denied"), "{e}");
}

#[test]
fn a_log_that_holds_another_studys_records_is_an_error() {
    let (_d, home, _) = setup(|t| t);
    let box_home = Home::open_at(&home).unwrap();
    // A finished study's log, copied under another study's name.
    common::plant(&box_home, "first", &common::finished(vec![common::arm_a()]));
    std::fs::create_dir_all(home.join("studies/my-pilot")).unwrap();
    std::fs::copy(
        home.join("studies/first/records.jsonl"),
        home.join("studies/my-pilot/records.jsonl"),
    )
    .unwrap();
    let key = keys::load(&box_home).unwrap().map(|k| k.verifying_key());
    let records = HomeRecords::new(box_home, Ok(key));
    assert_eq!(
        records.study("my-pilot"),
        Err("record 0 belongs to study first".to_string())
    );
    assert!(records.study("first").unwrap().is_some());
}

#[test]
fn the_box_reads_the_plan_a_study_stored() {
    let (_d, home, _) = setup(|t| t);
    let box_home = Home::open_at(&home).unwrap();
    common::pilot(&box_home, vec![common::arm_a()]);
    let records = HomeRecords::new(box_home, Ok(None));
    let stored = common::source_spec(&["fiction".into()]).into_bytes();
    assert_eq!(records.spec("my-pilot"), Ok(Some(stored)));
    // No plan, and an id that is not a study id, whatever its path holds.
    assert_eq!(records.spec("other-study"), Ok(None));
    std::fs::create_dir_all(home.join("outside")).unwrap();
    std::fs::write(home.join("outside/spec.toml"), "x = 1\n").unwrap();
    assert_eq!(records.spec("../outside"), Ok(None));
    // A plan that is there and cannot be read is an error, not "none".
    std::fs::create_dir_all(home.join("studies/folded/spec.toml")).unwrap();
    assert!(records.spec("folded").is_err());
}

// ---- import ----

fn blob_lines(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(home.join("store/imports.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn import_prints_digests_and_signs_one_record_per_file() {
    let (d, home, _) = setup(|t| t);
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.bin"));
    std::fs::write(&a, "Hello  World").unwrap();
    std::fs::write(&b, [0xff, 0xfe, 0x00]).unwrap();
    let out = bin(&home)
        .args(["import", "--source", "the pilot corpus"])
        .args([&a, &b])
        .assert()
        .code(0);
    let sha = ignorarium::canon::sha256_hex;
    let (da, db) = (sha(b"Hello  World"), sha(&[0xff, 0xfe, 0x00]));
    assert_eq!(
        stdout(&out),
        format!(
            "{da}  {}
{db}  {}
",
            a.display(),
            b.display()
        )
    );
    assert_eq!(
        std::fs::read(home.join("store").join(&da)).unwrap(),
        b"Hello  World"
    );
    let key = ignorarium::keys::load(&Home::open_at(&home).unwrap())
        .unwrap()
        .unwrap()
        .verifying_key();
    let recs = ignorarium::records::read_all(&home.join("store/imports.jsonl"), &key).unwrap();
    assert_eq!(recs.len(), 2);
    assert_eq!(
        (recs[0].study.as_str(), recs[0].kind.as_str()),
        ("store", "import")
    );
    assert_eq!(recs[0].row, None);
    assert_eq!(
        recs[0].body,
        serde_json::json!({
            "digest": da, "size": 12, "source": "the pilot corpus",
            "normalized_sha256": sha(b"hello world"), "file": "a.txt"
        })
    );
    assert_eq!(recs[1].body["digest"], db);
    assert_eq!(recs[1].body["file"], "b.bin");
    assert_eq!(recs[1].body["normalized_sha256"], "");
    assert_eq!(recs[1].seq, 1);
    let ev = events(&home);
    assert_eq!(ev[0]["name"], "import");
    assert_eq!(ev[0]["attrs"]["exit"], 0);
}

#[test]
fn import_writes_no_meta_when_its_record_cannot_be_signed() {
    let (d, home, _) = setup(|t| t);
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    std::fs::write(&a, "first").unwrap();
    std::fs::write(&b, "second").unwrap();
    bin(&home)
        .args(["import", "--source", "s"])
        .arg(&a)
        .assert()
        .code(0);
    // A torn last line, as a crash in mid-write leaves it: no record can be appended.
    let log = home.join("store/imports.jsonl");
    let whole = std::fs::read(&log).unwrap();
    std::fs::write(&log, [&whole[..], b"{\"rec"].concat()).unwrap();
    bin(&home)
        .args(["import", "--source", "s"])
        .arg(&b)
        .assert()
        .code(2);
    // A meta would tell a later register that the blob already has its record.
    let digest = ignorarium::canon::sha256_hex(b"second");
    let meta = home.join("store/meta").join(format!("{digest}.json"));
    assert!(!meta.exists());
    // With the log whole again, the import signs its record, then writes the meta.
    std::fs::write(&log, &whole).unwrap();
    bin(&home)
        .args(["import", "--source", "s"])
        .arg(&b)
        .assert()
        .code(0);
    assert!(meta.exists());
    let key = ignorarium::keys::load(&Home::open_at(&home).unwrap())
        .unwrap()
        .unwrap()
        .verifying_key();
    let recs = ignorarium::records::read_all(&log, &key).unwrap();
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[1].body["digest"], digest.as_str());
}

#[test]
fn import_refuses_a_bad_file_before_it_adds_anything() {
    let (d, home, _) = setup(|t| t);
    let good = d.path().join("good.txt");
    std::fs::write(&good, "x").unwrap();
    for bad in [d.path().join("missing.txt"), d.path().to_path_buf()] {
        let a = bin(&home)
            .args(["import", "--source", "s"])
            .arg(&good)
            .arg(&bad)
            .assert()
            .code(2);
        assert!(
            stderr(&a).contains(&bad.display().to_string()),
            "{}",
            stderr(&a)
        );
        assert!(
            !home
                .join("store")
                .join(ignorarium::canon::sha256_hex(b"x"))
                .exists()
        );
        assert!(blob_lines(&home).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn import_refuses_a_symlink() {
    let (d, home, _) = setup(|t| t);
    let real = d.path().join("real.txt");
    std::fs::write(&real, "x").unwrap();
    let link = d.path().join("link.txt");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let a = bin(&home)
        .args(["import", "--source", "s"])
        .arg(&link)
        .assert()
        .code(2);
    assert!(stderr(&a).contains("not a regular file"), "{}", stderr(&a));
    assert!(blob_lines(&home).is_empty());
}

#[test]
fn import_refuses_a_source_that_looks_like_a_secret_and_does_not_echo_it() {
    let (d, home, _) = setup(|t| t);
    let f = d.path().join("a.txt");
    std::fs::write(&f, "x").unwrap();
    let secret = &format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let a = bin(&home)
        .args(["import", "--source", &format!("bucket key {secret}")])
        .arg(&f)
        .assert()
        .code(1);
    let err = stderr(&a);
    assert!(err.contains("aws-key"), "{err}");
    assert!(!err.contains(secret), "{err}");
    assert!(!stdout(&a).contains(secret));
    assert!(blob_lines(&home).is_empty());
    assert!(
        !home
            .join("store")
            .join(ignorarium::canon::sha256_hex(b"x"))
            .exists()
    );
    // The event log keeps no copy of the secret either.
    let log = std::fs::read_to_string(home.join("events.jsonl")).unwrap_or_default();
    assert!(!log.contains(secret), "{log}");
}

#[test]
fn import_needs_a_source() {
    let (d, home, _) = setup(|t| t);
    let f = d.path().join("a.txt");
    std::fs::write(&f, "x").unwrap();
    bin(&home).arg("import").arg(&f).assert().code(2);
    let a = bin(&home)
        .args(["import", "--source", ""])
        .arg(&f)
        .assert()
        .code(2);
    assert!(stderr(&a).contains("--source needs text"), "{}", stderr(&a));
}

#[test]
fn a_whitespace_only_source_is_refused() {
    let (d, home, _) = setup(|t| t);
    let f = d.path().join("a.txt");
    std::fs::write(&f, "x").unwrap();
    let a = bin(&home)
        .args(["import", "--source", "  "])
        .arg(&f)
        .assert()
        .code(2);
    assert!(stderr(&a).contains("--source needs text"), "{}", stderr(&a));
}

#[test]
fn import_refuses_a_home_path_in_the_source_and_a_secret_in_the_file_name() {
    let (d, home, _) = setup(|t| t);
    let f = d.path().join("a.txt");
    std::fs::write(&f, "x").unwrap();
    for src in [
        format!("copied from /{}/{}/data", "home", "alice"),
        format!("copied from /{}/{}/data", "Users", "alice"),
        format!("copied from C:\\{}\\{}\\data", "Users", "alice"),
    ] {
        let a = bin(&home)
            .args(["import", "--source", &src])
            .arg(&f)
            .assert()
            .code(1);
        assert!(stderr(&a).contains("home-path"), "{src}: {}", stderr(&a));
        assert!(!stderr(&a).contains("alice"), "{}", stderr(&a));
    }
    // A placeholder is not a path.
    bin(&home)
        .args(["import", "--source", "kept under /home/<name>/data"])
        .arg(&f)
        .assert()
        .code(0);
    let secret = format!("AKIA{}.txt", "ABCDEFGHIJKLMNOP");
    let g = d.path().join(&secret);
    std::fs::write(&g, "y").unwrap();
    let a = bin(&home)
        .args(["import", "--source", "s"])
        .arg(&g)
        .assert()
        .code(1);
    assert!(stderr(&a).contains("aws-key"), "{}", stderr(&a));
    assert!(!stderr(&a).contains(&secret), "{}", stderr(&a));
}

#[test]
fn a_signed_import_record_holds_the_file_name_only() {
    let (d, home, _) = setup(|t| t);
    let sub = d.path().join("deep/er");
    std::fs::create_dir_all(&sub).unwrap();
    let f = sub.join("a.txt");
    std::fs::write(&f, "x").unwrap();
    let a = bin(&home)
        .args(["import", "--source", "s"])
        .arg(&f)
        .assert()
        .code(0);
    // The path as given is printed, and kept out of the record.
    assert!(stdout(&a).contains("deep"), "{}", stdout(&a));
    let raw = std::fs::read_to_string(home.join("store/imports.jsonl")).unwrap();
    assert!(!raw.contains("deep"), "{raw}");
}

#[test]
fn check_creates_no_store_folder() {
    let (_d, home, spec) = setup(no_power);
    bin(&home).arg("check").arg(&spec).assert().code(0);
    assert!(!home.join("store").exists());
}

#[test]
fn register_accepts_an_input_that_only_the_store_holds() {
    let (d, home, _) = setup(|t| t);
    let f = d.path().join("corpus.txt");
    std::fs::write(&f, "Stored  Words").unwrap();
    bin(&home)
        .args(["import", "--source", "s"])
        .arg(&f)
        .assert()
        .code(0);
    let digest = ignorarium::canon::sha256_hex(b"Stored  Words");
    let spec = d.path().join("stored-spec.toml");
    let text = std::fs::read_to_string(TEMPLATE).unwrap();
    let pin = format!("sha256 = \"{digest}\"");
    assert!(text.contains("sha256 = \"\""));
    std::fs::write(&spec, text.replacen("sha256 = \"\"", &pin, 1)).unwrap();
    give_payload(&spec);
    let h = Home::open_at(&home).unwrap();
    let typed = format!("{}\n", &ignorarium::spec::load(&spec).unwrap().hash[7..15]);
    let mut out = Vec::new();
    let done = ignorarium::cli::register::run(
        &spec,
        &h,
        &mut std::io::Cursor::new(typed.into_bytes()),
        &mut out,
        true,
    )
    .unwrap_or_else(|e| panic!("{}", e.msg));
    assert_eq!(done.code, 0);
    let leaves = leaf_lines(&home, "planlog");
    assert_eq!(
        leaves[0]["data_hashes"],
        serde_json::json!([[digest, ignorarium::canon::sha256_hex(b"stored words")]])
    );
    common::unseal(&home);
}

#[test]
fn a_resize_shortfall_states_no_needed_count() {
    // The resize fixture: 2 first and 2 reserve clusters per stratum fall short of the power.
    // Its gate simulates the whole design and counts no clusters, so `needed` is null.
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("machine.toml"), "max_level = 1\n").unwrap();
    let text = std::fs::read_to_string("tests/fixtures/specs/resize.toml").unwrap();
    let study = dir.path().join("study");
    for line in text.lines().filter_map(|l| l.strip_prefix("path = \"")) {
        let path = line.trim_end_matches('"');
        let file = study.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, format!("{path}\n")).unwrap();
    }
    let spec = study.join("spec.toml");
    std::fs::write(&spec, text).unwrap();
    common::pilot(&Home::open_at(&home).unwrap(), vec![common::arm_a()]);
    let v = json_out(
        &bin(&home)
            .arg("check")
            .arg(&spec)
            .arg("--json")
            .assert()
            .code(1),
    );
    assert_eq!(
        without_consequence(v["power"].clone()),
        json!([{
            "hypothesis": "H1", "power": 0.0, "target": 0.8,
            "clusters": { "fiction": 2, "news": 2 }, "needed": null,
            "curve": [curve(0.0, -1.0, [0.0; 5])]
        }])
    );
    let out = check_out(&home, &spec, 1);
    assert!(
        out.contains("The whole design, re-size and reserve included, reaches power 0.00 of 0.80."),
        "{out}"
    );
    assert!(
        !out.contains(">16384") && !out.contains("16384 per stratum"),
        "{out}"
    );
}

#[test]
fn the_fill_step_explains_the_family_table() {
    let steps = common::guide_steps();
    let fill = steps.iter().find(|s| s["id"] == "fill");
    let does = fill.unwrap()["does"].as_str().unwrap();
    assert!(does.contains("[family]") && does.contains("stream slot"));
}

#[test]
fn the_guide_names_done_stamp_and_the_public_key_check() {
    let steps = common::guide_steps();
    let step = |id: &str| {
        let s = steps.iter().find(|s| s["id"] == id);
        s.unwrap_or_else(|| panic!("{id}")).to_string()
    };
    let run = step("run");
    assert!(
        run.contains("done record") && run.contains("refuse"),
        "{run}"
    );
    let stamp = step("stamp");
    for part in ["stamp <id> --request", "--reply", "config.toml"] {
        assert!(stamp.contains(part), "{part}: {stamp}");
    }
    let verify = step("verify");
    for part in ["key export", "--public-key", "--records"] {
        assert!(verify.contains(part), "{part}: {verify}");
    }
}

#[test]
fn the_check_run_and_status_steps_explain_triggers_and_children() {
    let steps = common::guide_steps();
    let does = |id: &str| {
        let s = steps.iter().find(|s| s["id"] == id);
        s.unwrap()["does"].as_str().unwrap().to_string()
    };
    let check = does("check");
    assert!(check.contains("trigger") && check.contains("exploratory"));
    let run = does("run");
    assert!(run.contains("trigger") && run.contains("child"));
    let status = does("status");
    assert!(status.contains("trigger") && status.contains("child"));
}

#[test]
fn stop_refuses_a_blank_reason() {
    let lab = common::lab();
    common::plain(&lab, "b1");
    for reason in ["", "   "] {
        common::bin(&lab)
            .args(["stop", "b1", "--reason", reason])
            .assert()
            .code(2);
        assert!(!lab.home.study_dir("b1").join("run/control").exists());
        assert!(common::kind_of(&lab, "b1", "stop").is_empty());
    }
}

#[test]
fn box_changed_refuses_a_blank_reason() {
    use ignorarium::derived::SESSION_START;
    let lab = common::lab();
    common::plain(&lab, "b2");
    for verb in ["run", "resume"] {
        common::bin(&lab)
            .args([verb, "b2", "--box-changed", "  "])
            .assert()
            .code(2);
    }
    assert!(common::kind_of(&lab, "b2", SESSION_START).is_empty());
}

#[test]
fn stop_keeps_the_reason_as_typed() {
    let lab = common::lab();
    common::plain(&lab, "typed");
    common::bin(&lab)
        .args(["stop", "typed", "--reason", " x "])
        .assert()
        .code(0);
    let stops = common::kind_of(&lab, "typed", "stop");
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].body["why"], " x ");
}

#[test]
fn stop_on_an_unreadable_log_still_sends_the_request() {
    use ignorarium::control::{ControlFile, Signal};
    let lab = common::lab();
    let dir = common::plain(&lab, "torn");
    let log = dir.join("records.jsonl");
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.extend_from_slice(b"{\"cut\":");
    std::fs::write(&log, &bytes).unwrap();
    let a = common::bin(&lab)
        .args(["stop", "torn", "--reason", "torn log"])
        .assert()
        .code(2);
    let err = String::from_utf8_lossy(&a.get_output().stderr).into_owned();
    assert!(err.contains("the stop request is sent, but"), "{err}");
    assert_eq!(
        ControlFile::of(&lab.home, "torn").peek().unwrap(),
        Some(Signal::Stop("torn log".into()))
    );
}

#[test]
fn status_shows_the_end() {
    let lab = common::lab();
    common::plain(&lab, "ends");
    let s = common::status(&lab, "ends");
    assert_eq!(s["ended"], Value::Null);
    let a = common::bin(&lab)
        .args(["status", "ends"])
        .assert()
        .success();
    assert!(!common::text(&a).contains("ended:"), "{}", common::text(&a));
    common::bin(&lab)
        .current_dir(common::work(&lab, "ends"))
        .args(["run", "ends"])
        .assert()
        .code(0);
    let all = common::records_of(&lab, "ends");
    let done = all.last().unwrap();
    let body = ignorarium::derived::DoneRecord::of(done).unwrap();
    let s = common::status(&lab, "ends");
    assert_eq!(
        s["ended"],
        json!({"end": "rows", "ended_at": body.ended_at, "seq": done.seq})
    );
    let a = common::bin(&lab)
        .args(["status", "ends"])
        .assert()
        .success();
    let line = format!("ended: rows at {}\n", body.ended_at);
    assert!(common::text(&a).contains(&line), "{}", common::text(&a));
}

/// The `verdict` body of `H1`: `verdict` on its test.
fn verdict_of_h1(verdict: &str) -> Value {
    json!({
        "hypothesis": "H1", "verdict": verdict, "basis": "test", "level": 0.005,
        "e_value": 1.0, "bounds": [], "incomplete_units": 0, "reason": null,
    })
}

#[test]
fn status_shows_the_criterion_state() {
    let lab = common::lab();
    common::pilot(&lab.home, vec![common::arm_a()]);
    let hashes = common::original(&lab.home, "orig", "pass", "test", vec![common::arm_a()]);
    let done = hashes.last().unwrap().clone();
    let edit = |t: String| common::replicating(common::confirmatory(t), "orig", &done);
    let state = |id: &str| {
        let s = common::status(&lab, id);
        let a = common::bin(&lab).args(["status", id]).assert().success();
        (s["replicates"].clone(), common::text(&a))
    };
    let want = |result: &str| {
        json!({ "study": "orig", "done": done, "hypothesis": "H1", "criterion": "verdict",
                "result": result })
    };
    for (id, then, result) in [
        ("rep-met", Some(verdict_of_h1("pass")), "met"),
        ("rep-not", Some(verdict_of_h1("fail")), "not met"),
        ("rep-stop", None, "no result"),
    ] {
        common::edited(&lab, id, edit, common::PAYLOAD);
        let (json, text) = state(id);
        assert_eq!(json, want("pending"), "{id}");
        assert!(
            text.contains("replicates orig (H1): criterion verdict: pending\n"),
            "{text}"
        );
        match then {
            Some(v) => {
                common::plant(&lab.home, id, &[("verdict", v)]);
            }
            None => {
                common::bin(&lab)
                    .args(["stop", id, "--reason", "enough"])
                    .assert()
                    .code(0);
            }
        }
        let (json, text) = state(id);
        assert_eq!(json, want(result), "{id}");
        let line = format!("replicates orig (H1): criterion verdict: {result}\n");
        assert!(text.contains(&line), "{text}");
    }
    // A study that replicates nothing shows no line.
    common::plain(&lab, "alone");
    let (json, text) = state("alone");
    assert_eq!(json, Value::Null);
    assert!(!text.contains("replicates"), "{text}");
}

/// The lab's public key as the box prints it.
fn public_hex(lab: &common::Lab) -> String {
    let key = keys::load(&lab.home).unwrap().unwrap();
    hex::encode(key.verifying_key().to_bytes())
}

/// A study `id` run to its `done` record, and a folder away from the box home that holds its
/// log as `records.jsonl` and the lab's public key as `key.txt`.
fn carried(lab: &common::Lab, id: &str) -> PathBuf {
    let dir = common::plain(lab, id);
    common::bin(lab)
        .current_dir(common::work(lab, id))
        .args(["run", id])
        .assert()
        .code(0);
    let away = lab.root.join("away");
    std::fs::create_dir_all(&away).unwrap();
    std::fs::copy(dir.join("records.jsonl"), away.join("records.jsonl")).unwrap();
    std::fs::write(away.join("key.txt"), format!("{}\n", public_hex(lab))).unwrap();
    away
}

/// `verify --public-key --records` over `away`, with a box home that does not exist.
fn verify_away(away: &Path, key: &str) -> assert_cmd::assert::Assert {
    let mut c = Command::cargo_bin("ignorarium").unwrap();
    c.env("IGNORARIUM_HOME", away.join("absent"))
        .args(["verify", "--public-key"])
        .arg(away.join(key))
        .arg("--records")
        .arg(away.join("records.jsonl"))
        .assert()
}

#[test]
fn key_export_prints_the_public_key() {
    let lab = common::lab();
    common::plain(&lab, "k1");
    let a = common::bin(&lab).args(["key", "export"]).assert().code(0);
    assert_eq!(common::text(&a), format!("{}\n", public_hex(&lab)));
    assert_eq!(common::text(&a).len(), 65);
}

#[test]
fn key_export_without_a_key_refuses_and_makes_none() {
    let lab = common::lab();
    common::bin(&lab).args(["key", "export"]).assert().code(1);
    assert!(!lab.home.root.join("keys/box.ed25519").exists());
}

#[test]
fn verify_with_a_public_key_needs_no_home() {
    let lab = common::lab();
    let away = carried(&lab, "v1");
    let count = common::records_of(&lab, "v1").len();
    let a = verify_away(&away, "key.txt").code(0);
    let out = common::text(&a);
    assert!(
        out.contains(&format!("study v1: {count} records\n")),
        "{out}"
    );
    assert!(out.contains("done: rows at "), "{out}");
    assert!(!out.contains("planlog"), "{out}");
    assert!(!away.join("absent").exists());
}

#[test]
fn verify_with_a_public_key_fails_on_a_changed_record() {
    let lab = common::lab();
    let away = carried(&lab, "v2");
    let log = away.join("records.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("register", "regista", 1)).unwrap();
    let a = verify_away(&away, "key.txt").code(2);
    assert!(stderr(&a).contains("record 0"), "{}", stderr(&a));
    assert!(!away.join("absent").exists());
}

#[test]
fn verify_with_another_labs_key_names_the_signature() {
    let lab = common::lab();
    let away = carried(&lab, "v3");
    let other = common::lab();
    common::plain(&other, "o1");
    std::fs::write(away.join("other.txt"), public_hex(&other)).unwrap();
    let a = verify_away(&away, "other.txt").code(2);
    assert!(stderr(&a).contains("signature"), "{}", stderr(&a));
}

#[test]
fn verify_flags_misuse() {
    for args in [
        &["verify", "--public-key", "k"][..],
        &["verify", "--records", "r"],
        &[
            "verify",
            "--public-key",
            "k",
            "--records",
            "r",
            "--study",
            "s",
        ],
        &["verify", "--records", "r", "--study", "s"],
    ] {
        Command::cargo_bin("ignorarium")
            .unwrap()
            .env("IGNORARIUM_HOME", "/nonexistent/home")
            .args(args)
            .assert()
            .code(2);
    }
}

#[test]
fn a_key_file_that_is_not_a_public_key_is_refused_without_echo() {
    let lab = common::lab();
    let away = carried(&lab, "v4");
    let private = std::fs::read(lab.home.root.join("keys/box.ed25519")).unwrap();
    assert_eq!(private.len(), 32);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("raw", private.clone()),
        ("short", b"abcd".to_vec()),
        ("long", b"ab".repeat(40)),
        ("not-hex", b"zq".repeat(32)),
        ("empty", Vec::new()),
    ];
    for (name, bytes) in cases {
        std::fs::write(away.join(name), &bytes).unwrap();
        let a = verify_away(&away, name).code(2);
        let err = stderr(&a);
        assert!(err.contains("public key"), "{name}: {err}");
        assert!(!err.contains(&hex::encode(&private)), "{name}: {err}");
        assert!(!err.contains(&hex::encode(&private[..4])), "{name}: {err}");
        assert!(
            !err.contains("zqzq") && !err.contains("abab"),
            "{name}: {err}"
        );
    }
    assert!(!away.join("absent").exists());
}

#[test]
fn a_public_key_with_white_space_around_it_is_read() {
    let lab = common::lab();
    let away = carried(&lab, "v5");
    std::fs::write(away.join("pad"), format!(" \n{}\r\n\n", public_hex(&lab))).unwrap();
    verify_away(&away, "pad").code(0);
}

/// The records of a finished study, a `done` record whose `by` is `by(hashes)`, then `tail`,
/// planted as `id`. Returns the seq of the `done` record.
fn plant_ended(
    lab: &common::Lab,
    id: &str,
    by: impl FnOnce(&[String]) -> Value,
    tail: &[(&str, Value)],
) -> usize {
    let hashes = common::plant(&lab.home, id, &common::finished(vec![common::arm_a()]));
    let done = json!({"end": "rows", "ended_at": "2026-11-15T00:00:00Z", "by": by(&hashes)});
    let mut rest = vec![("done", done)];
    rest.extend(tail.iter().map(|(k, b)| (*k, b.clone())));
    common::plant(&lab.home, id, &rest);
    hashes.len()
}

/// `plant_ended` with the `done` record met by record 2.
fn plant_done(lab: &common::Lab, id: &str, tail: &[(&str, Value)]) -> usize {
    plant_ended(lab, id, |h| json!({"seq": 2, "hash": h[2]}), tail)
}

/// A `stamp` body that covers the registration alone.
fn stamp_body() -> Value {
    json!({
        "file_sha256": "01".repeat(32), "reply_sha256": "a1".repeat(32), "authority": "CN=T",
        "stamped_at": "2099-01-01T00:00:00.000Z", "serial": "1", "policy": "1.2.3",
        "lines": { "register": true, "register_signature": true, "key": true, "head": null,
                   "head_signature": false },
        "checked": ignorarium::derived::STAMP_CHECKED,
    })
}

fn verify_study(lab: &common::Lab, id: &str) -> assert_cmd::assert::Assert {
    common::bin(lab).args(["verify", "--study", id]).assert()
}

#[test]
fn verify_fails_on_a_row_after_done() {
    let lab = common::lab();
    plant_done(&lab, "a1", &[("estimate", common::arm_a())]);
    let a = verify_study(&lab, "a1").code(1);
    assert!(
        stderr(&a).contains("follows the done record"),
        "{}",
        stderr(&a)
    );
}

#[test]
fn verify_fails_on_a_second_done() {
    let lab = common::lab();
    let again = json!({"end": "stop", "ended_at": "2026-11-15T00:00:01Z",
        "by": {"seq": 2, "hash": "ab".repeat(32)}});
    plant_done(&lab, "a2", &[("done", again)]);
    let a = verify_study(&lab, "a2").code(1);
    assert!(stderr(&a).contains("second done"), "{}", stderr(&a));
}

#[test]
fn verify_allows_stamp_and_opened_after_done() {
    let lab = common::lab();
    plant_done(
        &lab,
        "a3",
        &[("stamp", stamp_body()), ("opened", json!({}))],
    );
    let a = verify_study(&lab, "a3").code(0);
    let out = common::text(&a);
    assert!(
        out.contains("done: rows at 2026-11-15T00:00:00Z (record "),
        "{out}"
    );
}

/// Text that holds a carriage return, a terminal escape and a bidirectional control.
const HIDDEN: &str = "a\rerror: forged\u{1b}[2K\u{202e}b";

#[test]
fn verify_with_a_public_key_prints_no_raw_control_character() {
    let lab = common::lab();
    let key = keys::load_or_create(&lab.home).unwrap();
    let away = lab.root.join("away");
    std::fs::create_dir_all(&away).unwrap();
    std::fs::write(away.join("key.txt"), format!("{}\n", public_hex(&lab))).unwrap();
    let log = away.join("records.jsonl");
    let append = |kind: &str, body: Value| {
        let draft = ignorarium::records::RecordDraft::new(HIDDEN, kind, body);
        ignorarium::records::hash(&ignorarium::records::append(&log, &key, draft).unwrap())
    };
    let register = append("register", json!({}));
    let start = |binary: char, from: Option<char>| {
        json!({
            "session": "0123456789abcdef0123456789abcdef", "verb": "run", "pid": 1,
            "box_version": "0.0.0", "rules_sha256": "sha256:ab",
            "binary_sha256": common::fake_binary(binary),
            "started": "2026-11-15T00:00:00Z", "reason": from.map(|_| HIDDEN),
            "changed_from": from.map(common::fake_binary),
        })
    };
    append("session.start", start('1', None));
    append("session.start", start('2', Some('1')));
    let done = json!({"end": "stop", "ended_at": HIDDEN, "by": {"seq": 0, "hash": register}});
    append("done", done);
    append(HIDDEN, json!({}));
    let a = verify_away(&away, "key.txt").code(1);
    let (out, err) = (stdout(&a), stderr(&a));
    assert!(
        out.contains("binary changed at session 2: declared ("),
        "{out}"
    );
    assert!(err.contains("follows the done record"), "{err}");
    for text in [&out, &err] {
        let raw = |c: char| c != '\n' && (c.is_control() || c == '\u{202e}');
        assert!(!text.contains(raw), "{text:?}");
    }
    assert!(out.contains(r"a\rerror: forged\u{1b}[2K\u{202e}b"), "{out}");
}

#[test]
fn verify_fails_on_an_unreadable_stamp() {
    let lab = common::lab();
    let done = plant_done(&lab, "a6", &[("stamp", json!({"x": 1}))]);
    let a = verify_study(&lab, "a6").code(1);
    let want = format!(
        "study a6: record {}: the stamp record is not readable",
        done + 1
    );
    assert!(stderr(&a).contains(&want), "{}", stderr(&a));
}

#[test]
fn verify_fails_when_done_names_a_record_the_log_does_not_hold() {
    let lab = common::lab();
    /// The `by` of a done record, from the hashes of the records before it.
    type By = fn(&[String]) -> Value;
    let cases: [(&str, By); 3] = [
        ("a7", |h| json!({"seq": 2, "hash": h[1]})),
        ("a8", |h| json!({"seq": 999, "hash": h[2]})),
        // The done record itself, whose own hash it cannot hold.
        ("a9", |h| json!({"seq": h.len(), "hash": h[h.len() - 1]})),
    ];
    for (id, by) in cases {
        let done = plant_ended(&lab, id, by, &[]);
        let a = verify_study(&lab, id).code(1);
        let err = stderr(&a);
        let want = format!("study {id}: record {done}: the done record names no earlier record ");
        assert!(err.contains(&want), "{id}: {err}");
    }
}

#[test]
fn verify_says_when_a_study_has_no_done_record() {
    let lab = common::lab();
    common::plain(&lab, "a4");
    let a = verify_study(&lab, "a4").code(0);
    assert!(
        common::text(&a).contains("no done record\n"),
        "{}",
        common::text(&a)
    );
}

#[test]
fn report_after_done_still_verifies() {
    let lab = common::lab();
    let away = carried(&lab, "a5");
    common::bin(&lab).args(["report", "a5"]).assert().code(0);
    assert_eq!(common::records_of(&lab, "a5").pop().unwrap().kind, "opened");
    verify_study(&lab, "a5").code(0);
    std::fs::copy(
        lab.home.study_dir("a5").join("records.jsonl"),
        away.join("records.jsonl"),
    )
    .unwrap();
    verify_away(&away, "key.txt").code(0);
}

#[test]
fn seals_hold_the_stored_hash_and_signature_of_each_line() {
    let lab = common::lab();
    let dir = common::plain(&lab, "s9");
    common::bin(&lab)
        .current_dir(common::work(&lab, "s9"))
        .args(["run", "s9"])
        .assert()
        .code(0);
    let log = dir.join("records.jsonl");
    let key = keys::load(&lab.home).unwrap().unwrap().verifying_key();
    let seals = ignorarium::records::seals(&log, &key).unwrap();
    let stored: Vec<Value> = (std::fs::read_to_string(&log).unwrap().lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(seals.len(), stored.len());
    for (i, (s, l)) in seals.iter().zip(&stored).enumerate() {
        assert_eq!(s.seq, i as u64);
        assert_eq!(l["hash"], s.hash);
        assert_eq!(l["sig"], s.sig);
    }
    let none = ignorarium::records::seals(&dir.join("none"), &key);
    assert!(none.unwrap().is_empty());
}

// ---- basis ----

/// `common::confirmatory` with a claim about a mean, so four values take a basis. Its pilot has
/// not run in the box, so no simulation runs.
fn mean(t: String) -> String {
    common::confirmatory(t).replace(
        "statistic = { quantile = 0.5 }",
        "statistic = { mean = [-50.0, 50.0] }",
    )
}

/// An entry of kind `kind` for each value of `mean`; `source` is TOML text between quotes.
fn basis_toml(kind: &str, source: &str) -> String {
    [
        "question.hypotheses.H1.claim",
        "question.hypotheses.H1.power_at",
        "question.hypotheses.H1.statistic",
        "design.power",
    ]
    .iter()
    .map(|of| {
        format!(
            "\n[[basis]]\nof = \"{of}\"\nkind = \"{kind}\"\nsource = \"{source}\"\ndate = 2026-10-29\n"
        )
    })
    .collect()
}

/// `check`, `check --json` and `review` of `mean` with `entries`, whatever their exit codes.
fn basis_views(entries: &str) -> (Option<i32>, String, Value, String) {
    let (_d, home, spec) = setup(|t| mean(t) + entries);
    let text = bin(&home).arg("check").arg(&spec).assert();
    let json = (bin(&home).arg("check").arg(&spec).arg("--json")).assert();
    let page = bin(&home).arg("review").arg(&spec).assert();
    let code = text.get_output().status.code();
    (code, stdout(&text), json_out(&json), stdout(&page))
}

fn basis_warnings(v: &Value) -> usize {
    let d = v["diagnostics"].as_array().unwrap();
    d.iter().filter(|d| d["code"] == "W-BAS-001").count()
}

#[test]
fn check_warns_and_counts_absent_and_none_apart() {
    let none = basis_toml("none", "");
    let argument = basis_toml("argument", "A reason.");
    for (entries, warnings, line) in [
        ("", 4, "basis: 4 values, 0 none, 4 absent"),
        (none.as_str(), 4, "basis: 4 values, 4 none, 0 absent"),
        (argument.as_str(), 0, "basis: 4 values, 0 none, 0 absent"),
    ] {
        let (_, text, v, _) = basis_views(entries);
        assert_eq!(basis_warnings(&v), warnings, "{line}");
        assert!(text.contains(&format!("\n{line}\nspec: ")), "{text}");
    }
}

#[test]
fn the_basis_changes_no_exit_code() {
    let codes = [
        String::new(),
        basis_toml("none", ""),
        basis_toml("argument", "A reason."),
    ]
    .map(|entries| basis_views(&entries).0);
    assert_eq!(codes[0], codes[1]);
    assert_eq!(codes[0], codes[2]);
}

#[test]
fn check_json_holds_each_basis_as_written() {
    let (_, _, v, _) = basis_views(&basis_toml("none", ""));
    assert_eq!(v["basis"]["none"], 4);
    assert_eq!(v["basis"]["absent"], 0);
    assert_eq!(
        v["basis"]["values"][0],
        json!({
            "path": "question.hypotheses.H1.claim",
            "entry": { "kind": "none", "source": "", "date": "2026-10-29" },
        })
    );
}

#[test]
fn an_exploratory_plan_lists_its_basis_and_prints_no_line() {
    let (_d, home, spec) = setup(|t| t);
    let out = check_out(&home, &spec, 0);
    assert!(!out.contains("basis:"), "{out}");
    let v = check_json(&home, &spec, 0);
    assert_eq!(
        v["basis"],
        json!({ "none": 0, "absent": 1, "values": [{ "path": "design.power", "entry": null }] })
    );
    let page = stdout(&bin(&home).arg("review").arg(&spec).assert().code(0));
    assert!(
        page.contains("\n## Basis\n\n- design.power = 0.8: no basis\n"),
        "{page}"
    );
}

#[test]
fn review_prints_each_basis_beside_its_value() {
    let (_, _, _, page) = basis_views(&basis_toml("argument", "A reason."));
    let line = "\n- question.hypotheses.H1.claim = below 0.0: argument, 2026-10-29. A reason.\n";
    assert!(page.contains(line), "{page}");
    let place = |title: &str| page.find(title).unwrap();
    assert!(place("\n## Power\n") < place("\n## Basis\n"));
    assert!(place("\n## Basis\n") < place("\n## Claim label\n"));
    let (_, _, _, page) = basis_views(&basis_toml("none", ""));
    let bare = "\n- question.hypotheses.H1.power_at = -20.0: none, 2026-10-29\n";
    assert!(page.contains(bare), "{page}");
}

#[test]
fn a_flagged_source_is_never_printed() {
    let t = token();
    let (_d, home, spec) = setup(|s| mean(s) + &basis_toml("argument", &format!("key {t}")));
    for args in [vec!["check"], vec!["check", "--json"], vec!["review"]] {
        let a = bin(&home).args(&args).arg(&spec).assert().code(1);
        let out = stdout(&a);
        assert!(!out.contains(&t), "{args:?}: {out}");
        assert!(!stderr(&a).contains(&t), "{args:?}");
        if args[0] == "review" {
            assert!(out.contains("2026-10-29. (withheld: E-SEC-001)"), "{out}");
        }
    }
}

#[test]
fn a_source_with_a_line_break_stays_on_one_line() {
    let (_, _, _, page) = basis_views(&basis_toml("argument", "a\\nb"));
    assert!(page.contains("2026-10-29. a\\nb\n"), "{page}");
}

#[test]
fn an_ill_formed_entry_fails_the_check() {
    let (_dir, home, spec) = setup(|t| {
        format!(
            "{t}\n[[basis]]\nof = \"design.powr\"\nkind = \"argument\"\nsource = \"A reason.\"\ndate = 2026-10-29\n"
        )
    });
    let a = bin(&home).arg("check").arg(&spec).assert().code(1);
    assert!(stdout(&a).contains("error[E-BAS-001]"), "{}", stdout(&a));
}

/// A box that holds the finished `pilot` of `arms`, and `plan` as a spec file beside it.
fn borrowing(arms: common::Arms, plan: impl Fn(&Path) -> Value) -> (TempDir, PathBuf, PathBuf) {
    let (dir, home, _) = setup(|t| t);
    common::Lender::of(arms).plant(&Home::open_at(&home).unwrap());
    let study = dir.path().join("study");
    std::fs::create_dir(&study).unwrap();
    let spec = study.join("spec.toml");
    std::fs::write(&spec, toml::to_string(&plan(&study)).unwrap()).unwrap();
    (dir, home, spec)
}

/// The base plan of the consequence tests: 40 and 45 confirmation clusters over `EVEN`.
fn even(dir: &Path) -> Value {
    common::borrower(dir, common::EVEN, 3, &[40, 45], 0)
}

/// The text of section `title` of the review page of `spec`.
fn section(home: &Path, spec: &Path, title: &str) -> String {
    let page = stdout(&bin(home).arg("review").arg(spec).assert());
    let from = page.split_once(&format!("\n## {title}\n\n"));
    let (_, rest) = from.unwrap_or_else(|| panic!("no section {title}: {page}"));
    rest.split("\n## ").next().unwrap().to_string()
}

/// `x` cut to two decimals, as the page prints a power.
fn cut(x: &Value) -> String {
    let hundredths = (x.as_f64().unwrap() * 100.0 + 1e-9).floor() as u32;
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

#[test]
fn check_json_holds_a_consequence_per_power_and_the_schema_names_it() {
    let (_d, home, spec) = borrowing(common::EVEN, even);
    let v = check_json(&home, &spec, 1);
    let c = &v["power"][0]["consequence"];
    assert_eq!(c["per_group"]["target"], json!(0.8f64.powf(0.5)));
    assert_eq!(c["per_group"]["groups"][0]["stratum"], "code");
    assert_eq!(c["at_lender"][0]["pick"], "arm-a");
    let g = &c["at_lender"][0]["groups"][1];
    assert_eq!(
        (&g["stratum"], &g["pooled"]),
        (&json!("article"), &json!(false))
    );
    assert_eq!((&g["clusters"], &g["mean"]["at"]), (&json!(4), &json!(1.0)));
    assert_eq!(c["at_lender"][0]["power"]["at"], json!(0.0));
    // The schema asks for each key: an output without one is refused.
    for (at, key) in [
        ("/power/0", "consequence"),
        ("/power/0/consequence", "per_group"),
        ("/power/0/consequence", "at_lender"),
        ("/power/0/consequence", "range"),
        ("/power/0/consequence", "spread"),
        ("/power/0/consequence", "margin"),
        ("/power/0/consequence", "selection"),
        ("/power/0/consequence/at_lender/0/power", "low"),
    ] {
        let mut cut = v.clone();
        cut.pointer_mut(at)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key)
            .unwrap();
        assert!(
            !common::schema::errors_of("check", 1, &cut).is_empty(),
            "{at}/{key}"
        );
    }
    let mut left = v.clone();
    left["power"][0]["consequence"]["per_group"]["groups"][0]["power"] =
        json!({ "left_out": "why" });
    common::schema::valid("check", &left);
}

#[test]
fn check_text_prints_no_consequence() {
    let (_d, home, spec) = borrowing(common::EVEN, even);
    let out = stdout(&bin(&home).arg("check").arg(&spec).assert());
    assert!(out.contains("spec: sha256:"), "{out}");
    assert!(
        !out.contains("onsequence") && !out.contains("lender"),
        "{out}"
    );
}

#[test]
fn an_exploratory_plan_and_a_failed_floor_have_no_consequence() {
    let (_d, home, spec) = setup(|t| t);
    assert_eq!(check_json(&home, &spec, 0)["power"], json!([]));
    assert_eq!(section(&home, &spec, "Consequences"), "- none\n");
    // The z floor asks for 12 clusters per stratum.
    let few = |dir: &Path| common::borrower(dir, common::EVEN, 3, &[5, 5], 0);
    let (_d, home, spec) = borrowing(common::EVEN, few);
    assert_eq!(check_json(&home, &spec, 1)["power"], json!([]));
    assert_eq!(section(&home, &spec, "Consequences"), "- none\n");
}

#[test]
fn review_prints_the_consequences_after_the_power() {
    let (_d, home, spec) = borrowing(common::EVEN, even);
    let p = check_json(&home, &spec, 1)["power"][0].clone();
    let c = &p["consequence"];
    let each = |i: usize| cut(&c["per_group"]["groups"][i]["power"]);
    let a = &c["at_lender"][0]["power"];
    let want = [
        "- H1:".to_string(),
        format!(
            "  - Power per stratum, target 0.8944 each: code {}, article {}.",
            each(0),
            each(1)
        ),
        format!(
            "  - At the lender's estimate, arm-a as the pick: power 0.00; {} with every mean at its low end, 0.00 at its high end; the target is 0.80. Mean, 95% interval: code -3 [-4.591, -1.409], 4 clusters; article 1 [-0.5912, 2.591], 4 clusters.",
            cut(&a["low"])
        ),
    ];
    let page = section(&home, &spec, "Consequences");
    assert!(page.starts_with(&(want.join("\n") + "\n")), "{page}");
    let whole = stdout(&bin(&home).arg("review").arg(&spec).assert());
    let at = |title: &str| whole.find(&format!("\n## {title}\n")).unwrap();
    assert!(at("Power") < at("Consequences") && at("Consequences") < at("Basis"));
    // One pooled group, and a contrast that names no pick.
    let near = |t: String| common::confirmatory(t).replace("power_at = -20.0", "power_at = -3.0");
    let (_d, home, spec) = setup(near);
    common::pilot(&Home::open_at(&home).unwrap(), vec![common::arm_a()]);
    let page = section(&home, &spec, "Consequences");
    for want in [
        "- H1:\n  - Power in the pooled group 0.64, target 0.80.\n  - At the lender's estimate: power ",
        ". Mean, 95% interval: the pooled group 1 [",
    ] {
        assert!(page.contains(want), "{want}: {page}");
    }
    // One stratum, whose estimate comes from the pooled group.
    let pooled = |t: String| near(t).replace("strata = []", "strata = [\"fiction\"]");
    std::fs::write(&spec, pooled(std::fs::read_to_string(TEMPLATE).unwrap())).unwrap();
    let power = cut(&check_json(&home, &spec, 1)["power"][0]["power"]);
    let page = section(&home, &spec, "Consequences");
    let line = format!("  - Power in fiction {power}, target 0.80.\n");
    assert!(page.contains(&line), "{page}");
    assert!(
        page.contains("], 4 clusters, from the pooled estimate."),
        "{page}"
    );
}

#[test]
fn an_unsafe_name_prints_as_name() {
    let arms: common::Arms = &[("Bad Name", common::EVEN[0].1), common::EVEN[1]];
    let plan = |dir: &Path| common::borrower(dir, arms, 3, &[40, 45], 0);
    let (_d, home, spec) = borrowing(arms, plan);
    let c = check_json(&home, &spec, 1)["power"][0]["consequence"].to_string();
    let page = section(&home, &spec, "Consequences");
    for text in [c, page] {
        assert!(
            text.contains("<name>") && !text.contains("Bad Name"),
            "{text}"
        );
    }
}

#[test]
fn review_prints_the_range_rows_and_the_spread() {
    let (_d, home, spec) = borrowing(common::EVEN, even);
    let c = check_json(&home, &spec, 1)["power"][0]["consequence"].clone();
    let size = |row: usize, i: usize| c["range"]["rows"][row]["groups"][i]["size"].clone();
    let s = &c["spread"][0]["sizes"]["clusters"];
    let page = section(&home, &spec, "Consequences");
    for want in [
        format!(
            "  - Range [-4, 4], 4 above the margin and 4 below: {} clusters in code, {} in article; clips 0 of 16 lender values in code, 0 of 16 in article.\n",
            size(0, 0),
            size(0, 1)
        ),
        format!(
            "  - Range [-2, 2], 2 above the margin and 2 below: {} clusters in code, {} in article; clips 4 of 16 lender values in code, 0 of 16 in article. This range clips; the spread would be smaller after a refit.\n",
            size(2, 0),
            size(2, 1)
        ),
        format!(
            "  - Spread in code: sd and icc from arm-a (4 clusters). icc 0 [0, 0.8758]; sd of a cluster mean 1 [0.5665, 3.729]; clusters needed at the low end, the estimate and the high end: {}, {}, {}.\n",
            s["low"], s["at"], s["high"]
        ),
    ] {
        assert!(page.contains(&want), "{want}{page}");
    }
    // Two margins at different distances, a declared range that clips, no pick, one stratum
    // from the pooled estimate.
    let edit = |dir: &Path| {
        let mut plan = common::borrower(dir, &common::EVEN[..1], 3, &[40], 0);
        plan["design"]["confirmation"]["conditions"] = json!(["selected", "arm-a"]);
        let h = &mut plan["question"]["hypotheses"][0];
        h["claim"] = json!({ "within": [-1.0, 1.0] });
        h["power_at"] = json!(0.0);
        h["statistic"] = json!({ "mean": [-3.0, 5.0] });
        h["contrast"] = json!({ "arm-a": 1.0 });
        plan
    };
    let (_d, home, spec) = borrowing(common::EVEN, edit);
    let page = section(&home, &spec, "Consequences");
    for want in [
        "  - Range [-3, 5], 4 above the upper margin and 2 below the lower margin: ",
        "; clips 4 of 8 lender values in code. The gate's spread is that of the clipped values.\n",
        "  - Spread in code: sd and icc from 4 clusters. icc ",
    ] {
        assert!(page.contains(want), "{want}{page}");
    }
    // A quantile claim whose sd and icc come from two arms, the pooled group.
    let edit = |dir: &Path| {
        let mut plan = even(dir);
        let h = &mut plan["question"]["hypotheses"][0];
        h["statistic"] = json!({ "quantile": 0.5 });
        h["strata"] = json!([]);
        plan
    };
    let (dir, home, _) = setup(|t| t);
    let mut lender = common::Lender::of(common::EVEN);
    for e in lender.estimates() {
        let a = e["hypothesis"] == "A";
        (e["var"], e["icc"]) = if a {
            (json!(9.0), json!(0.1))
        } else {
            (json!(1.0), json!(0.4))
        };
    }
    lender.plant(&Home::open_at(&home).unwrap());
    let spec = dir.path().join("spec.toml");
    std::fs::write(&spec, toml::to_string(&edit(dir.path())).unwrap()).unwrap();
    let page = section(&home, &spec, "Consequences");
    let want = "  - Spread in the pooled group: sd from arm-a (8 clusters), icc from arm-b (8 clusters).\n";
    assert!(page.contains(want), "{page}");
    assert!(!page.contains("Range"), "{page}");
}

/// `even` with a claim of 0.5 whose data entry names `hypothesis` of study `control`.
fn against_control(dir: &Path, hypothesis: &str) -> Value {
    let mut plan = even(dir);
    plan["question"]["hypotheses"][0]["claim"] = json!({ "below": 0.5 });
    plan["basis"] = json!([{
        "of": "question.hypotheses.H1.claim", "kind": "data", "source": "A measured cost.",
        "date": "2026-10-29", "from": "control", "hypothesis": hypothesis,
    }]);
    plan
}

#[test]
fn both_prints_show_the_margin_as_a_share_and_a_reason_changes_no_exit_code() {
    let (_d, home, spec) = borrowing(common::EVEN, |dir| against_control(dir, "H1"));
    let why = "Waits on study control, which is not registered";
    let before = check_json(&home, &spec, 0);
    let margin = |v: &Value| v["power"][0]["consequence"]["margin"].clone();
    assert_eq!(margin(&before), json!({ "left_out": format!("{why}.") }));
    let line = format!("  - The margin as a share of the control's cost: not shown ({why}).\n");
    let page = section(&home, &spec, "Consequences");
    assert!(page.contains(&line), "{page}");

    let cost = |stratum: &str| {
        let mut e = common::estimate(&[("arm-a", 1.0, json!({}))], stratum, 4.0, Some(0.1));
        e["key"]["paired"] = json!("difference");
        e
    };
    let bodies = common::finished(vec![cost("code"), cost("")]);
    common::plant(&Home::open_at(&home).unwrap(), "control", &bodies);
    // `check_json` asserts the same exit code.
    let after = check_json(&home, &spec, 0);
    assert_eq!(after["diagnostics"], before["diagnostics"]);
    assert_eq!(margin(&after)[0]["groups"][1]["cost"]["share"], json!(0.5));
    let page = section(&home, &spec, "Consequences");
    let line = "  - Margin 0.5: 0.5 of the control's cost in code (cost 1, 4 clusters), 0.5 in article (cost 1, 4 clusters, from the pooled estimate).\n";
    assert!(page.contains(line), "{page}");
}

#[test]
fn both_prints_show_the_study_a_data_entry_names() {
    let data = |hypothesis: &str| {
        let keys =
            format!("date = 2026-10-29\nfrom = \"control\"\nhypothesis = \"{hypothesis}\"\n");
        basis_toml("data", "A cost.").replace("date = 2026-10-29\n", &keys)
    };
    let (_, _, v, page) = basis_views(&data("H1"));
    let entry = &v["basis"]["values"][0]["entry"];
    assert_eq!(
        (&entry["from"], &entry["hypothesis"]),
        (&json!("control"), &json!("H1"))
    );
    let line = ": data, 2026-10-29. A cost. Data: study control, hypothesis H1.\n";
    assert!(page.contains(line), "{page}");
    // An entry without the keys has none in the JSON.
    let (_, _, v, _) = basis_views(&basis_toml("argument", "A reason."));
    let entry = v["basis"]["values"][0]["entry"].as_object().unwrap();
    assert_eq!(entry.len(), 3, "{entry:?}");

    let t = token();
    let (_, text, v, page) = basis_views(&data(&t));
    for out in [text, v.to_string(), page.clone()] {
        assert!(!out.contains(&t), "{out}");
    }
    assert!(page.contains("hypothesis (withheld: E-SEC-001)."), "{page}");
}

#[test]
fn review_prints_the_selection_forecast() {
    let (_d, home, spec) = borrowing(common::EVEN, even);
    let c = check_json(&home, &spec, 1)["power"][0]["consequence"].clone();
    let passes = |rule: usize| cut(&c["selection"]["rules"][rule]["passes"]);
    let want = format!(
        "  - Selection forecast, 10000 resamples of the lender's clusters (code: 3 of 4, 2 units each, the plan takes 2; article: 3 of 4, 2 units each, the plan takes 2):
    - best-mean picks arm-a 1.00, arm-b 0.00; its pick passes with chance {}.
    - worst-stratum picks arm-a 0.00, arm-b 1.00; its pick passes with chance {}. The plan cannot ask for this rule.
    - The same lender values choose the pick and give its chance, so both chances lean high.\n",
        passes(0),
        passes(1)
    );
    let page = section(&home, &spec, "Consequences");
    assert!(page.contains(&want), "{want}{page}");
    let quantile = |dir: &Path| {
        let mut plan = even(dir);
        plan["question"]["hypotheses"][0]["statistic"] = json!({ "quantile": 0.5 });
        plan
    };
    let (_d, home, spec) = borrowing(common::EVEN, quantile);
    let page = section(&home, &spec, "Consequences");
    let want = "  - Selection forecast: not shown (The claim is not on a mean, so the gate reads no unit values).\n";
    assert!(page.contains(want), "{page}");
}

#[test]
fn a_pooling_rule_warns_and_changes_no_exit_code() {
    // The claim against 0.5 passes the power gate, so the plan has warnings alone.
    let (_d, home, spec) = borrowing(common::EVEN, |dir| against_control(dir, "H1"));
    let out = check_out(&home, &spec, 0);
    assert!(out.contains("warning[W-SEL-001]"), "{out}");
}
