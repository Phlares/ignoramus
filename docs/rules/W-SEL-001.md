# W-SEL-001

Severity: warning

## Problem

The selection rule pools the strata that a hypothesis claims one by one.

## Fix

Read what the pick must do: the claim passes only when every stratum passes, and best-mean ranks the candidates by their mean over the selection units of all strata together. Where the power gate simulates the claim, review prints a selection forecast, or the reason it has none: how often each candidate would win, and the chance that the pick passes. Claim the pooled group if that is the question, or keep the plan: the warning stays, check keeps its exit code and register does not refuse.

## Why

The candidate with the best pooled mean can be the one that the weakest stratum speaks against. In tests of classifiers, choosing by average accuracy instead of worst-group accuracy lowered the worst group's accuracy by 10 to 24 points. A choice by the worst stratum is noisier when each stratum has few units, so the box offers no second rule yet. See docs/decisions/0030-basis-and-consequence.md.

## Sources

- <https://arxiv.org/html/2110.14503>
- <https://arxiv.org/html/2604.04518>

## Applies to

- `question.hypotheses[*].contrast` (named:selection-pooled)
