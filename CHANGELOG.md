# Changelog

One section per version, newest first. The release notes of a version are a copy of its section.

## Unreleased

- A plan can state where these design values came from, in a `[[basis]]` list: the claim, `power_at` and mean statistic of each hypothesis with a claim, and `design.power`.
  - `check` warns when a confirmatory plan leaves a basis out or gives `none` (`W-BAS-001`). In any plan it refuses an entry that is not well formed (`E-BAS-001`; `E-TYP-001` for a value of the wrong type; `E-KEY-001` for an unknown key).
  - For a confirmatory plan, `check` prints the counts. For any plan, `review` prints each value beside its basis.
- `check --json` and `review` show what the declared values of a plan lead to, for each hypothesis that the power gate simulates:
  - the power in each stratum on its own;
  - the chance to pass if the truth is the lending study's estimate, and at both ends of that estimate's 95% interval;
  - for a claim on a mean, the clusters each stratum needs at up to four ranges of the statistic, and how many of the lending study's values each range clips. A range that does not hold `power_at` is left out;
  - which estimates the borrowed spread comes from. For a claim on a mean, also the 95% intervals of the icc and of the sd of a cluster mean, and the clusters needed over the second interval;
  - the margin as a share of a control's cost, when the claim's `[[basis]]` entry has the kind `data` and names a study and a hypothesis;
  - for a hypothesis whose contrast names `selected`, how often each candidate would win on clusters drawn from the lending study, and the chance that the pick passes.

  A simulation that cannot run shows its reason in place of its number. No rule reads these numbers and no exit code depends on them. `check` in text form does not show them.
- `check` warns when `best-mean` picks a candidate for a hypothesis that claims two or more strata (`W-SEL-001`).
- `review` prints the study and the hypothesis that a `data` entry of `[[basis]]` names.
- `check --json` has two new keys: `basis`, and `consequence` in each item of `power`. Its schema number stays 1.
- The power curve now computes the re-size table once, so `check --json` and `review` were faster on the two plans with a re-size that we timed. On one machine, `check --json` on a plan with 42 confirmation and 2,933 reserve clusters took 73 s, and 205 s on the build before this change. For a plan with no re-size both take longer, because of the new prints: `check --json` on a plan with 85 confirmation clusters took 6 s, and 0.4 s on the build before this change.
- The hash of the rules is new. A plan that sets `pins.rule_base` must take the new hash.

## 0.1.0 - 2026-12-24

The first release.

What it does:

- `check` tests an experiment plan against the rules. A plan with no error gets a cost estimate; a plan with an error cannot be registered.
- `review` prints the plan as one page for a person. `register` asks at a terminal for the first 8 characters of the plan's hash, then records the plan in a signed log.
- `run` runs the rows at isolation level 0, 1 or 2: a plain process, a sandbox, or a virtual machine per row.
- `verify` checks the signed plan logs and, with `--study`, one study's records. `report` prints the verdicts, or writes a card with `--card --out <folder>`.
- `ignorarium guide` prints the steps in order.

Numbers a script or a later version can rely on:

- Record format: this version writes format 1 and reads formats 0 and 1 ([record 0036](https://github.com/Phlares/ignoramus/blob/v0.1.0/docs/decisions/0036-record-format.md)).
- `--json` outputs: `guide`, `check`, `status` and `status --telemetry` have schema 1. `report` has `card_version` 2 ([schemas](https://github.com/Phlares/ignoramus/blob/v0.1.0/docs/schemas/README.md)).
- Exit codes: [docs/exit-codes.md](https://github.com/Phlares/ignoramus/blob/v0.1.0/docs/exit-codes.md).

Where it ran: the table in the [README](https://github.com/Phlares/ignoramus/blob/v0.1.0/README.md#supported-systems).

No command yet: bundle, publish and replay ([#89](https://github.com/Phlares/ignoramus/issues/89)).

The Git tag is `v0.1.0`. The files and the records say `0.1.0`, because Cargo versions have no `v`.
