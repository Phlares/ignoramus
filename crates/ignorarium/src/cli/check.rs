//! `check`: load a spec, run every rule, and report. Shared with `review`.
use super::exit::Code;
use super::{CliError, Ctx, Done, Run, out};
use crate::derived::{Alpha, Carried, Register};
use crate::diag::{Diagnostic, Severity, printable, render_human};
use crate::estimate::{self, Estimate, defaults_json, estimate};
use crate::family;
use crate::home::Home;
use crate::identity;
use crate::inputs;
use crate::keys;
use crate::machine::Machine;
use crate::planlog::store::{PlanLog, PlanLogOnce};
use crate::prior::{PriorError, PriorUse};
use crate::records;
use crate::rules::{self, BasisValue, BoxRecords, CheckCtx, ReadOnce, safe_key};
use crate::schedule::{self, Child, Row, SPAWN_STAGE};
use crate::spec::{self, LoadError, model::Spec};
use crate::store::Store;
use crate::stream::{self, Log, LogName, Next, StreamError};
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Everything a check finds about one spec file.
pub struct Assessed {
    /// The study root the checks read from.
    pub root: PathBuf,
    /// Hash of the author's file, never of the defaulted value.
    pub hash: String,
    /// The spec with defaults filled.
    pub value: Value,
    pub filled: Vec<(String, Value)>,
    pub diags: Vec<Diagnostic>,
    /// The studies outside its family that a root's members wait on, once each.
    pub member_waits: Vec<String>,
    /// Present only when the plan has no errors.
    pub estimate: Option<Estimate>,
    /// `(path, (exact, normalized) SHA-256)` of each input, read once here; `None`
    /// when the file is absent or its path is unsafe. `register` stores these.
    pub input_hashes: inputs::InputHashes,
    /// What the rules read, the box's records among them; `register` resolves from it.
    pub ctx: CheckCtx,
    /// For a confirmatory plan, the slot and level the stream would give it now.
    pub stream: Option<Alpha>,
    /// For a confirmatory plan in the plan log, the plan stream's slots left and reserved.
    pub room: Option<Room>,
    /// For a root, its members and the plan stream's room; for a member of a registered family,
    /// its root and whether its slot is reserved.
    pub family_line: Option<String>,
    /// The passed determinism check the plan takes from a study that ran its code; `register`
    /// freezes it.
    pub carried: Option<Carried>,
    /// For a plan that declares `pins.deterministic` and has an estimate, the recheck copies
    /// its schedule holds.
    pub rechecks: Option<usize>,
    /// For a plan with an estimate and a declared child, its derivative set.
    pub derivative: Option<DerivativeSet>,
}

/// The children a plan's triggers declare, as `check` shows them.
pub struct DerivativeSet {
    /// Each child in declared order, with the rows the schedule holds for it.
    pub children: Vec<(Child, u64)>,
    /// The estimate of every child row: the most the children can cost.
    pub cost: Estimate,
}

impl DerivativeSet {
    /// `None` when `spec` declares no child; `rows` is its schedule.
    fn of(spec: &Spec, machine: &Machine, rows: &[Row]) -> Option<DerivativeSet> {
        let children = schedule::children(spec);
        if children.is_empty() {
            return None;
        }
        let spawned: Vec<Row> = (rows.iter())
            .filter(|r| r.stage == SPAWN_STAGE)
            .cloned()
            .collect();
        let with_rows = |c: Child| {
            let n = spawned.iter().filter(|r| r.condition == c.id).count() as u64;
            (c, n)
        };
        Some(DerivativeSet {
            children: children.into_iter().map(with_rows).collect(),
            cost: estimate(spec, machine, &spawned),
        })
    }

