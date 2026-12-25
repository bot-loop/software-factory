//! Go 표준 라이브러리와 `yaml.v3`의 출력을 바이트 단위로 같게 내는 순수 함수들.
//!
//! Go에서 옮긴 실행 파일(`ontology`, `factory`)이 함께 쓴다. 파일, 프로세스, 네트워크, 환경변수, 시계를 모른다.
//! 기대값은 Go가 쓴 `testdata/gocompat/*.json`이고 `tests/shared.rs`가 견준다.

pub mod flags;
pub mod gofmt;
pub mod json;
pub mod yaml;
pub mod yaml_out;
