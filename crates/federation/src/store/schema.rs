//! SQLite schema matching `migrations/2026-11-20-000003_raft_store/up.sql`.
//! `sm_checkpoint` and `sm_applied` store the deterministic CBOR state machine
//! (matchmaking `Pool` plus replicated sessions, social snapshots, and match/MMR ledgers).
diesel::table! { metadata(key) { key -> Text, data -> Binary, } }
diesel::table! { log(idx) { idx -> BigInt, data -> Binary, } }
diesel::table! { sm_checkpoint(id) { id -> Integer, meta -> Nullable<Binary>, image -> Binary, } }
diesel::table! { sm_applied(idx) { idx -> BigInt, entry -> Binary, } }
