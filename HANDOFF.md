# Handoff

Running log for the MNSTR v2 server, newest first.

## 2026-11-27: CORS locked to mnstrapp.com (`main`)

What changed: `src/grpc_web.rs` `is_allowed_origin` replaces the permissive origin. CORS headers are sent only for
`https://mnstrapp.com` and `https://<labels>.mnstrapp.com`: HTTPS only, no port, userinfo, path, query or fragment,
labels of `[a-zA-Z0-9-]` (1-63 chars, no leading/trailing `-`, no empty labels). Other origins get no
`Access-Control-Allow-Origin`, so browsers block them. Native gRPC (the app) has no `Origin` and is unaffected.

Checks run: `cargo check --all-targets` (no errors), `cargo test` (27 passed; new `origin_predicate` covers 4
allowed and 21 rejected origins, `denies_cors_to_other_origins` checks preflight and gRPC-Web for `http://mnstrapp.com`,
`https://evil.com`, `https://evil-mnstrapp.com`, `https://mnstrapp.com.evil.com`, `https://sub.mnstrapp.com@evil.com`),
no clippy lints in `src/grpc_web.rs`. Local development from `http://localhost` is now blocked by CORS; test the
website against a mock or add a dev origin if needed.

## 2026-11-27: gRPC-Web for browsers (`main`)

What changed (commit `b56dff7`):

- The tonic server on `GRPC_PORT` now also speaks gRPC-Web over HTTP/1.1, so the website's `/unregister` page can
  call `SessionService.Login` and `SessionService.Unregister` straight from the browser. No Envoy needed.
- `src/grpc_web.rs`: `server_builder()` = `accept_http1(true)` + `tower_http` `CorsLayer` + `tonic_web::GrpcWebLayer`.
  CORS (since the 2026-11-27 lockdown below: only `https://mnstrapp.com` and `https://*.mnstrapp.com`), `POST`/`OPTIONS`, the headers
  `content-type`, `authorization`, `x-grpc-web`, `x-user-agent`, `grpc-timeout`, exposes `grpc-status`,
  `grpc-message`, `grpc-status-details-bin`, and caches preflights for 24 h. No credentials.
- Native HTTP/2 gRPC (the app) is unchanged: both layers pass it through.
- New deps: `tonic-web` 0.14, `tower-http` 0.6 (`cors`), `tower-layer` 0.3.
- `SessionServiceImpl::login` / `unregister` checked: `login` returns `LoginResponse { session }` with the new token,
  `unregister` validates the token and returns `UnregisterResponse { success: true }` after deleting the user,
  its mnstrs and sessions. No changes needed.

Checks run: `cargo check --all-targets` (no errors), `cargo test` (25 passed, 3 new in `grpc_web::tests`:
CORS preflight, an `application/grpc-web+proto` call over HTTP/1.1, and a native HTTP/2 tonic client call).
`cargo clippy` adds no new lints (older ones remain in `main.rs` and elsewhere). Not tested: login/unregister
against Postgres from a real browser.

Deploy: the HTTPS endpoint in front of `GRPC_PORT` must accept HTTP/1.1 (gRPC-Web) and HTTP/2 (app) and pass
`OPTIONS` through. Behind Cloudflare, proxy a hostname such as `grpc.mnstrapp.com` to the tonic port with gRPC
enabled in the zone's network settings; the website is then built with `API_URL=https://<that host>`.

Next: point the website's `/unregister` at the deployed host.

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