    /// W-MUT-002 when a run where every trigger fires would skip a child for the budget.
    fn over_budget(&self, spec: &Spec, machine: &Machine, rows: &[Row]) -> Option<Diagnostic> {
        let ids: Vec<&str> = self.children.iter().map(|(c, _)| c.id.as_str()).collect();
        let admitted = estimate::admitted(spec, machine, rows, &ids);
        let skipped: Vec<&str> = (ids.into_iter())
            .filter(|id| !admitted.contains(id))
            .collect();
        if skipped.is_empty() {
            return None;
        }
        let detail = format!(
            "A run where every trigger fires skips {}.",
            printable(&skipped.join(", "))
        );
        Some(rules::raised(
            "W-MUT-002",
            "mutations.triggers".into(),
            Some(&detail),
        ))
    }
}

/// The plan stream as `check` shows it: the slots no study has opened, and the slots reserved
/// for family members not yet registered.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Room {
    pub slots_left: u64,
    pub reserved: u64,
}

impl Room {
    /// The room of the plan stream that gives `stream` to study `id`; `None` for the test
    /// stream, which never runs out, and when the box records cannot be read, which E-STR-001
    /// reports. A member's own slot is not reserved against it.
    fn of(stream: &Alpha, records: &dyn BoxRecords, id: &str) -> Option<Room> {
        if stream.log != LogName::Plan.as_str() {
            return None;
        }
        Some(Room {
            slots_left: (stream::M + 1).saturating_sub(stream.slot),
            reserved: family::keep(&records.unopened().ok()?, id, 0),
        })
    }
}

impl Assessed {
    pub fn has_errors(&self) -> bool {
        self.diags.iter().any(|d| d.severity == Severity::Error)
    }

    /// The paths of the values that wait on a study that has not finished.
    pub fn pending(&self) -> Vec<&str> {
        self.diags
            .iter()
            .filter(|d| d.code == rules::PENDING)
            .map(|d| d.path.as_str())
            .collect()
    }

    /// `Refused` with an error, `Pending` with no error and a value pending, else `Done`.
    pub fn exit_code(&self) -> Code {
        if self.has_errors() {
            Code::Refused
        } else if !self.pending().is_empty() {
            Code::Pending
        } else {
            Code::Done
        }
    }
}

/// A plan log that cannot be opened: every lookup fails, so the rules refuse.
struct Unreadable(String);

impl PriorUse for Unreadable {
    fn used_where(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(u64) -> bool,
    ) -> Result<Option<String>, PriorError> {
        Err(PriorError(self.0.clone()))
    }
}

/// The records of the box in `home`. `key` is the box key, or why it cannot be read.
/// A study with no log needs no key; a log that no key can verify cannot be trusted.
/// The register records are read once, so every answer of one reader agrees.
pub struct HomeRecords {
    pub home: Home,
    pub key: Result<Option<VerifyingKey>, String>,
    registers: std::cell::OnceCell<Result<Vec<(String, Register)>, String>>,
}

impl BoxRecords for HomeRecords {
    /// A study is registered when its log holds a `register` record. An id that is not a
    /// study id names no study, and no path is built from it. Only a log that does not exist
    /// means "not registered": any other fault, and a record of another study in the log,
    /// is an error.
    fn study(&self, id: &str) -> Result<Option<Vec<records::Record>>, String> {
        if !rules::is_study_id(id) {
            return Ok(None);
        }
        let log = self.home.study_dir(id).join("records.jsonl");
        let Some(key) = self.key_for(&log)? else {
            return Ok(None);
        };
        let all = (records::read_log(&log, key).map_err(|e| e.to_string())?).restored();
        if let Some(r) = all.iter().find(|r| r.study != id) {
            return Err(format!("record {} belongs to study {}", r.seq, r.study));
        }
        let registered = all.iter().any(|r| Register::of(r).is_some());
        Ok(registered.then_some(all))
    }

