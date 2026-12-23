# E-BAS-001

Severity: error

## Problem

A basis entry is not well formed.

## Fix

Write each entry as `templates/numeric-ablation.toml` shows. `of` names one value of this plan that takes a basis: question.hypotheses.<hypothesis id>.claim, .power_at or .statistic (a mean) of a hypothesis with a claim, or design.power. One entry per value. `kind` is published, data, argument or none. `source` may be empty for none only. `date` is a calendar date, for example 2026-01-31. `from` and `hypothesis` go together, with kind data only; `from` is a study id and `hypothesis` is a hypothesis id.

## Why

review prints each basis beside its value, and check counts the values whose basis is none or absent, for the person who approves the registration. An entry that names no value of the plan is printed nowhere, and a second entry for one value hides behind the first.

## Applies to

- `basis[*].of` (required)
- `basis[*].kind` (required)
- `basis[*].date` (required)
- `basis` (unique)
- `basis[*].kind` (enum)
- `basis[*].from` (format)
- `basis[*].hypothesis` (format)
- `basis[*].of` (named:basis-entry)
- `basis[*].source` (named:basis-entry)
- `basis[*].date` (named:basis-entry)
- `basis[*].from` (named:basis-entry)
- `basis[*].hypothesis` (named:basis-entry)
