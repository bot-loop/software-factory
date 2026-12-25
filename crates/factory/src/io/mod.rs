//! 바깥을 만지는 어댑터. 판정은 `judge`가 하고 여기서는 부르고 읽기만 한다.

pub mod agent;
pub mod git;
pub mod proc;
pub mod runner;
pub mod workspace;

use std::sync::Arc;

/// 진행 로그를 받는 곳. 가리는 일은 받는 쪽이 한다.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;
