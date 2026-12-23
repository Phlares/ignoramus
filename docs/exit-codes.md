# Exit codes

`ignorarium dev gen-exit-codes` writes this page from `crates/ignorarium/src/cli/exit.rs`. Do not edit it by hand.

| Code | Name | Meaning |
|---|---|---|
| 0 | done | The verb did its work. For `check` and `review`: the plan has no error and no value of the plan is pending. For `verify`: every check passed, or, without `--study`, the home holds no key and no plan or test log entry. |
| 1 | refused | The box did the work and the answer is no. Examples: `check` found an error in the plan; the study is not registered, not finished, paused or stopped; a check of `verify` failed, other than that of the study's log. |
| 2 | fault | The box could not do the work. Examples: a command line it cannot parse; a file or key it cannot read or write; the log of the study a verb names, when it fails verification. The notes below name some exceptions. |
| 3 | pending | Only `check` and `review`: the plan has no error, and at least one value of the plan waits on a study that has not finished. |
| 102 | selftest-failed | Only `dev selftest`: a check of the sandbox failed. |

## Notes

- `--help` and `--version` exit 0.
- `report` exits 2 when it finds the study's log and cannot open, lock, read or verify it, or when it cannot read another log it needs, such as the log of a family member. It reads the plan log and the test log and does not check their signatures; `verify` does. With no box key, or no log file for the study it names, `report` says that the study is not registered, which is 1. For a study that holds an alpha slot, a missing stream log reads as "not finished", which is 1.
- `report` on a replication exits 1 when the original study has no log, or its log no longer holds the verdict that the replication names.
- `check`, `review`, `register` and `report` exit 2 when they find a study of a newer record format in the box home.
- A family member's value that waits is the warning `W-FAM-001` of the root's `check` and `review`. It does not change their code.
- `verify` exits 1 when it cannot read or verify the plan log or the test log. When the study's log fails verification it exits 2, whatever else fails. With no box key, `verify --study` cannot check the log and exits 1.
- `check`, `review` and `register` exit 1 when a rule cannot read a log, a key or a study's records: they report that as an error in the plan. `stamp --reply` exits 1 when the stamped file is missing.