    /// The `spec.toml` that `register` stored in the study's folder. Only a file that does
    /// not exist means "none"; any other fault is an error.
    fn spec(&self, id: &str) -> Result<Option<Vec<u8>>, String> {
        if !rules::is_study_id(id) {
            return Ok(None);
        }
        match std::fs::read(self.home.study_dir(id).join("spec.toml")) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// A stream with no log is empty and needs no key. Each slot a signed `register` record
    /// of the box names must be in the stream, so a stream log that was moved, cut or rolled
    /// back is an error, never a fresh budget. The register records are read first: a slot
    /// opens before its record is written, so a stream read after them holds every slot they
    /// name, even while another study registers.
    fn stream_next(&self, log: &str) -> Result<Next, String> {
        let name = LogName::parse(log).map_err(|e| e.to_string())?;
        let held = self.held()?;
        let stream = Log::of(&self.home, name);
        let all = match self.key_for(stream.path())? {
            None => vec![],
            Some(key) => records::read_all(stream.path(), key)
                .map_err(|e| StreamError::from(e).to_string())?,
        };
        stream::next_of(name, &all, &held).map_err(|e| e.to_string())
    }

    fn stream_closed(&self, log: &str, study: &str, slot: u64) -> Result<bool, String> {
        self.stream_closed_at(log, study, slot).map(|t| t.is_some())
    }

    fn locked_members(&self) -> Result<Vec<String>, String> {
        let registers = self.registers()?;
        Ok(members(registers.iter().map(|(_, r)| r))
            .map(|m| m.id.clone())
            .collect())
    }

    /// Only a root that holds a plan slot reserves: the test stream never runs out.
    fn unopened(&self) -> Result<Vec<String>, String> {
        let registers = self.registers()?;
        let plan = |r: &&Register| {
            r.alpha
                .as_ref()
                .is_some_and(|a| a.log == LogName::Plan.as_str())
        };
        Ok(members(registers.iter().map(|(_, r)| r).filter(plan))
            .filter(|m| registers.iter().all(|(id, _)| *id != m.id))
            .map(|m| m.id.clone())
            .collect())
    }

    /// The register records first, then the leaves of each log: a root writes its family leaf
    /// before its record, so the leaves read after a root's record hold its family leaf.
    fn family_of(&self, study: &str) -> Result<Option<family::Found>, String> {
        let registers = self.registers()?;
        let mut logs = vec![];
        for name in [LogName::Plan, LogName::Test] {
            let dir = self.home.root.join(name.as_str());
            let leaves = match dir.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
                Err(e) => return Err(format!("{}: {e}", name.as_str())),
                Ok(_) => PlanLog::open(&dir)
                    .and_then(|log| log.leaves())
                    .map_err(|e| format!("{}: {e}", name.as_str()))?,
            };
            logs.push((name.as_str(), leaves));
        }
        family::find(registers, &logs, study)
    }
}

/// Every member the locks of `registers` list.
fn members<'a>(
    registers: impl Iterator<Item = &'a Register>,
) -> impl Iterator<Item = &'a crate::family::Member> {
    registers
        .filter_map(|r| r.family.as_ref())
        .flat_map(|lock| &lock.members)
}

impl HomeRecords {
    /// The records of the box in `home`; `key` is its key, or why it cannot be read.
    pub fn new(home: Home, key: Result<Option<VerifyingKey>, String>) -> HomeRecords {
        HomeRecords {
            home,
            key,
            registers: Default::default(),
        }
    }

    /// The close time of slot `slot` of log `log` when `study` held it and it is closed. A log
    /// that does not exist gives `None`.
    pub fn stream_closed_at(
        &self,
        log: &str,
        study: &str,
        slot: u64,
    ) -> Result<Option<String>, String> {
        let name = LogName::parse(log).map_err(|e| e.to_string())?;
        let stream = Log::of(&self.home, name);
        match self.key_for(stream.path())? {
            None => Ok(None),
            Some(key) => stream
                .closed_at(key, study, slot)
                .map_err(|e| e.to_string()),
        }
    }

    /// The records of the box in `home`, whose key is `key`.
    pub fn signed(home: &Home, key: &SigningKey) -> HomeRecords {
        HomeRecords::new(home.clone(), Ok(Some(key.verifying_key())))
    }

