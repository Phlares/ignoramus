# W-BAS-001

Severity: warning

## Problem

A design value has no basis, or its basis is none.

## Fix

Add a `[[basis]]` entry for the value, or change its kind: `of` is the value's path (question.hypotheses.<hypothesis id>.claim, .power_at or .statistic, or design.power), `kind` is published, data or argument, `source` says what the kind names, and `date` is the day the value was set. A value with no reason on file keeps kind none: the warning stays, check keeps its exit code and register does not refuse.

## Why

A value's origin does not change the test. It changes what a pass means: a reader cannot judge a margin, an assumed true value, a power target or a range without it. The warning is a flag and not a refusal, because a refused none invites an invented basis. See docs/decisions/0030-basis-and-consequence.md.

## Sources

- <https://eprints.whiterose.ac.uk/id/eprint/128599/8/Justify%20Your%20Alpha.pdf>
- <https://www.ema.europa.eu/en/documents/scientific-guideline/ich-e-9-statistical-principles-clinical-trials-step-5_en.pdf>

## Applies to

- `question.hypotheses[*].claim` (named:basis-stated), when mode = confirmatory
- `question.hypotheses[*].power_at` (named:basis-stated), when mode = confirmatory
- `question.hypotheses[*].statistic` (named:basis-stated), when mode = confirmatory
- `design.power` (named:basis-stated), when mode = confirmatory
