//! software-factory의 저널을 객체와 링크로 읽는 도구. 읽기만 한다.
//!
//! 판정(조건 해석, 스키마 확인, 세기, 표 모양)은 저널을 열지 않는 순수 함수이고, 저널은 `store`만 읽기 전용으로 연다.

pub mod cli;
pub mod cond;
pub mod count;
pub mod flags;
pub mod gofmt;
pub mod json;
pub mod schema;
pub mod store;
pub mod timeutil;
pub mod yaml;