    /// Refuses when a study of the box states a record format this box does not read (0036),
    /// and names the study. A plan is checked against every study of the box, so one that
    /// cannot be read stops the check even when no rule asks about it. Any other fault, of a
    /// log or of the folder that lists them, stays with the rule that needs the log.
    pub(crate) fn newer_format(&self) -> Result<(), String> {
        for (id, log) in records::logs(&self.home).unwrap_or_default() {
            let Ok(Some(key)) = self.key_for(&log) else {
                continue;
            };
            if let Err(e @ records::VerifyError::Format { .. }) = records::first(&log, key) {
                return Err(format!("study {id}: {e}"));
            }
        }
        Ok(())
    }

    /// `read_registers`, read the first time it is asked for.
    fn registers(&self) -> Result<&[(String, Register)], String> {
        let read = self.registers.get_or_init(|| self.read_registers());
        read.as_deref().map_err(Clone::clone)
    }

    /// The `register` record that opens each study's log, by study. Only that first line is
    /// read and checked.
    fn read_registers(&self) -> Result<Vec<(String, Register)>, String> {
        let mut out = Vec::new();
        for (id, log) in records::logs(&self.home).map_err(|e| e.to_string())? {
            let fault = |e: String| format!("study {id}: {e}");
            let Some(key) = self.key_for(&log).map_err(fault)? else {
                continue;
            };
            let first = records::first(&log, key).map_err(|e| fault(e.to_string()))?;
            if let Some(r) = first
                && let Some(reg) = Register::of(&r)
            {
                out.push((r.study, reg));
            }
        }
        Ok(out)
    }

    /// The stream slot each study of the box holds, by study.
    fn held(&self) -> Result<Vec<(String, Alpha)>, String> {
        let registers = self.registers()?.iter();
        Ok(registers
            .filter_map(|(id, r)| Some((id.clone(), r.alpha.clone()?)))
            .collect())
    }

    /// The key that verifies the log at `path`; `None` when there is no log. Only a log that
    /// does not exist needs no key: any other fault is an error.
    fn key_for(&self, path: &Path) -> Result<Option<&VerifyingKey>, String> {
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
            Ok(_) => {}
        }
        match &self.key {
            Err(e) => Err(e.clone()),
            Ok(None) => Err("the box key is missing".into()),
            Ok(Some(key)) => Ok(Some(key)),
        }
    }
}

