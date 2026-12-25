//! 팩토리 본체. Go `factory`의 Rust 이전이고 설계는 `docs/design/rust-stage4.md`다.
//!
//! 의존 방향은 `cli` → `pipeline` → `io` → `roles`·`judge` → `core`다.
//! `core`, `judge`, `config`는 파일, 프로세스, 네트워크, 환경변수, 시계를 모르고 `roles`는 시계만 안다. `tests/boundary.rs`가 소스에서 지킨다.

pub mod cli;
pub mod config;
pub mod core;
pub mod io;
pub mod judge;
pub mod pipeline;
pub mod roles;
