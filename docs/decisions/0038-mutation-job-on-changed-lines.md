# 0038 A mutation job tests the lines a pull request changes

Date: 2026-12-01. Decided and built.

Amended: 2026-12-23. The job runs as four shards (#152). On #148 the single job reached its limit of 60 minutes and was cancelled, so its result was not complete. The shards test the same mutants as the single job, each mutant in one shard. The text about shards, about #148 and #150, and about the cancelled job is new; the other text was written for the single job.

A test can pass whether the code under it is right or wrong. A mutation tool changes one piece of the code, for example it makes a function return `true`, and runs the tests on the changed code.

Terms used here:

- A **mutant** is one such change. It is **caught** when a test fails, **missed** when every test that the tool runs passes, and **unviable** when it does not compile (Sources, "Using the results").
- `cargo-mutants` is the mutation tool (Sources).
- A **required check** is a CI job that must pass before a pull request can merge.
- `gate` is the check runner of 0037.

Decision:

- **The job.** CI has a job, `mutants`. It runs on every pull request, with the stable toolchain and the setup steps of the `test` job. It runs `cargo mutants --in-diff` on the diff of the pull request, so it tests only the mutants that overlap the changed lines.
- **The shards.** The job is a matrix of four. Each shard runs `cargo mutants` with `--shard k/4`, `k` from 0 to 3, on the same diff. Each shard repeats the setup steps, and each shard that holds a mutant repeats the run without a mutant. `fail-fast` is off, so a missed mutant in one shard does not stop the others.
- **The diff.** The job checks out GitHub's merge commit for the pull request, two commits deep. The diff is `git diff HEAD^1 HEAD`, from the base to that merge (Evidence, the first run on a runner).
- **Not required.** The job is not a required check, and it is not in `gate.toml`. It fails when a mutant is missed or a test run times out (Sources, "Exit codes"). It also fails when the tool exits with any other code than 0, when another step of the job fails, and it is cancelled at its limit of 60 minutes. The limit holds for each shard, and the log of a shard names the missed mutants of that shard. A failed `mutants` job does not block a merge.
- **Later.** Whether the job becomes a required check is a later decision. That decision needs the run times and the missed mutants of real pull requests.

Why:

- A missed mutant marks code whose behaviour no test checks. Mutants stand in for real faults: "Mutant detection is positively correlated with real fault detection, independently of code coverage" (Sources).
- A tool, because a person who checks tests by hand checks the cases that person thinks of. The trial (Evidence) found a missed mutant in code that #141 merged.
- Changed lines only, because the whole tree is too much for one run. The tree at `ed7d2c2` holds 6,967 mutants. The diff of #141 holds 52, and they took 32 minutes (Evidence). Google's code review also limits mutants to changed lines: it makes one "for each changed line in the changelist that is covered by tests" (Sources).
- Not required, for two reasons. The first is time: in CI the `test` job on `ed7d2c2`, the merge of #141, took under 7 minutes on each toolchain. The mutants of the same diff took 32 minutes on a PC. The second is that a missed mutant is not always a gap worth a test. Google found that "survivability alone is not a good measure of mutant productivity", and developers rated 82% of the mutants they gave feedback on as productive (Sources). A check that fails a good pull request is a false alert, and 0037 names the cost of those.
- Not in `gate.toml`, because `gate` runs that list on a contributor's PC and in the required jobs `lint` and `test`. This job needs the diff of a pull request and far more time.

Case against:

- A job that may fail with no effect can be ignored. A red mark that nobody reads teaches people to pass over red marks. We accept this until the later decision.
- The job could be a required check from the first day. Then nobody could pass over it. We rejected that until a CI runner has timed pull requests that change Rust code under test, and until we know how many missed mutants are worth a test.
- A run on a schedule over the whole tree would also cover the lines no pull request touches. We rejected it for now: 6,967 mutants.
- The cargo-mutants book recommends a prebuilt binary through an install action, "which is faster than building from source" (Sources). We build from source. It adds no action to trust, and the build took 49 seconds on a CI runner (Evidence, the first run on a runner). Cargo builds with the lock file of the release (Sources); the 27.1.0 package holds one.

Limits:

- The job tests the mutants of the changed lines only. An edit can also remove the test cover of a line it does not touch.
- `--in-diff` reads only the code under test (Sources). A pull request that only deletes or weakens tests makes no mutant, and the job passes (Evidence, diffs with no mutant).
- Half of the trial's mutants were unviable: 26 of 52. They cost 51 seconds of build time in all.
- The times of the trial and the times behind the number of shards come from a PC. The times of the `test` job come from a CI runner, so the two sets do not compare directly. The runs with mutants on a runner so far are those of #148, #150 (Evidence) and #151 (5 mutants: 4 caught, 1 unviable).
- For each mutant the tool runs the tests of the mutant's package only. A test of another package that would catch the mutant does not run.
- The job runs under the stable toolchain only.

Evidence:

- **The listing.** At `ed7d2c2`, `cargo mutants --list` printed 6,967 lines. With `--in-diff` on the diff of #141 it printed 52.
- **The trial.** `cargo-mutants` 27.1.0 ran on the diff of #141 (base `fa2158d`, merged as `ed7d2c2`), on a PC under WSL2, held to 4 cores, with rustc 1.99.1 and `IGNORARIUM_REQUIRE_LEVEL1=1`. It found 52 mutants, all in the package `ignorarium`. For each one it built with `cargo test --no-run --package=ignorarium@0.0.1`. For each that compiled it ran `cargo test --package=ignorarium@0.0.1`. The run without a mutant took 69 seconds to build and 182 seconds to test. The whole run took 32 minutes (1,920 seconds): 25 caught, 1 missed, 26 unviable, no timeout. It exited with 2. The 25 caught mutants took 648 seconds of build and 766 seconds of test. The missed mutant took 27 seconds of build and 172 seconds of test.
- **The missed mutant.** `crates/ignorarium/src/cli/exit.rs:100`: the function that compares an exit code with a number, replaced by `true`. Tests compare codes with numbers through this function. No test compares a code with a number it must differ from. This change does not fix it.
- **Diffs with no mutant.** Each run exited with 0. The `ci.yml` run took 2 seconds and the test-file run 1 second. On a diff that changed only `ci.yml`, the tool printed `Diff changes no Rust source files`. On an empty diff it printed `Diff file is empty`. On a diff that changed only two test files of #141, it printed `No mutants to filter`. A listing on a diff that changed only one line of a `#[cfg(test)]` block in a source file printed `No mutants to filter` and no mutant.
- **The install.** `cargo install --locked cargo-mutants@27.1.0` took 54 seconds on the same PC, held to 4 cores.
- **The first run on a runner.** The job ran on #145, which changes no Rust file. It took 1 minute 8 seconds, and the install took 49 seconds of that. The checkout step printed `HEAD is now at cbfdd38 Merge 5de1e45512cb590ac1fb1d59d852936a8aae5d5e into e77ee734ed3d85df6eab3bd9d10fea78d9fd7387`. Commit `cbfdd38` has two parents: the first is `e77ee73`, the base, and the second is `5de1e45`, the head of the pull request. The tool printed `Diff changes no Rust source files`, and the job passed.
- **The first two runs with mutants on a runner.** The job of #150 tested 10 mutants (4 caught, 6 unviable) and took 10 minutes 43 seconds. The job of #148 found 74 mutants. Its run without a mutant took 76 seconds to build and 180 seconds to test. The job was cancelled at 60 minutes. Its log names no missed mutant and does not say how many mutants it tested.
- **The number of shards.** On the diff of #148, `cargo mutants --list --shard k/4` printed 19, 19, 19 and 17 mutants. Together they are the 74 mutants of the list without `--shard`, and no mutant is in two shards. On a PC, held to 4 cores, 55 of the 74 took 76 seconds each on average. With that average for the other 19, the longest of three shards takes 40 minutes for its mutants, and the longest of four takes 28. The setup steps and the run without a mutant come on top, about 6 minutes on a runner. We take four, to leave room for a slower runner and a larger diff.
- **A shard with no mutant.** On a diff filtered to two mutants, shards 2 and 3 of four held none. Each printed `No mutants found under the active filters`, did not run the tests, and exited with 0 after 3 seconds.
- **The `test` job, for scale.** In the CI run on `ed7d2c2`, the `test` check with its build took 3 minutes 52 seconds under stable and 6 minutes 2 seconds under 1.89.

What failure this prevents: a pull request that merges a changed line whose behaviour no test checks, with no sign of it, because every test passes. The job shows the line before the merge; it does not block the merge. Observed: the missed mutant of the trial is in code that #141 merged.

Constants:

- `cargo-mutants` = 27.1.0 (`ci.yml`, job `mutants`). Basis: the newest release on 2026-12-01, and the version of the trial. Rule for change: a pull request moves the version, and this record gets an Amended line. The counts of the trial are those of 27.1.0.
- `timeout-minutes` = 60 (`ci.yml`, job `mutants`). Basis: on a PC the trial took 32 minutes for 52 mutants. On a CI runner the install took 49 seconds. Rule for change: when a shard reaches the limit. The limit then goes up, or the matrix gets more shards (Sources, "Sharding"), and this record gets an Amended line.
- Shards = 4 (`ci.yml`, job `mutants`, the `matrix`). Basis: Evidence, the number of shards. Rule for change: the rule of `timeout-minutes`.

Sources:

- The cargo-mutants book, "Testing code changed in a diff": "The `--in-diff DIFF_FILE` option tests only mutants that overlap with regions changed in the diff", and "The diff is only matched against the code under test, not the test code. So, a diff that only deletes or changes test code won't cause any mutants to run". https://mutants.rs/in-diff.html
- The cargo-mutants book, "Exit codes": "2: Found some mutants that were not covered by tests", and "3: Some tests timed out". https://mutants.rs/exit-codes.html
- The cargo-mutants book, "Using the results": "unviable — The attempted mutation doesn't compile." https://mutants.rs/using-results.html
- The cargo-mutants book, "Continuous integration": "The recommended way to install cargo-mutants is using install-action, which will fetch a binary from cargo-mutants most recent GitHub release, which is faster than building from source." https://mutants.rs/ci.html
- The cargo-mutants book, "Sharding": "There is no runtime coordination between shards: they each independently discover the available mutants and then select a subset based on the `--shard` option." https://mutants.rs/shards.html
- The Cargo Book, "cargo install": "By default, Cargo uses the Cargo.lock file included with the package if it is available. This ensures that the installed executable uses the dependency versions selected when the package was published." https://doc.rust-lang.org/cargo/commands/cargo-install.html
- Just, Jalali, Inozemtseva, Ernst, Holmes and Fraser, "Are Mutants a Valid Substitute for Real Faults in Software Testing?" (2014): "Mutant detection is positively correlated with real fault detection, independently of code coverage." https://homes.cs.washington.edu/~mernst/pubs/mutation-effectiveness-fse2014.pdf
- Petrović, Ivanković, Fraser and Just, "Practical Mutation Testing at Scale". On the setting: "we have developed a scalable mutation testing approach and mutant suppression rules that increased the ratio of productive mutants, as judged by developers, from 15% to 89% at Google", and "our data collection considered 776,740 changelists that were part of the code review process". On the points above: "We do this for each changed line in the changelist that is covered by tests", "survivability alone is not a good measure of mutant productivity", and "82% of all surfaced mutants with feedback were labeled as productive by developers." https://ar5iv.labs.arxiv.org/html/2102.11378
- Decision record 0037, for `gate` and for the cost of false alerts.
