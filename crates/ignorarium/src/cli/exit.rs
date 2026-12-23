//! The exit codes of the `ignorarium` binary: the one table that every verb returns from and
//! that `dev gen-exit-codes` writes to `docs/exit-codes.md`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Done,
    Refused,
    Fault,
    Pending,
    /// Apart from the 1 to 3 range of the box's own faults, so a caller can tell a failed
    /// sandbox check from a box that could not run it.
    SelftestFailed,
}

impl Code {
    pub const ALL: [Code; 5] = [
        Code::Done,
        Code::Refused,
        Code::Fault,
        Code::Pending,
        Code::SelftestFailed,
    ];

    pub const fn number(self) -> i32 {
        match self {
            Code::Done => 0,
            Code::Refused => 1,
            Code::Fault => 2,
            Code::Pending => 3,
            Code::SelftestFailed => 102,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Code::Done => "done",
            Code::Refused => "refused",
            Code::Fault => "fault",
            Code::Pending => "pending",
            Code::SelftestFailed => "selftest-failed",
        }
    }

    pub const fn meaning(self) -> &'static str {
        match self {
            Code::Done => {
                "The verb did its work. For `check` and `review`: the plan has no error and no value of the plan is pending. For `verify`: every check passed, or, without `--study`, the home holds no key and no plan or test log entry."
            }
            Code::Refused => {
                "The box did the work and the answer is no. Examples: `check` found an error in the plan; the study is not registered, not finished, paused or stopped; a check of `verify` failed, other than that of the study's log."
            }
            Code::Fault => {
                "The box could not do the work. Examples: a command line it cannot parse; a file or key it cannot read or write; the log of the study a verb names, when it fails verification. The notes below name some exceptions."
            }
            Code::Pending => {
                "Only `check` and `review`: the plan has no error, and at least one value of the plan waits on a study that has not finished."
            }
            Code::SelftestFailed => "Only `dev selftest`: a check of the sandbox failed.",
        }
    }

    /// What clap's parse result exits with: `Fault` when clap prints to stderr, else `Done`.
    pub fn of_parse(e: &clap::Error) -> Code {
        if e.use_stderr() {
            Code::Fault
        } else {
            Code::Done
        }
    }
}

/// `docs/exit-codes.md`.
pub fn page() -> String {
    let rows: String = (Code::ALL.iter())
        .map(|c| format!("| {} | {} | {} |\n", c.number(), c.name(), c.meaning()))
        .collect();
    format!(
        "# Exit codes\n\n\
         `ignorarium dev gen-exit-codes` writes this page from \
         `crates/ignorarium/src/cli/exit.rs`. Do not edit it by hand.\n\n\
         | Code | Name | Meaning |\n|---|---|---|\n{rows}\n\
         ## Notes\n\n\
         - `--help` and `--version` exit 0.\n\
         - `report` exits 2 when it finds the study's log and cannot open, lock, read or verify \
         it, or when it cannot read another log it needs, such as the log of a family member. \
         It reads the plan log and the test log and does not check their signatures; `verify` \
         does. With no box key, or no log file for the study it names, `report` says that the \
         study is not registered, which is 1. For a study that holds an alpha slot, a missing \
         stream log reads as \"not finished\", which is 1.\n\
         - `report` on a replication exits 1 when the original study has no log, or its log no \
         longer holds the verdict that the replication names.\n\
         - `check`, `review`, `register` and `report` exit 2 when they find a study of a newer \
         record format in the box home.\n\
         - A family member's value that waits is the warning `W-FAM-001` of the root's `check` \
         and `review`. It does not change their code.\n\
         - `verify` exits 1 when it cannot read or verify the plan log or the test log. When \
         the study's log fails verification it exits 2, whatever else fails. With no box key, \
         `verify --study` cannot check the log and exits 1.\n\
         - `check`, `review` and `register` exit 1 when a rule cannot read a log, a key or a \
         study's records: they report that as an error in the plan. `stamp --reply` exits 1 \
         when the stamped file is missing.\n"
    )
}

/// Lets a test compare a code with its number.
impl PartialEq<i32> for Code {
    fn eq(&self, n: &i32) -> bool {
        self.number() == *n
    }
}

#[cfg(test)]
mod tests {
    use super::Code;
    use clap::error::ErrorKind;
    use std::collections::BTreeSet;

    #[test]
    fn the_numbers_are_the_published_ones() {
        assert_eq!(Code::ALL.map(Code::number), [0, 1, 2, 3, 102]);
    }

    #[test]
    fn a_code_equals_its_own_number_alone() {
        for code in Code::ALL {
            for other in Code::ALL {
                assert_eq!(code == other.number(), code == other, "{code:?} {other:?}");
            }
        }
    }

    #[test]
    fn no_two_codes_share_a_number_or_a_name() {
        let numbers: BTreeSet<i32> = Code::ALL.iter().map(|c| c.number()).collect();
        let names: BTreeSet<&str> = Code::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(
            (numbers.len(), names.len()),
            (Code::ALL.len(), Code::ALL.len())
        );
    }

    #[test]
    fn of_parse_agrees_with_clap() {
        for kind in [
            ErrorKind::DisplayHelp,
            ErrorKind::DisplayVersion,
            ErrorKind::UnknownArgument,
        ] {
            let e = clap::Error::new(kind);
            assert_eq!(Code::of_parse(&e).number(), e.exit_code(), "{kind:?}");
        }
    }
}