pub fn assess(ctx: &Ctx, spec_path: &Path) -> Result<Assessed, CliError> {
    let home = ctx.home()?;
    let shown = spec_path.display();
    let raw = spec::load(spec_path).map_err(|e| match e {
        LoadError::Io(_) => CliError::usage(format!("{shown}: {e}")),
        _ => CliError::refuse(format!("{shown}: {e}")),
    })?;
    let machine = crate::machine::load(&home.root).map_err(|e| CliError::usage(e.to_string()))?;
    let prior: Box<dyn PriorUse> = match PlanLog::open(&home.root.join("planlog")) {
        Ok(log) => Box::new(PlanLogOnce::new(log)),
        Err(e) => Box::new(Unreadable(e.to_string())),
    };
    let key = keys::load(home)
        .map(|k| k.map(|k| k.verifying_key()))
        .map_err(|e| e.to_string());
    let records = HomeRecords::new(home.clone(), key);
    records.newer_format().map_err(CliError::usage)?;
    // Not opened: a check writes nothing, and `meta` reads a missing folder as empty.
    let store = Store {
        root: home.root.join("store"),
    };
    let root = inputs::study_root(spec_path);
    let mut cc = CheckCtx {
        members: family::load(&root, &raw.value, &store),
        root,
        prior,
        machine_max_level: machine.max_level,
        spec_text: raw.text,
        records: Box::new(ReadOnce::new(records)),
        store,
        spec_hash: spec::hash_bytes(&raw.hash)
            .ok_or_else(|| CliError::usage(format!("{shown}: the spec hash is malformed")))?,
        gates: Default::default(),
        payload: Default::default(),
        family_ids: vec![],
    };
    let (value, filled, mut diags) = rules::check_all(&raw.value, rules::builtin(), &cc);
    let root_id = raw.value.pointer("/study/id").and_then(Value::as_str);
    let root_id = root_id.unwrap_or_default();
    let (members, member_waits) = family::check(&mut cc, root_id);
    diags.extend(members);
    let stream = rules::granted(&value, &cc).ok().flatten();
    let mut a = Assessed {
        root: cc.root.clone(),
        hash: raw.hash,
        input_hashes: inputs::spec_hashes(&cc.store, &cc.root, &value),
        filled,
        diags,
        member_waits,
        estimate: None,
        room: (stream.as_ref()).and_then(|s| Room::of(s, cc.records.as_ref(), root_id)),
        family_line: None,
        stream,
        carried: rules::carried(&value, &cc),
        rechecks: None,
        derivative: None,
        value,
        ctx: cc,
    };
    a.family_line = family_line(&a.value, a.room.as_ref(), a.ctx.records.as_ref());
    if !a.has_errors() {
        match schedule::of_value(&a.value, &a.hash, a.carried.is_some()) {
            Some((s, rows)) => {
                let copies = rows.iter().filter(|r| r.recheck_of.is_some()).count();
                a.rechecks = s.pins.deterministic.then_some(copies);
                a.estimate = Some(estimate(&s, &machine, &rows));
                a.derivative = DerivativeSet::of(&s, &machine, &rows);
                let warned =
                    (a.derivative.as_ref()).and_then(|d| d.over_budget(&s, &machine, &rows));
                a.diags.extend(warned);
            }
            None => a.diags.push(rules::schema_fault()),
        }
    }
    Ok(a)
}

/// For a root, `family: <n> members; plan stream slots left <s>, reserved <k>`, with `room`
/// when it is known; for a study that a registered root's lock lists, `member of family
/// <root>; slot reserved`, the slot named while it is reserved. `None` for any other study,
/// and when the box records cannot be read: the rules report that.
fn family_line(value: &Value, room: Option<&Room>, records: &dyn BoxRecords) -> Option<String> {
    if let Some(members) = value.pointer("/family/members").and_then(Value::as_array) {
        let n = members.len();
        let room = room.map_or(String::new(), |r| {
            format!(
                "; plan stream slots left {}, reserved {}",
                r.slots_left, r.reserved
            )
        });
        return Some(format!(
            "family: {n} member{}{room}",
            if n == 1 { "" } else { "s" }
        ));
    }
    let id = value.pointer("/study/id")?.as_str()?;
    let found = records.locked_family(id).ok()??;
    let reserved = records.unopened().ok()?.iter().any(|m| m == id);
    let slot = if reserved { "; slot reserved" } else { "" };
    Some(format!("member of family {}{slot}", found.root))
}

/// `determinism: carried from <study>`, or `determinism: <n> recheck rows`.
fn determinism_line(a: &Assessed) -> Option<String> {
    let n = a.rechecks?;
    Some(match &a.carried {
        Some(c) => format!("determinism: carried from {}", c.study),
        None => format!("determinism: {n} recheck rows"),
    })
}

/// `<id>: <n> rows`, one per condition.
pub fn condition_lines(e: &Estimate) -> Vec<String> {
    e.rows_per_condition
        .iter()
        .map(|(id, n)| format!("{id}: {n} rows"))
        .collect()
}

/// `<id>: <n> rows, from <triggers>`, one per child, then the cost of every child row.
pub fn derivative_lines(d: &DerivativeSet) -> Vec<String> {
    let e = &d.cost;
    let worst = format!(
        "worst case: {} rows, cpu hours {:.2}, wall hours {:.2}, money ${:.2}",
        e.rows, e.cpu_hours, e.wall_hours, e.money_usd
    );
    (d.children.iter())
        .map(|(c, n)| {
            printable(&format!(
                "{}: {n} rows, from {}",
                c.id,
                c.triggers.join(", ")
            ))
        })
        .chain([worst])
        .collect()
}

