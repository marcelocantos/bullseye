# Owner-attention evidence (🎯T222)

## Isolated live T3 journey — 2026-12-06

`make test-owner-attention` passed as detached cv jobs 66 and 70. The latter
checked the final listener-ownership startup path. It ran a real tree
daemon on a free loopback port with private, disposable data and delivered to
the bound isolated T3 receiver thread `mcp:c83a0d0d-771d-425f-9788-91277f72d189`.
The receiver wrote JSON receipts from real agent turns, rather than treating
HTTP acceptance as proof of a wake:

- External ledger change: `bullseye-bfb43ebcc43adb3302c718573d4e1f679c82cc6b5aba4a46683fc02ff82b6700`.
- Clock-only target check-in: `bullseye-c08216a61a3b362d5dfbe5812bc87711e116029e3f928c622064c65877100a99`.
- Replayed receiver key, daemon restart and formatting/last_evaluated edit:
  no extra delivery or receipt for that ledger.

Final-path event IDs (job 70): external
`bullseye-0b7d5f05004b30f8fdcd4c1423850ffd5aa5aa2fb69af0090323c9dd787916af`,
clock-only `bullseye-91c5fcb749077850e806d2266e32f4821c2ca3a5391e095dcaa8c5727c182cc1`.
The complete local gate (`make gate-checks`) passed as cv job 69: license
closure, fmt, clippy, isolated full test suite and every declared ledger check.

Calendar unit tests inject dates and elapsed seconds to cover due-soon → due,
overdue suppression, elapsed postponement with an opaque predicate and missed
periodic intervals. Outbox tests persist and reload failed delivery, retain a
valid baseline through an invalid edit, and cancel old routing on replacement.
The real receiver journey remains available as a standing command; setup and
the seven-day receiver deduplication boundary are in [owner-attention.md](owner-attention.md).

Independent read-only review identified and corrected disguised remote HTTP
authorities, redirect responses being mistaken for acknowledgements, network
calls holding the global route lock, missing ledger-level semantic changes,
local achievement-date preservation and source transfer-back handling.

The live CV pilot is recorded below once deployment and real-ledger receipts
have been verified. The stable ledger and bound PO destination were confirmed
by CV's owner before any writer was enabled.
