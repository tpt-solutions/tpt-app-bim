# ADR-0011: Clash checks run on an in-process queue

Status: Accepted.

## Context
Clash checks are CPU-heavy. Running one inside the request held the connection open for the
whole check. The spec (§14) suggests separate workers through `tpt-swarm`, but that crate is
not in the sibling checkouts and is not at the engine pin. So a separate worker needs a
decision of its own.

## Decision
- `POST /clash-checks` stores the check as `pending`, puts a job on a bounded in-memory queue
  (capacity 64), and returns `202`.
- One worker task in the server process takes jobs in order and runs them on a blocking
  thread. Each job marks the check `running`, then `completed` or `failed`.
- A full queue returns `503 queue_full` and marks that check `failed`.
- Clients poll the check. The results endpoint returns `409 not_completed` until it finishes.

## Consequences
- A check no longer holds its request open. Requests stay fast even when checks are slow.
- The queue is in memory. A restart drops queued jobs, and their checks stay `pending` or
  `running`. They are requeued at startup (ADR-0013).
- Only one worker runs per process, so checks run one at a time. Scaling out means more
  replicas, and each replica would have its own queue. Clients may then poll a replica that
  did not take the job, which is fine, since the state lives in Postgres. Checks would still
  be lost on restart.
- A separate worker binary, or a durable queue in Postgres, is the next step if restarts or
  backlog become a problem. Either one would replace this queue without changing the API.