pub fn figure_lines(e: &Estimate) -> Vec<String> {
    vec![
        format!("rows: {}", e.rows),
        format!("cpu hours: {:.2}", e.cpu_hours),
        format!("wall hours: {:.2}", e.wall_hours),
        format!("money: ${:.2}", e.money_usd),
        format!("long job: {}", if e.is_long_job { "yes" } else { "no" }),
    ]
}

/// The spec with every string the secret scan flags replaced by a marker, and every
/// key that is not safe to print renamed `<key>`. Nothing else of the spec is printed.
pub fn withheld(v: &Value) -> Value {
    match v {
        Value::String(s) if !crate::scan::scan_str(s, crate::scan::builtin()).is_empty() => {
            Value::String("(withheld: E-SEC-001)".into())
        }
        Value::Array(a) => Value::Array(a.iter().map(withheld).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| {
                    let k = if safe_key(k) { k.as_str() } else { "<key>" };
                    (k.to_string(), withheld(x))
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// How many of `values` have an entry of kind `none`, and how many have no entry.
fn basis_counts(values: &[BasisValue]) -> (usize, usize) {
    let kinds = |want: Option<&str>| {
        (values.iter())
            .filter(|b| b.entry.as_ref().map(|e| e.kind.as_str()) == want)
            .count()
    };
    (kinds(Some("none")), kinds(None))
}

/// The `basis` key: the two counts, then each value's path with its entry.
fn basis_json(values: &[BasisValue]) -> Value {
    let (none, absent) = basis_counts(values);
    let values: Vec<Value> = (values.iter())
        .map(|b| json!({ "path": b.of, "entry": b.entry }))
        .collect();
    json!({ "none": none, "absent": absent, "values": values })
}

/// `basis: <n> values, <n> none, <n> absent`.
fn basis_line(values: &[BasisValue]) -> String {
    let (none, absent) = basis_counts(values);
    let n = values.len();
    let noun = if n == 1 { "value" } else { "values" };
    format!("basis: {n} {noun}, {none} none, {absent} absent")
}

/// `stream: slot <n>, level <level>`.
pub fn stream_line(a: &Alpha) -> String {
    format!("stream: slot {}, level {}", a.slot, stream::shown(a.level))
}

pub fn default_lines(a: &Assessed) -> Vec<String> {
    a.filled
        .iter()
        .map(|(path, v)| format!("{path} = {v}"))
        .collect()
}

fn indented(lines: Vec<String>) -> String {
    lines.iter().map(|l| format!("  {l}\n")).collect()
}

pub fn mode_of(a: &Assessed) -> &str {
    a.value["study"]["mode"].as_str().unwrap_or_default()
}

fn render(a: &Assessed) -> String {
    let mut s = String::new();
    if !a.diags.is_empty() {
        s.push_str(&render_human(&a.diags));
        s.push('\n');
    }
    if let Some(e) = &a.estimate {
        s.push_str(&format!("conditions:\n{}\n", indented(condition_lines(e))));
        if let Some(d) = &a.derivative {
            s.push_str(&format!(
                "derivative set:\n{}\n",
                indented(derivative_lines(d))
            ));
        }
        s.push_str(&format!("estimate:\n{}\n", indented(figure_lines(e))));
        s.push_str(&format!("label: {}\n\n", e.label_earnable));
        s.push_str(&format!("defaults:\n{}\n", indented(default_lines(a))));
    }
    if let Some(line) = determinism_line(a) {
        s.push_str(&format!("{line}\n"));
    }
    if let Some(granted) = &a.stream {
        s.push_str(&format!("{}\n", stream_line(granted)));
    }
    if let Some(r) = &a.room {
        let (left, reserved) = (r.slots_left, r.reserved);
        s.push_str(&format!(
            "plan stream: slots left {left}, reserved {reserved}\n"
        ));
    }
    if let Some(line) = &a.family_line {
        s.push_str(&format!("{line}\n"));
    }
    if mode_of(a) == "confirmatory" {
        s.push_str(&format!("{}\n", basis_line(&rules::basis_values(&a.value))));
    }
    s.push_str(&format!("spec: {}\n", a.hash));
    s.push_str(&format!("rules: {}\n", identity::rules_sha256()));
    s
}

fn render_json(a: &Assessed) -> Result<String, CliError> {
    let estimate = a.estimate.as_ref().map(|e| {
        json!({
            "rows": e.rows,
            "rows_per_condition": e.rows_per_condition.iter()
                .map(|(id, rows)| json!({ "id": id, "rows": rows }))
                .collect::<Vec<_>>(),
            "cpu_hours": e.cpu_hours,
            "wall_hours": e.wall_hours,
            "money_usd": e.money_usd,
            "label": e.label_earnable,
            "long_job": e.is_long_job,
        })
    });
    let power: Vec<Value> = (rules::powers(&a.value, &a.ctx).into_iter())
        .map(|(p, curve, consequence)| {
            let clusters: serde_json::Map<String, Value> = (p.clusters.into_iter())
                .map(|(stratum, n)| (stratum, json!(n)))
                .collect();
            // `null` when the power reaches the target, or for a re-size study, whose gate
            // counts no clusters; else a count, or `">{CAP}"` beyond the cap.
            let needed = match (p.power >= p.target || p.resized, p.needed) {
                (true, _) => Value::Null,
                (false, Some(n)) => json!(n),
                (false, None) => json!(format!(">{}", rules::CAP)),
            };
            json!({
                "hypothesis": p.hypothesis,
                "power": p.power,
                "target": p.target,
                "clusters": clusters,
                "needed": needed,
                "curve": curve,
                "consequence": consequence,
            })
        })
        .collect();
    let derivative = a.derivative.as_ref().map(|d| {
        let children: Vec<Value> = (d.children.iter())
            .map(|(c, rows)| {
                json!({
                    "id": c.id, "parent": c.parent, "operator": c.operator, "value": c.value,
                    "triggers": c.triggers, "rows": rows,
                })
            })
            .collect();
        json!({
            "children": children,
            "rows": d.cost.rows,
            "cpu_hours": d.cost.cpu_hours,
            "wall_hours": d.cost.wall_hours,
            "money_usd": d.cost.money_usd,
        })
    });
    let recheck = a.rechecks.map(|rows| {
        let from = a.carried.as_ref().map(|c| &c.study);
        json!({ "carried_from": from, "rows": rows })
    });
    let v = json!({
        "diagnostics": a.diags,
        "pending": a.pending(),
        "power": power,
        "stream": a.stream,
        "plan_stream": a.room,
        "family": a.family_line,
        "recheck": recheck,
        "basis": basis_json(&rules::basis_values(&withheld(&a.value))),
        "estimate": estimate,
        "derivative_set": derivative,
        "defaults": defaults_json(&a.filled),
        "hash": a.hash,
        "rules_sha256": identity::rules_sha256(),
        "schema": super::schema::CHECK,
    });
    serde_json::to_string_pretty(&v).map_err(|e| CliError::usage(e.to_string()))
}

pub fn run(ctx: &Ctx, spec_path: &Path, json: bool) -> Run {
    let a = match assess(ctx, spec_path) {
        Err(e) if json => {
            let v = json!({
                "schema": super::schema::CHECK, "diagnostics": [], "error": e.msg, "hash": null,
            });
            let text =
                serde_json::to_string_pretty(&v).map_err(|e| CliError::usage(e.to_string()))?;
            out(&format!("{text}\n"))?;
            return Ok(Done::exit(e.code));
        }
        other => other?,
    };
    let text = if json {
        render_json(&a)? + "\n"
    } else {
        render(&a)
    };
    out(&text)?;
    let code = a.exit_code();
    Ok(Done {
        spec_hash: Some(a.hash),
        ..Done::exit(code)
    })
}
