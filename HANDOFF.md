# Handoff

Running log for the MNSTR v2 server, newest first.

## 2026-11-26: WebSocket battle queue replaced with gRPC `BattleService` (branch `battle`)

What changed (commits `673ae8b`, `be8a493`, `6f8b7e1`):

- `/ws/battle_queue` and `rocket_ws` are gone. Battles run on `mnstrv2.BattleService` from
  [mnstrv2proto `battle`](https://github.com/mnstrapp/mnstrv2proto/tree/battle) (`9ff669e`), served on `GRPC_PORT`
  next to the Session, Mnstr and User services.
- `Join` is a server stream of `BattleEvent`s. Every other action is a unary RPC. Every request carries the
  session `token`. Dropping the `Join` stream removes that stream's lobby entry, the same as `Leave`.
- `src/battle/broker.rs`: `BattleBroker` routes events through one Redis pub/sub channel (`battle_events`) so
  players on different instances see each other. Each event lists the user ids it is for (empty = everyone).
  Whose turn it is lives in Redis (`battle_turn:<battle_id>`, 24 h TTL). `REDIS_URL` is now required at startup.
- `src/battle/turns.rs`: pure turn rules (attack, magic, defend, rewards, turn order).
  `src/battle/convert.rs`: model to proto conversions. `src/services/battles.rs`: the service.
- Also fixed `camel_to_snake_case` for acronyms (its test was failing) and removed unused imports;
  `cargo fmt` over the crate.

Checks run: `cargo check --all-targets` (no errors), `cargo test` (22 passed). Not tested: the RPCs end to end
against Postgres and Redis, and a real client.

Known gaps:

- Remaining `cargo check` warnings are older dead code in `src/models/*`, `src/graphql/users/utils.rs` and
  `src/utils/sessions.rs`. `cargo clippy` still has older lints outside the new battle files.
- `build.rs` regenerates `src/models/generated/*.rs` unformatted on each build, so `cargo fmt --check` flags
  them after a build.
- Challenges are not stored: `AcceptChallenge` trusts the `challenger_id` it is given.
- If the turn key is missing (expired or Redis flushed), either player may act.

Next: wire the Flutter client (`mnstrv2`) onto `BattleService`, then merge `battle` in mnstrv2proto and here.
