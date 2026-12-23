# 점검 예시

- `.factory.yaml`의 `checks`에 넣어 쓰는 예시임. `scout`가 실패한 점검을 `draft` 일감으로 만듦(`SPEC.md` §2-2)
- 셸 글은 실행 권한 없이 두고 `sh`로 부름. 저장소 맨 위에서 부름
- 이 저장소의 설정은 `.factory.yaml`에 있음
- 점검 도구의 판은 `tools.mod`와 `tools.sum`에 고정함. 준비 명령에 `go mod download -modfile=examples/checks/tools.mod`를 적음

| 점검 | 명령 | 네트워크 | 찾는 것 | 놓치는 것 | 걸리는 시간 |
|---|---|---|---|---|---|
| 죽은 코드 | `sh examples/checks/go-deadcode.sh` | 닫힘 | `main`과 테스트에서 닿지 않는 함수 | 테스트만 부르는 함수, 다른 GOOS나 빌드 태그에서만 닿는 함수, 쓰지 않는 타입과 상수 | 2.5초 |
| 플레이키 | `sh examples/checks/go-flaky.sh 5` | 닫힘 | 순서를 섞어 여러 번 돌릴 때 한 번이라도 진 테스트 | 횟수 안에 드러나지 않은 것, 컴퓨터 부하나 날짜에 따라 지는 것 | 테스트 한 번의 시간 × 횟수(이 저장소 한 번 66초, 5회 334초) |
| 의존성 정리 | `go mod tidy -diff` | 열림 | `go.mod`, `go.sum`에서 빠지거나 남는 줄 | 낡은 판, 취약점 | 0.2초 |
| 죽은 링크 | `go run ./examples/checks/doccheck links` | 닫힘 | 저장소 안에 없는 파일을 가리키는 마크다운 링크 | HTML 링크, 코드 블록 안의 주소, 이름만 남고 내용이 달라진 문서 | 0.2초 |
| 바깥 링크 | `go run ./examples/checks/doccheck links -external` | 열림 | 404나 410을 내는 주소 | 다른 내용으로 바뀐 페이지, 로그인 화면으로 넘기는 주소 | 0.5초(주소 1개) |
| 명령 예시 | `go run ./examples/checks/doccheck commands` | 닫힘 | 표시한 예시가 0이 아닌 코드로 끝나는 것 | 표시하지 않은 예시, 출력이 문서와 다른 것 | 예시에 따름(이 저장소 0.7초) |
| 낡은 참조 | `go run ./examples/checks/doccheck refs` | 닫힘 | 인라인 코드가 가리키는 파일, 함수, `go run` 대상이 없는 것 | 괄호 없이 적은 함수 이름, 최상위 폴더째 사라진 경로, 뜻이 바뀐 이름 | 0.2초 |
| 스킬 수 | `go run ./examples/checks/doccheck skills` | 닫힘 | 에이전트 폴더마다 스킬이 3개를 넘는 것 | 사용자 홈이나 플러그인의 스킬, 일감마다 실제로 불린 수 | 0.2초 |

- `sh examples/checks/go-coverage-floor.sh 60`: 기준 아래인 패키지를 냄. 쓰는 법은 저장소 README
- 걸리는 시간은 이 저장소에서 잰 어림값임. 조건: Apple Silicon macOS, Go 1.27.5, 빌드 캐시가 있는 상태, 다른 작업이 도는 중(부하 평균 약 20), 2026-12-23에 한 번씩

## doccheck

- 보는 문서: git이 관리하는 `AGENTS.md`, `CLAUDE.md`, `README.md`, `SPEC.md`, `docs/*.md`. `testdata/` 아래와 `docs/design/`은 보지 않음
- `-ignore 규칙`: 참조나 링크의 대상에 맞춤. 규칙은 보호 경로와 같고 여러 번 줄 수 있음
- `-root 폴더`: 볼 저장소. 기본은 현재 폴더
- 종료 코드: 0 통과(경고 포함), 1 찾은 문제 있음, 2 쓰는 법이나 읽기 오류. `go run`은 2를 1로 바꿔 냄
- `links`의 `#절 이름`은 GitHub의 앵커 규칙을 흉내 낸 것이라 어긋나면 경고만 냄
- `commands`는 `<!-- doccheck:run -->` 줄 바로 다음의 `sh` 코드 블록만 `sh -eu -c`로 실행함. 하나에 5분. 표시한 블록이 없으면 실패함
- 이 저장소의 `SPEC.md`도 보는 문서이나 `sh` 블록이 없어 실행할 예시가 없음(설정 모양의 `yaml` 블록뿐). `sh` 블록을 더하면 실행 표시를 붙임
- `refs`의 경고는 실패가 아님
- `skills`는 `.claude/skills/*/SKILL.md`와 `.agents/skills/*/SKILL.md`를 폴더마다 셈
