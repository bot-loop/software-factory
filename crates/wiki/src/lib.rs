//! llm-wiki 저장소의 구조 점검. `tools/lint.py`의 Rust 이전.
//!
//! 판정(`rules`, `lint`)은 파일을 직접 열지 않고 `store::Store`로만 읽고 쓴다. 실제 파일은 `fsio`만 연다.

pub mod args;
pub mod cli;
pub mod date;
pub mod difflib;
pub mod fsio;
pub mod lint;
pub mod pystr;
pub mod rules;
pub mod search;
pub mod store;
