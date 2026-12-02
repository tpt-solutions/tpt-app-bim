# ADR-0014: Compliance checks run declarative rule sets, not IDS files

Status: Accepted. Replaces the todo.md plan to run IDS files with `tpt-c-ids`.

## Context
The todo plan named `tpt-c-ids` for IDS compliance checks. That crate is the identifier
factory (`uuid7`, external id maps). It does not read IDS. The engine has no IDS parser, and
buildingSMART IDS is an XML standard. The engine does have `tpt-c-verify`: a predicate and
constraint engine over the neutral model. It reads rule sets as JSON (`DeclarativeRuleSet`),
refuses a rule set without self-tests, and ships no regulatory content.

## Decision
- Compliance is `POST /api/v1/projects/{pid}/models/{mid}/compliance`. The body is a
  declarative rule set: meta, rules and self-test samples. It runs on a blocking thread and
  returns the pass and fail counts, the rule set's id and version, and up to 1000 failures.
- The engine's own guard runs first: the rule set must have samples and must pass them.
- A rule set is at most 256 KiB. A bad one returns `422 invalid_rule_set` with the engine's
  message.
- An example is in `docs/rules/example-volume.json`. It was generated from the engine's types,
  so its format is exact.
- IDS XML import is a later step. It would translate IDS facets to the same `Constraint`s,
  so the engine and the endpoint stay as they are.

## Consequences
- Rule sets are per request. Nothing is stored, so there is no rule library yet. The report
  records the rule set's version, which makes each result traceable to its rules.
- A caller must write samples, and a sample holds a full `Project` JSON. That is heavy to
  author. A rule library with stored, reviewed rule sets is the next step.
- The constraint set is the engine's: minimum and maximum quantity, required property,
  required material. Anything else needs a closure, which a request cannot supply.
- A rule set that is valid but wrong is not detected. The self-tests check the rules against
  the samples the author wrote, and nothing more.
- Regulatory content (for example NZBC clauses) is not included. Someone qualified must write
  and review any such rule set.
