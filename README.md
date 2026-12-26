# software-factory

- 일감을 받아 코딩 에이전트에게 구현시키는 도구임
- 대상 레포가 정한 검증을 직접 돌려 통과한 것만 검토 요청으로 올림
- 병합은 사람이 함

- 명령 이름: `factory`
- 대상 레포의 설정 파일: `.factory.yaml`
- 작업 브랜치: `factory/<일감 ID>`

- 규칙 파일(AGENTS.md)은 에이전트에게 하는 부탁이고, 이 도구는 강제임
  - 검증은 종료 코드로 판정함. 에이전트의 말은 판정에 쓰지 않음
  - 판정 기준과 CI 설정을 에이전트가 바꾸면 멈춤
  - Docker 방식에서 에이전트는 push와 검토 요청에 쓰는 토큰이 없는 컨테이너에서 실행됨. 에이전트 자신의 인증 토큰만 `agent_env`로 넣음
  - 격리 없는 방식(`sandbox: host`)은 컨테이너 없이 같은 사용자 권한으로 실행됨(SPEC §4)

- 동작 규칙은 [SPEC.md](SPEC.md)에 있음

- 세 저장소가 어떻게 이어지는지는 [docs/지도.md](docs/지도.md), 왜 이렇게 만들었는지는 [docs/결정.md](docs/결정.md)에 있음
- 멈춘 일감과 장애를 다루는 법은 [docs/운영.md](docs/운영.md), 무엇을 믿고 무엇이 막는지는 [docs/위협.md](docs/위협.md)에 있음

## 빌드와 검사

<!-- doccheck:run -->
```sh
go build -o bin/factory ./cmd/factory
```

```sh
"$(go env GOROOT)/bin/gofmt" -l . && go vet ./... && golangci-lint run ./... && go test ./...
```

- CI는 `go run ./checks/retired scan`으로 은퇴한 모델·API 이름도 찾음([docs/운영.md](docs/운영.md) 「모델·API 은퇴」)

## 쓰는 법

대상 레포의 기본 브랜치에 `.factory.yaml`을 둠.

```yaml
setup:
  - go mod download
verify:
  - go vet ./...
  - go test ./...
required_sections: [검증, 범위]  # 선택. 일감 설명에 있어야 하는 절
verify_baseline: true          # 선택. 에이전트를 부르기 전에 base 그대로 검증을 한 번 돌린다
verify_rerun: true             # 선택. 검증이 실패하면 같은 시도에서 한 번 더 돌린다
max_changed_files: 20          # 선택. 에이전트가 이보다 많은 파일을 바꾸면 멈춘다
require_tests_for: [internal/] # 선택. 이 경로의 파일을 바꾸면 테스트 파일도 함께 바꿔야 한다
threat_model: docs/위협.md       # 선택. 사람이 쓴 위협 모델. 두 번째 리뷰 지시에 넣는다
```

- `verify_baseline: true`
  - 새 실행마다 준비 명령 뒤, 첫 에이전트 호출 전에 base 그대로 검증 명령을 실행함(저널 `baseline` 단계)
  - 실패하면 에이전트를 부르지 않고 `escalated`(원인 `base_broken`, 시도 0회)로 멈춤
  - 사유에 실패한 명령과 출력 끝부분을 적음
  - 재작업과 제목이 `[점검] `으로 시작하는 일감(점검이 만든 일감)은 건너뜀
  - `verify_rerun: true`도 적었으면 기준선이 실패했을 때 한 번 더 돌려 통과하면 이어 감
  - 검증 한 번만큼 시간이 더 듦
  - 적지 않으면 돌리지 않음

- `verify_rerun: true`
  - 검증이 실패했을 때 새 검증 폴더에서 한 번 더 실행함(저널 `verify_rerun` 단계)
  - 다시 돌려 통과하면 그 시도를 이어 가고, 검토 요청 본문에 `` 검증 명령 `<명령>`이 첫 실행에서 실패했고 다시 돌려 통과했습니다. ``를 적음
  - 플래키인지 코드 결함인지는 사람이 봄
  - 다시 돌려도 실패하면 전처럼 다음 시도로 감
  - 실패한 검증마다 시간이 한 번 더 듦

- `max_changed_files: N`
  - 에이전트가 바꾼 파일이 N개를 넘으면 다시 시키지 않고 `escalated`(원인 `too_large`)로 멈춤
  - 사유에 `` 에이전트가 파일 5개를 바꿔 상한 2개(max_changed_files)를 넘었습니다. 일감을 더 작게 나눠 주세요. ``를 적음
  - 보호 경로와 범위 검사 다음에 셈
  - 준비 명령이 다시 쓴 잠금 파일은 세지 않음
  - git이 이름 바꾸기로 알아본 것은 1개로 셈
  - 적당한 수를 받치는 실험 자료는 찾지 못함(#100)
  - 적지 않거나 0이면 세지 않음

- `require_tests_for`
  - 경로 패턴을 적음. 보호 경로와 같은 규칙임
  - `app`, `app/`, `app/**`, `app/**/*.go`, `**/x`를 받음
  - 읽을 수 없는 규칙은 설정 오류임
  - 바뀐 파일 중 그 패턴에 맞는 것이 있는데 바뀐 테스트 파일이 없으면 검증 전에 그 시도를 끝내고 다음 시도에 테스트를 더하라고 시킴(저널 `require_tests` 단계)
  - 시도를 다 쓰면 `escalated`(원인 `tests_missing`)
  - 테스트 파일은 결함 일감과 같은 경로 규칙으로 고름
  - 더하거나 고친 테스트 파일이 하나라도 있으면 통과임(지운 테스트 파일은 세지 않음)
  - 그 테스트가 무엇을 확인하는지는 보지 않음
  - 적지 않으면 검사하지 않음

- `threat_model`
  - 저장소 주인이 쓴 위협 모델 파일 경로. 팩토리는 이 파일을 만들지 않음
  - base 커밋에서 읽어 두 번째 리뷰 지시에 넣고, 그 경로는 보호 경로가 됨. `second_reviewer`가 없으면 보호 경로로만 쓰임
  - 「원하지 않는 것」(받아들인 위험, 막지 않는 것, 범위 밖)에 맞는 지적은 고칠 점이 아님. 단 critical이거나 코드가 그 항목과 모순되면 고칠 점으로 남김
  - base에 일반 파일로 없거나, 32KiB를 넘거나, 경로에 glob 글자나 `.` `..` 단계가 있으면 설정 오류
  - 적지 않으면 리뷰 지시가 전과 같음

- `required_sections`
  - 적은 낱말마다 일감 설명에 그 낱말이 든 제목 줄(`#`~`######`)이 있어야 함
  - `## 완료 조건`과 같은 방식으로 대소문자를 가리지 않고 부분 일치로 찾음
  - 절 안의 항목 수는 보지 않음
  - 빠지면 일감 상태를 바꾸지 않고 `skipped`로 두며 사유(`` 설명에 `## 검증` 절이 없습니다. ``)를 코멘트로 남김
  - 여럿 빠지면 첫 번째 하나만 적음
  - 이 키는 실행마다 base 브랜치를 얕게 받아 읽음

factory를 돌릴 폴더에 `factory.yaml`을 둠.

```yaml
repo: {url: git@github.com:me/app.git, base: main}

tracker:
  kind: github            # localmd | github | jira (jira는 아래 「Jira를 일감 창구로」)
  owner: me
  repo: app
  ready_label: ready
  allowed_authors: [me]   # github에서는 필수
publisher: {kind: github} # local | github. local이면 dir(안 적으면 changes)에 검토 요청을 md로 남긴다
notifier: {kind: webhook, url_env: DISCORD_WEBHOOK, format: discord}  # log | webhook. log면 path(안 적으면 .factory/notify.log)에 쌓는다
heartbeat: {url_env: FACTORY_HEARTBEAT}  # 선택. poll 1회가 끝날 때마다 이 주소(Healthchecks식)로 성공, 오류면 <주소>/fail

sandbox:
  kind: docker            # docker | host (host는 격리 없음)
  image: factory-agent    # 에이전트 명령과 빌드 도구가 든 이미지 (아래 「이미지」)
  memory: 4g             # 안 적으면 4g, "0"이면 상한 없음 (준비·에이전트·검증 컨테이너 공통)
  cpus: "2"              # 안 적으면 2, "0"이면 상한 없음
  agent_allow: [api.anthropic.com]   # 에이전트는 이 호스트로만 나간다
  proxy_image: factory-proxy
  agent_env: [ANTHROPIC_API_KEY]
  # agent_network: true  # 에이전트 단계에 네트워크를 전부 연다. agent_allow와 함께 쓰면 설정 오류
  # verify_offline: true  # host 방식에서 검증 단계에 GOPROXY=off 등 오프라인 환경변수를 넣는다. docker 방식은 늘 넣는다

agent:
  command: ["claude", "-p", "--dangerously-skip-permissions"]  # 권한 확인을 끈다. 컨테이너 안이라서 쓴다
  ask_questions: true     # 선택. 완료 조건만으로 정할 수 없는 선택이 있으면 질문을 남기고 멈추게 한다
reviewer:
  command: ["claude", "-p"]
  criteria: true          # 선택. 리뷰어가 완료 조건 항목마다 충족 여부를 답한다
second_reviewer:          # 선택. 첫 리뷰어가 승인한 뒤 완료 조건 밖의 결함만 보는 리뷰어
  command: ["claude", "-p", "--model", "<다른 모델>"]
  # observe_until: "2027-01-05"  # 선택. 이날 전에는 보안 지적을 기록만 하고 막지 않는다
# spec_check:             # 선택. 구현 전에 별도 세션이 일감과 코드를 대조해 빈칸을 질문으로 남기고 멈춘다 (SPEC §2)
#   command: ["claude", "-p", "--output-format", "json"]
# shadow_merge: true      # 선택. 「자동 병합했다면」 판정을 저널에 적기만 한다. 병합하지 않는다
memory: {dir: ../wiki/norms, max_bytes: 8000}
limits: {max_attempts: 3, max_minutes: 30, max_tasks_per_poll: 2, max_in_review: 5, max_runs_per_day: 3, review_reminder_days: 3}  # max_minutes를 안 적으면 60
# memory.dir: 파일 이름(제목)이 일감 글에 나오는 페이지만 구현 지시에 넣는다. 이름의 한글 자모가 풀려 있어도(macOS Finder로 만든 파일) 찾는다. 머리말에 superseded_by가 있는 페이지는 뺀다. 머리말을 YAML로 읽지 못하면 그 일감의 실행은 오류로 끝난다
# memory 실행 기록: 실행마다 runs/<일감>.md에 결과, 일감, 시도 횟수, 검토 요청 주소, 멈춘 사유를 덧붙인다. 구현 에이전트의 마지막 답에 `문서 불일치:` 줄이 있으면 `문서 불일치 보고:` 메모로 남긴다. 재작업 실행은 사람의 수정 요청을, 리뷰가 고칠 점을 낸 시도는 시도마다 그 지적을 함께 남긴다(메모 하나는 2000자까지). 검증 출력은 남기지 않는다. 팩토리가 아는 비밀값(`agent_env`의 값, `GITHUB_TOKEN`, `JIRA_API_TOKEN`, Claude 인증, 웹훅 주소, 살아 있음 신호 주소)은 `***`로 가린다. 같은 일감의 다음 실행 문맥에는 기록을 넣되 수정 요청, 리뷰 지적, 문서 불일치 보고 메모는 뺀다
# memory.max_bytes: 지시에 넣는 문맥의 상한. 넣으면 상한을 넘는 페이지는 그것만 빼고 진행 로그에 이름을 남긴다. 한글은 한 글자가 3바이트다
# memory 검토 요청 본문: 지시에 넣은 문맥 페이지와 상한 때문에 뺀 페이지의 이름을 한 줄씩 적는다(`지시에 넣은 문맥 페이지: `줄 끝 규칙.md``). 둘 다 없으면 줄이 없다
# max_in_review: 검토를 기다리는 일감이 이만큼 쌓이면 새 일감을 시작하지 않는다. 안 적으면 제한 없음
# max_runs_per_day: 오늘(기계 시간대 0시부터) 시작한 실행이 이만큼이면 poll이 새 일감과 재작업을 시작하지 않는다. 이어 가기는 세지 않고 계속한다. 프로젝트마다 따로 센다. 안 적거나 0이면 제한 없음
# review_reminder_days: 올린 지 이 날수를 넘기고도 review인 일감을 poll이 알린다. 같은 일감은 이 날수마다 한 번. 안 적으면 알리지 않음
# max_cost_usd: 실행 하나의 에이전트 비용 상한(미국 달러, 소수). 시도마다 에이전트를 부르기 전에 이 실행의 비용 합을 보고 닿았으면 다음 시도 없이 escalated(원인 budget). 에이전트 명령이 --output-format json으로 비용을 낼 때만 뜻이 있다. 안 적거나 0이면 상한 없음
# revert_watch_days: GitHub PR이 병합된 뒤 이 날수 동안 poll마다 base에서 병합한 때 뒤에 그 병합 커밋을 되돌린 커밋(git revert 기본 문구 This reverts commit <SHA>)이 생겼는지 보고 생기면 [되돌림] 알림을 한 번 보낸다. stats에 병합 뒤 되돌림: R/M. 안 적거나 0이면 보지 않음
# min_free_mb: 상태 폴더가 있는 파일 시스템의 남은 공간이 이 MB보다 적으면 poll이 새 일감과 재작업을 시작하지 않고, 부족해질 때마다 한 번 알린다. 이어 가기와 결말 확인은 계속한다. 의존성 폴더가 큰 레포라면 5000 정도를 권함. 안 적거나 0이면 보지 않음. 바이트로 바꿔 넘치는 값(2^44 이상)은 설정 오류
# scout_merged_days: scout가 점검 실패로 만드는 일감 본문 끝에 이 날수 안에 병합을 확인한 팩토리 검토 요청(일감 ID, 제목, 주소)을 `## 최근 병합한 팩토리 검토 요청` 절로 붙인다. 원인인지는 보지 않고 후보만 보인다. 병합은 GitHub PR일 때만 저널에 남는다. 안 적거나 0이면 붙이지 않음
# max_ci_reworks: GitHub PR의 check가 다 끝났고 실패가 있으면 사람의 수정 요청이 없을 때 그 실패를 지적으로 재작업한다. 같은 head 커밋에는 한 번, 일감마다 이 수까지. 상한에 닿으면 알림만 보낸다. 켠다면 2~3을 권함. 안 적거나 0이면 check를 보지 않음
record: {prompt_max_bytes: 65536}
# work_dir: 저널, 잠금, 일감 폴더를 두는 상태 폴더. 안 적으면 설정 파일 옆의 .factory. 상대 경로는 설정 파일이 있는 폴더 기준
# record.prompt_max_bytes: 에이전트 단계마다 지시 글을 <상태 폴더>/prompts/<실행>-<시도>-<단계>.txt에 이 바이트까지 남긴다(넘으면 앞부분만, 끝에 …(잘림)). 비밀값은 가린다. 지우는 것은 사람 몫이다. 안 적거나 0이면 남기지 않음(지시 글의 해시는 늘 저널에 적는다)
```

- `reviewer.criteria: true`
  - 리뷰 지시의 일감 태그 안 끝에 완료 조건 항목을 `1. <항목>` 번호 목록으로 넣음
  - 답의 JSON에 같은 순서의 `"criteria": [true, false, ...]`를 받음
  - 거짓인 항목이 있으면 판정이 approve여도 `완료 조건 2번을 충족하지 못했습니다: <항목>`을 고칠 점 앞에 넣어 다음 시도로 넘김
  - 길이가 항목 수와 다르면 판정을 읽지 못한 것(`failed`, 원인 `review_unreadable`)으로 봄
  - 항목은 접수 관문(`## 완료 조건`)과 같은 규칙으로 읽음
  - 적지 않으면 리뷰 지시와 판정 읽기가 전과 같음

- `second_reviewer.command`
  - 적으면 첫 리뷰어가 승인한 시도마다 그 명령을 한 번 더 부름(저널 `review2` 단계)
  - 받는 자료(일감, diff, 검증 출력, 테스트 변경 집계)와 답의 모양은 첫 리뷰어와 같음
  - 지시는 완료 조건 밖의 결함(입력 경계, 오류 처리, 자원 정리, 보안)만 고칠 점으로 삼음
    - 보안은 공격자, 경로(들어온 줄 → 닿은 줄), 빠진 검사를 모두 적을 수 있을 때만. 기준은 Cloudflare `security-audit` 스킬의 diff 리뷰와 같은 생각
  - 첫 리뷰어의 답은 주지 않음
  - 고칠 점이 나오면 첫 리뷰어와 같이 다음 시도로 넘김
  - 판정을 읽지 못하면 `failed`임
  - `observe_until: "YYYY-MM-DD"`를 적으면 그날 전에는 보안 지적을 기록만 하고 막지 않음. 처음 켜는 저장소용
    - 지시에 보안 지적을 「보안:」으로 시작하라고 더함. 표시가 없는 지적은 그대로 막음
    - 검토 요청 본문에는 마지막 시도의 지적만 코드 블록으로 적음. 비밀값은 `***`로 가리고 `@user`, `#1`은 `@ user`, `# 1`로 끊음
  - 관점을 나눈 근거가 모델을 바꾼 근거보다 낫다는 조사(#103)에 따라 관점은 지시에 고정하고 모델은 명령으로 고름
  - `reviewer.command` 없이 적으면 설정 오류임
  - `stats`의 리뷰 승인율은 첫 리뷰(`review`)만 셈

- 에이전트와 리뷰어 명령에 `--output-format json`을 주면(`["claude", "-p", "--output-format", "json"]`) 실행마다 든 비용과 턴 수가 저널에 남음
  - 출력 전체가 JSON 객체 하나이고 `result`가 글자이면 `result`를 답으로 읽음
  - `total_cost_usd`를 `steps.cost_micros`(미국 달러 × 1,000,000)에, `num_turns`를 `steps.turns`에 적음
  - 실행을 닫을 때 그 단계들의 합을 `runs.cost_micros`에 적음
  - `stats`가 `올라간 실행당 평균 비용 $0.05`처럼 보임
  - 비용이 적힌 올라간 실행이 없으면 그 줄은 나오지 않음
  - 그 밖의 출력은 전처럼 글자 그대로 읽고 두 값은 0임
  - JSON 출력에 `modelUsage`가 있으면 모델 이름도 `steps.model`에 적음
- 출력 모양과 상관없이 늘 적는 것
  - 지시 글의 SHA-256(`steps.prompt_sha`)
  - 작업 폴더를 만든 base 커밋(`runs.base_sha`)
- 실행마다 적는 버전
  - 팩토리 바이너리의 빌드 커밋(`runs.factory_version`, 더러운 트리에서 빌드했으면 `-dirty`)
  - 에이전트 명령의 첫 낱말에 `--version`을 붙여 돌린 출력의 첫 줄(`runs.agent_version`, 예: `2.1.332 (Claude Code)`)
  - Docker 방식이면 이미지 안의 명령, host 방식이면 이 컴퓨터의 명령의 버전임
  - 버전 명령이 30초 안에 끝나지 않거나 실패하면 빈 값을 적고 실행은 이어 감
  - 결과가 갑자기 달라졌을 때 바이너리나 에이전트 CLI가 바뀌었는지 이 두 열로 가름
- 구독 인증에서 `total_cost_usd`가 무엇을 뜻하는지(API 요금 환산값으로 짐작함)는 확인하지 못함

- GitHub 토큰은 환경변수 `GITHUB_TOKEN`으로 줌
  - 컨테이너에는 들어가지 않음

```sh
factory init <레포 주소> [폴더]  # 레포를 살펴보고 설정 초안을 만든다 (아래 「새 레포 붙이기」)
factory list        # 준비된 일감 (읽기만)
factory run 42      # 일감 하나
factory run -json 42             # 결과를 JSON 한 줄로: {"task":"42","outcome":"published","attempts":1,"url":"…","detail":""}
factory run -exit-code 42        # 결과마다 다른 종료 코드: published 0, 오류 1, no_change 10, skipped 11, waiting 12, escalated 13, blocked 14, failed 15, interrupted 16, 끝나지 않음 17 (SPEC §2-4)
factory poll        # 멈춘 실행 이어 가기 → PR 수정 요청 반영 → 검토를 오래 기다린 일감 알림 → 준비된 일감을 우선순위 순으로
factory scout       # 대상 레포의 점검을 돌려 실패한 것을 draft 일감으로
factory clean       # 결말이 난(검토 요청이 병합되거나 닫힌) 일감의 작업 폴더를 지운다
factory status      # 지금 사람 차례인 일감(멈춘 것), 검토를 기다리는 것, 도는 중인 것. -C로 주면 프로젝트마다 (읽기만)
factory stats       # 결과별 실행 수, 평균 시도·시간, 검증 통과율, 리뷰 승인율, 첫 시도에 올라간 비율, 결함 일감과 그 밖의 올라간 비율, 병합률(GitHub PR일 때)
factory stats -since 7d   # 7일 전부터 시작한 실행만. 날짜(-since 2026-12-01)도 된다. 병합률도 그 실행들의 것이다 (그 주에 결말이 난 것은 digest가 싣는다)
factory stats -since 4w   # 온 주 넷과 이번 주. 28일 전이 든 주의 월요일 0시부터라 주의 어느 날에 돌려도 같다. 0w는 이번 주 월요일부터
factory -C projects digest -since 7d   # 프로젝트들의 지난 7일을 메시지 하나로 모아 보낸다 (아래 「레포 여러 개」)
factory doctor      # 돌리기 전 확인: docker, 이미지, 환경변수, 대상 레포, 일감 창구, 에이전트 명령, 작업 폴더 쓰기, 대상 레포의 준비·검증·점검 명령이 부르는 도구
```

- 시간 상한을 넘긴 실행이 있으면 `stats`에 `시간 초과 뒤 검증 통과: x/y`가 나옴
- `shadow_merge` 기록이 있고 결과물 창구가 GitHub PR이면 `stats`에 `그림자 병합` 표(등급, 판정, 사람의 결말별 일감 수)가 나옴
- GitHub PR이면 `stats`와 `digest`의 병합 수 옆에 `(손대지 않음 M)`이 붙음
  - 팩토리가 올린 커밋의 SHA와 병합 시점 PR head의 SHA가 같은 병합의 수임
  - 사람이 커밋을 더하거나 rebase만 해도 손댄 것으로 셈
  - 병합 시점 head를 아는 병합이 없으면(로컬 기록, 이 기록이 생기기 전의 병합) 이 말은 붙지 않음

### GitHub를 일감 창구로

```yaml
tracker:
  kind: github
  owner: me
  repo: app
  ready_label: ready
  allowed_authors: [me]
  milestone: v1.2          # 선택. 이 마일스톤의 이슈만 일감으로 삼는다
```

- 상태: 레이블로만 이음
  - 접수는 `ready_label`, 진행 중은 `status:in-progress`, 검토는 `status:review`, 닫힌 이슈는 `done`임
  - 셋 다 없는 열린 이슈는 `draft`임
  - GitHub Projects(보드의 Status 열)는 읽지도 바꾸지도 않음
- `milestone`
  - 열린 마일스톤을 제목으로 찾아 그 마일스톤에 걸린 이슈만 가져옴(준비된 일감과 검토 중인 일감 모두)
  - 같은 이름의 열린 마일스톤이 없으면(이름이 틀렸거나 마일스톤이 닫혔으면) 이슈를 가져오지 않고 `열린 마일스톤 "v1.2"가 없습니다` 오류로 멈춤
  - `milestone`을 적지 않으면 마일스톤과 상관없이 `ready_label`이 붙은 열린 이슈가 모두 대상임
- 검토 요청 PR의 마일스톤
  - 일감 이슈와 같은 마일스톤을 붙임
  - `milestone`을 적었으면 그 마일스톤임
  - 적지 않았어도 이슈에 마일스톤이 있으면 그것을 붙임
  - 그때도 열린 마일스톤에서 찾으므로, 이슈의 마일스톤이 닫혀 있으면 PR은 열리지만 마일스톤을 붙이지 못해 오류가 남

### Jira를 일감 창구로

```yaml
tracker:
  kind: jira
  site: https://example.atlassian.net
  project: ABC
  statuses: {ready: Ready, in_progress: In Progress, review: In Review}   # 이 프로젝트 워크플로의 상태 이름
  allowed_authors: ["<보고자의 accountId>"]
  issue_type: Task          # 점검 일감의 이슈 유형. 기본 Task
publisher:                  # 검토 요청은 GitHub PR
  kind: github
  reviewers: ["<GitHub 계정>"]   # 필수. 이 계정들의 수정 요청만 반영한다 (accountId와는 다른 이름이라 따로 적는다)
```

- 환경변수 `JIRA_EMAIL`, `JIRA_API_TOKEN`이 필요함
  - 둘 다 컨테이너에는 들어가지 않음
- 상태
  - `statuses`에 적은 이름이 세 단계임
  - 상태 범주가 완료면 `done`, 그 밖의 상태(백로그 등)는 `draft`라 건드리지 않음
  - 상태를 바꿀 때는 그 상태로 가는 전이를 찾아 실행하고, 전이가 없으면 오류로 멈춤
- 일감 글
  - 설명에 `h2. 완료 조건` 절이 있어야 접수함(Jira에서 `##`는 제목이 아니라 중첩 번호 목록임)
  - Jira 위키 마크업의 제목·코드 블록·인라인 코드·목록(중첩 포함)은 마크다운으로 바꿔 에이전트에게 줌
  - 표, 링크, 패널 같은 나머지 마크업은 그대로 둠
- 다른 항목과의 대응
  - 선행 일감은 "is blocked by" 링크
  - 마일스톤은 첫 번째 수정 버전
  - 작성자는 보고자의 accountId
- 점검 일감
  - `factory-check` 레이블로 만듦
  - 새 이슈가 곧바로 `ready` 상태로 태어나는 워크플로면 `factory-hold` 레이블을 함께 붙임
  - 이 레이블이 붙은 이슈는 받지 않으므로, 사람이 레이블을 떼는 것이 확인임
- 이미 그 상태인 이슈와 사람이 끝낸 이슈의 상태는 바꾸지 않음

### 새 레포 붙이기

```sh
cd ~/projects                     # colima를 쓰면 홈 아래
factory init https://github.com/me/my-service.git
```

- `my-service/factory.yaml`(프로젝트 설정 초안)과 `my-service/tasks/`가 생김
  - 주소가 GitHub면 그 레포의 이슈를 일감으로 쓰는 설정이 됨
  - `allowed_authors`는 비어 있어서 채워야 동작함

- 대상 레포에 `.factory.yaml`이 없으면 `my-service/target.factory.yaml`도 생김
  - 레포 맨 위의 파일(`go.mod`, `package.json`과 잠금 파일, `gradlew`, `pom.xml`, `Cargo.toml`, `pyproject.toml`, `requirements.txt`, `setup.py`)로 준비·검증 명령을 짐작한 초안임
  - 짐작이므로 그 레포에서 직접 돌려 보고 고친 뒤, 사람이 기본 브랜치에 `.factory.yaml`로 올림
  - `init`은 대상 레포에 아무것도 쓰지 않음

- 주소에 비밀번호나 토큰을 넣지 않음
  - `init`은 `https://사용자:비밀번호@호스트/…`, `https://토큰@호스트/…` 꼴 주소를 거절하고 아무것도 만들지 않음. `factory.yaml`은 같은 컴퓨터의 다른 사용자도 읽을 수 있는 권한으로 씀
  - HTTPS는 git 자격 증명 도우미(`credential.helper`)로 로그인하고, 아니면 `git@호스트:경로` 꼴의 SSH 주소를 씀

- 그다음 `factory -c my-service/factory.yaml doctor`로 갖춰졌는지 봄
  - `doctor`는 대상 레포의 `.factory.yaml`이 있고 올바른지도 확인함
  - 그 파일의 `setup`, `verify`, `checks` 명령이 부르는 도구가 에이전트가 도는 실행 환경(이 컴퓨터나 컨테이너)에 있는지도 봄(「대상 레포 명령」 줄)
    - 셸 파서(`mvdan.cc/sh`)로 읽어 명령 자리의 이름만 뽑음. heredoc 본문, 주석, 산술식, 글 안에서 정의한 함수는 명령으로 보지 않음
    - POSIX 셸로 먼저 읽고 안 되면 bash로 읽음. 명령은 `sh -c`로 돌고 리눅스와 Docker 이미지의 `sh`는 dash임
      - bash로만 읽히는 글(`[[ ]]`, 배열, `<(…)`)과 읽지 못한 글은 「알림」 줄로 알림. 실패로 세지 않음
    - `env`, `timeout`, `nice`, `time`, `exec`, `nohup`, `command` 뒤의 실제 도구를 찾음. `command -v`는 찾기라 빼기
    - 셸 내장(`test`, `cd` 등), 변수, `/`가 든 레포 안 파일(`./gradlew`)은 찾지 않음. 파서가 읽지 못하는 글은 판단하지 않음
    - 없으면 실패로 셈. 2026-12-18 실제 운영에서 `golangci-lint`가 PATH에 없어 일감이 시도 3회를 다 쓰고 멈춘 뒤 더함
  - 실행 환경이 상태 폴더 아래 작업 폴더에 파일을 쓸 수 있는지도 봄(「작업 폴더 쓰기」 줄)
    - Docker 엔진이 VM 안에 있으면 공유 폴더마다 소유자가 달라 보일 수 있음. 2026-12-18 이 컴퓨터에서 `/private/tmp` 아래는 컨테이너 안에서 root 소유로 보여 에이전트가 아무것도 쓰지 못했고, `/Users` 아래는 썼음

### 레포 여러 개

- 레포마다 폴더를 하나씩 두고 그 안에 `factory.yaml`을 둠
- `-C`로 한 번에 실행함
- 상태(`.factory/`)는 폴더마다 따로임

```
projects/
  app-server/factory.yaml
  app-web/factory.yaml
```

```sh
factory -C projects poll
factory -C projects scout
factory -C projects stats
factory -C projects stats -since 7d   # 프로젝트마다 지난 7일의 집계
factory -C projects -j 3 poll     # 프로젝트 셋을 함께. 결과는 모두 끝난 뒤 폴더 이름 순으로 찍힌다
```

- `-j`는 프로젝트 사이의 동시 실행임
  - 한 프로젝트 안의 일감은 언제나 차례로 함
  - 함께 돌릴 때 진행 로그에는 `app-server: ` 같은 머리말이 붙음
- 여러 프로젝트가 같은 `memory.dir`를 써도 됨
  - 실행 기록 파일 이름에 프로젝트 폴더 이름이 붙음(`runs/app-server--42.md`)

- 모든 프로젝트의 실행을 한 번에 조회하려면 ontology 레포의 `ontology -C projects list run outcome=escalated`를 씀

- 주기적으로 돌리려면 cron이나 systemd 타이머에 검
  - 같은 폴더로 둘이 겹치면 뒤의 것이 거절되므로 겹쳐도 안전함
  - 세 명령 모두 `examples/personal/poll.sh`를 부름. 토큰을 파일에서 읽어 넘기는 일은 이 스크립트 한 곳에서만 함

```
*/10 * * * *  sh ~/factory-projects/poll.sh
0 7 * * 1     sh ~/factory-projects/poll.sh scout
0 9 * * 1     sh ~/factory-projects/poll.sh digest -since 7d
```

- 리눅스 서버는 `examples/personal/systemd/`의 사용자 타이머를 써도 됨
  - poll은 10분마다(앞 poll이 끝난 뒤부터 셈), scout는 월요일 07시, digest는 월요일 09시
  - `~/.config/systemd/user/`에 복사하고 `systemctl --user enable --now factory-poll.timer factory-scout.timer factory-digest.timer`
  - 로그인하지 않은 동안에도 돌리려면 `loginctl enable-linger $USER`

- cron이 아예 돌지 않거나(컴퓨터가 잠듦, 등록이 풀림) `poll`이 매번 오류로 끝나도 `poll.log`를 열기 전에는 모름
- 대비 방법
  - 프로젝트의 `factory.yaml`에 `heartbeat: {url_env: FACTORY_HEARTBEAT}`를 적음
  - Healthchecks.io 같은 서비스의 ping 주소를 그 환경변수로 줌
- `poll` 1회가 끝날 때마다 GET 한 번을 보냄
  - 성공은 주소 그대로 보냄
  - 오류는 `<주소>/fail`로 보냄(주소에 `?rid=` 같은 쿼리가 있으면 경로 끝에 붙이고 쿼리는 그대로)
- 정해 둔 시간 안에 성공 신호가 없으면 그 서비스가 알림
- `-C`로 여러 프로젝트를 돌릴 때
  - 모든 프로젝트가 끝난 뒤 주소마다 한 번 보냄
  - 같은 주소를 쓰는 프로젝트 중 하나라도 오류면 `/fail`임
- 신호를 보내지 못해도 `poll`의 결과는 그대로임
- 다른 `poll`이 돌고 있어 시작하지 못한 `poll`은 보내지 않음
- `poll` 1회가 에이전트 실행만큼 길 수 있으니 유예 시간은 `max_minutes`보다 넉넉히 둠
- 주소는 비밀값으로 다룸

#### 프로젝트 폴더 예시

- `examples/personal/`은 레포 셋(software-factory, llm-wiki, ontology)을 GitHub 이슈와 PR로 맡기는 `-C` 폴더임
  - 프로젝트마다 `factory.yaml`이 있음
  - 한 주 요약을 보낼 곳을 적은 `digest.yaml`, 주기 실행이 부르는 `poll.sh`, cron에 붙일 `crontab`, 리눅스용 `systemd/`, macOS용 `launchd/`가 함께 들어 있음

```sh
cp -R examples/personal ~/factory-projects
grep -rl '<계정>' ~/factory-projects | xargs sed -i '' 's/<계정>/me/g'   # me는 GitHub 계정 이름. GNU sed는 -i 뒤의 ''를 뺀다
GITHUB_TOKEN=$(gh auth token -u <계정>) factory -C ~/factory-projects doctor
```

- `crontab`, `launchd/`, `systemd/`의 경로에 든 `me`(`/Users/me`, `/home/me`)는 GitHub 계정이 아니라 이 컴퓨터의 사용자 이름임. 위 `sed`와 따로 바꿈
- 켜 둔 것은 격리 없는 방식(`sandbox: {kind: host}`)이고 이 컴퓨터에 로그인된 Claude Code를 씀
  - Docker 격리 쪽은 같은 파일에 주석으로 있음
- 대상 레포마다 `ready` 레이블을 만들어 둠
  - 그 레이블을 붙인 이슈만 접수함
- `crontab`은 `PATH`를 cron에 주는 방법을 적은 예시임
  - cron과 systemd 타이머는 2026-12-18에 리눅스 컨테이너에서 돌려 봄(아래 「확인함」)
- 예시가 설정 검증을 통과하는지는 테스트(`TestExamples`)가 봄
  - 설정 항목이 바뀌면 예시도 함께 고침

#### 한 주 요약 받기

- 프로젝트마다 나가는 알림과 별개로, 모든 프로젝트의 소식을 메시지 하나로 받음
- 보낼 곳은 프로젝트들이 든 폴더의 `digest.yaml`에 한 번만 적음
- 모양은 `factory.yaml`의 `notifier`와 같고 웹훅 주소는 환경변수로 줌

```yaml
# projects/digest.yaml
notifier: {kind: webhook, url_env: DIGEST_WEBHOOK, format: slack}   # {kind: log}면 projects/digest.log에 쌓는다
```

```sh
factory -C projects digest -since 7d
```

```
[요약] 2026-12-02 09:00 이후 (프로젝트 3개)

app-server: 올라감 2, 사람에게 넘어감 1, 검토 대기 1, 병합 1, 닫힘 0
app-web: 읽지 못함 (github를 쓰려면 환경변수 GITHUB_TOKEN가 필요합니다)

== app-server
올라감
- 42 로그인 실패 메시지 고치기 https://github.com/me/app-server/pull/50
...
```

- 사람에게 넘어간 것은 `escalated`·`blocked`·`failed`·`no_change`로 멈춘 일감임
- 검토 대기는 기간과 상관없이 지금 기다리는 것 전부임
- 닫힘은 기간 안에 `poll`이 병합 없이 닫힌 것을 확인한 일감임
  - 닫힌 뒤 다시 올렸으면 검토 대기에 나옴
- 검토 대기, 병합, 닫힘은 GitHub PR로 올리는 프로젝트에서만 나옴
- 저널만 읽으므로 `poll`이 돈 데까지의 일이 실림
  - 환경변수는 `stats`와 같은 것이 필요함
- Discord에서는 글이 1900자를 넘으면 프로젝트 묶음 사이에서 나눠 메시지 여러 개로 옴(다섯 개까지)
- 소식이 없으면 보내지 않고 `... 소식이 없어 보내지 않았습니다` 한 줄만 출력함
- 읽지 못한 프로젝트가 있으면 그것을 적어 보내고 0이 아닌 코드로 끝남
  - 설정이나 비밀값 환경변수를 읽지 못해 비밀값 목록을 만들 수 없는 프로젝트가 있으면, 일감 목록 없이 건수와 안내만 보냄
- 보내는 글과 출력에서 토큰 환경변수, 모든 프로젝트의 비밀값, 요약 웹훅 주소는 `***`로 가림

### PR에서 고쳐 달라고 하기

- GitHub에서 PR에 "Request changes" 리뷰를 내면 다음 `poll`이 같은 브랜치에서 고쳐 커밋을 하나 더 올림
  - `allowed_authors`(일감 창구가 GitHub가 아니면 `publisher.reviewers`)에 있는 사람의 수정 요청만 받음
  - 의견만 남긴 리뷰는 무시함

- `publisher.notify_conflicts: true`
  - `poll`이 검토 대기 알림 다음에 검토를 기다리는 PR마다 `mergeable`을 읽음
  - `false`(base와 충돌)면 `[base와 충돌] <ID> <제목>` 알림을 보냄
  - 같은 head 커밋에서는 한 번만 알리고 rebase나 재작업으로 head가 바뀌면 다시 알림
  - 고치는 것은 사람 몫임
  - 켜면 검토 중인 PR마다 `poll`마다 API를 두 번 더 부름
  - 적지 않으면 묻지 않음

### 점검으로 일감 만들기

- 대상 레포의 `.factory.yaml`에 `checks`를 적으면 `scout`가 실패한 점검을 일감으로 만듦
- 만든 일감은 `draft`라서 접수 레이블을 붙이기 전에는 돌지 않음
- 일감 본문, `scout`가 보이는 경고 줄, 준비 명령이 실패한 오류에서 팩토리가 아는 비밀값은 `***`로 가림

```yaml
checks:
  - name: 의존성 새 버전
    run: ./gradlew --no-daemon dependencyUpdates --fail-on-outdated
    network: true
```

- 명령이 0으로 끝나는 것만으로 부족한 점검은 `done`과 `scope`를 적음
  - `done`: 만든 일감의 완료 조건에 더할 항목
  - `scope`: 만든 일감이 고쳐도 되는 경로. 밖을 고친 시도는 올라가지 않음

```yaml
checks:
  - name: 테스트 보강
    run: sh examples/checks/go-coverage-floor.sh 60   # 기준 아래인 패키지를 내고 1로 끝남
    done:
      - 더한 테스트마다 실패할 수 있는 단언이 있다
    scope: ["*_test.go"]
```

- 점검이 많거나 오래 걸리면 `every`와 `paths`로 덜 돌림
  - `every`: 이 날수가 지나야 다시 돌림
  - `paths`: 지난 점검 뒤 이 경로가 바뀌었을 때만 돌림
  - `checks_full_every`(기본 7일)마다는 `paths`와 지난 결과를 보지 않고 돌려 일감까지 만듦
- 지난번과 같은 실패는 다음 전체 점검까지 일감을 다시 만들지 않음(SPEC §2-2)
- 죽은 코드, 플레이키, 죽은 링크, 낡은 참조, 명령 예시, 스킬 수 점검의 예시는 [examples/checks/README.md](examples/checks/README.md)

- `examples/checks/go-coverage-floor.sh`는 Go 패키지마다 문장 커버리지를 재는 예시임
  - 기준 값과 스크립트는 보호 경로에 둠. 에이전트가 기준을 낮춰 통과시키지 못하게 함
  - 커버리지 수치는 단언 없는 테스트로도 오름. 이것은 `done` 항목과 리뷰어가 봄


### Claude 구독으로 돌리기

- Docker 격리 안의 Claude Code는 API 키 말고 Claude 구독으로도 인증할 수 있음
- `claude setup-token`이 만든 토큰을 환경변수 `CLAUDE_CODE_OAUTH_TOKEN`으로 넘김

```yaml
sandbox:
  kind: docker
  image: factory-agent
  agent_allow: [api.anthropic.com, claude.ai, platform.claude.com]   # 후보. 최소 집합은 확인하지 못했다
  proxy_image: factory-proxy
  agent_env: [CLAUDE_CODE_OAUTH_TOKEN]   # ANTHROPIC_API_KEY와 함께 적으면 설정 오류
agent:
  command: ["claude", "-p", "--dangerously-skip-permissions"]   # --bare를 붙이지 않는다
```

- 토큰은 사람이 `claude setup-token`을 직접 돌려 받음
  - 브라우저 승인이 필요하고 1년짜리임
  - `factory`는 토큰을 만들지 않음
- 값은 `factory`를 돌리는 셸의 환경변수로만 둠
  - `factory.yaml`에는 이름만 적고 값은 파일이나 저장소에 적지 않음
- `agent_env`에 `ANTHROPIC_API_KEY`를 함께 적으면 설정 오류임
  - `claude -p`는 API 키가 있으면 항상 그 키를 쓰므로 구독을 두고 API 요금이 나감
- 명령에 `--bare`를 붙이지 않음
  - `--bare`는 `CLAUDE_CODE_OAUTH_TOKEN`을 읽지 않음
- `agent_allow`의 세 호스트는 Claude Code 문서의 표에서 고른 후보임
  - 이미 받은 토큰으로 요청만 보낼 때 필요한 최소 집합은 실제 실행으로 확인하지 못함
- `agent_env`에 적은 환경변수가 비어 있으면 `run`과 `poll`은 시작하지 않음
  - cron처럼 셸 설정을 읽지 않는 곳에서 돌리기 전에 `doctor`로 봄
- 구독 인증은 구매자 본인의 사용이 전제임
  - 다른 사람의 요청을 대신 보내는 용도에는 API 키를 씀

- 격리 없는 방식(`sandbox: {kind: host}`)에서는 이 컴퓨터에 로그인된 Claude Code가 그대로 쓰임
  - 다만 셸에 `ANTHROPIC_API_KEY` 같은 다른 인증이 있으면 `claude -p`는 로그인된 구독을 두고 그쪽을 씀
- API 요금 없이 구독으로만 돌리려면 `agent.auth: subscription`을 적음
  - `examples/personal/`의 예시가 이렇게 함

```yaml
sandbox: {kind: host}
agent:
  command: ["claude", "-p", "--permission-mode", "dontAsk", "--allowedTools", "Read,Edit,Write,Glob,Grep"]
  auth: subscription
```

- 모든 단계에서 `claude`가 구독을 두고 다른 인증이나 주소로 가게 하는 환경변수를 지움
  - 지우는 이름: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `ANTHROPIC_PROFILE`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY`
  - 에이전트·리뷰어 단계에는 구독 토큰 `CLAUDE_CODE_OAUTH_TOKEN`만 남김
- 설정 파일의 `apiKeyHelper`나 `/login`이 저장한 API 키는 환경변수로 막을 수 없음
  - 그래서 `run`과 `poll`은 일감을 받기 전에 `claude` 명령마다 `claude auth status`를 에이전트 단계 환경으로 실행함
  - `authMethod`가 `claude.ai`(로그인)나 `oauth_token`(setup-token 토큰)이 아니면 멈춤
  - 오류에는 인증 방식 이름만 적고 계정 같은 출력은 적지 않음
- `doctor`도 같은 확인을 한 줄로 보고함
  - 이때 API 키 알림은 붙지 않음(키가 넘어가지 않음)
- Docker 방식에서는 `agent_env`에 `CLAUDE_CODE_OAUTH_TOKEN`이 있어야 하고 위 이름이 있으면 설정 오류임
  - 컨테이너는 이 컴퓨터의 키체인을 읽지 못함
- 에이전트·리뷰어 명령 가운데 `claude`도 `codex`도 없으면 설정 오류임
- 인증 우선순위와 `claude auth status`는 Claude Code 문서(https://code.claude.com/docs/en/authentication, https://code.claude.com/docs/en/cli-reference, 2026-12-15)에서 확인함
  - 실제 `claude`로는 돌려 보지 않음

```
통과	명령 claude
통과	Claude 구독 로그인
```

- `agent.auth`를 적지 않으면 셸의 인증을 그대로 씀
  - 이때 셸에 `ANTHROPIC_API_KEY`가 있고 에이전트나 리뷰어 명령이 `claude`면 `doctor`가 알림
  - 키로 돌리려는 것일 수도 있어서 실패로 세지는 않음

```
알림	환경변수 ANTHROPIC_API_KEY	값이 있습니다. claude는 이 컴퓨터에 로그인된 구독을 두고 이 키로 과금합니다 (구독으로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)
```

- 격리 없는 방식도 명령에 넘기는 환경변수에서 팩토리가 아는 비밀값 이름을 지움
  - 이름이 같으면(대소문자 구분) 값의 길이와 상관없이 지움
  - 그 밖의 환경변수(`PATH`, `HOME`, `GOCACHE` 등)는 그대로 넘김
- Docker 방식은 반대로 넘길 이름만 적는 허용 목록임(검증 단계는 환경변수 없음, 에이전트는 `agent_env`만)

- 준비·검증 단계
  - 지우는 이름: `GITHUB_TOKEN`, gh CLI가 읽는 `GH_TOKEN`·`GH_ENTERPRISE_TOKEN`·`GITHUB_ENTERPRISE_TOKEN`, `JIRA_API_TOKEN`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `FACTORYD_TOKEN`, `notifier.url_env`·`heartbeat.url_env`에 적은 이름
  - 가림과 올릴 내용 검사에 쓰는 비밀값 이름과 같은 목록임
- 에이전트·리뷰어 단계
  - 위 이름 중 Claude 인증(`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`)만 셸에 있으면 그대로 넘김
  - `agent.auth: subscription`이면 `CLAUDE_CODE_OAUTH_TOKEN`만 넘김
- git push
  - 팩토리 프로세스가 직접 하므로 `GITHUB_TOKEN`은 셸에 그대로 둠

- 이름 지우기의 한계
  - 테스트가 환경변수를 찍거나 로그에 남기는 식으로 실수로 새는 경우를 줄이는 장치임
  - 같은 사용자의 비밀값을 막지는 못함
  - 에이전트와 검증 명령은 이 컴퓨터 사용자 권한으로 돌아서 아래를 읽을 수 있음
- 읽을 수 있는 것: 시작 때 받은 환경변수
  - 팩토리 프로세스가 시작할 때 받은 환경변수(macOS `ps -E`, Linux `/proc/<pid>/environ`)
  - 팩토리가 시작한 뒤 `os.Unsetenv`로 지워도 시작 때의 값이 보임
- 읽을 수 있는 것: 로그인 정보와 파일 시스템
  - `gh auth token`, `~/.config/gh`, 키체인, `SSH_AUTH_SOCK`으로 닿는 ssh 키 같은 이 컴퓨터의 로그인 정보와 파일 시스템
  - 네트워크도 열려 있음
- 그래서 믿지 못하는 사람이 일감 글을 쓸 수 있는 저장소는 Docker 방식으로 실행함
  - host 방식이면 `doctor`가 「에이전트와 검증 명령이 이 컴퓨터 사용자의 토큰과 로그인 정보를 읽을 수 있습니다. 믿지 못하는 일감 글이 들어오는 저장소는 docker 방식으로 돌립니다」를 `알림` 줄로 붙임(실패로 세지 않음)

### ChatGPT(Codex CLI)로 돌리기

- 에이전트, 리뷰어, 두 번째 리뷰어 명령에 OpenAI Codex CLI를 쓸 수 있음
- `examples/personal/`의 예시는 구현과 첫 리뷰를 Claude가, 두 번째 리뷰를 Codex가 함

```yaml
second_reviewer:
  command: ["codex", "exec", "--json", "--ephemeral", "--skip-git-repo-check", "-s", "read-only", "-c", "forced_login_method=\"chatgpt\"", "-"]
```

- `codex exec`는 인자가 `-`면 프롬프트를 표준 입력에서 읽음
  - `--json`이면 표준 출력이 이벤트 줄(JSONL)이 됨
  - 팩토리는 마지막 `item.completed`의 `agent_message` 글을 답으로 읽고 `turn.completed`의 개수를 턴 수로 셈
  - 리뷰 판정 JSON은 이 답 글에서 찾음
- Codex는 비용을 내지 않아 저널의 비용은 0임
  - 토큰 수는 남기지 않음
- 구현 에이전트로 쓸 때는 `-s workspace-write`로 작업 폴더에 쓰게 함
- `--skip-git-repo-check`가 필요함
  - 리뷰는 Git 저장소가 아닌 빈 폴더에서 돌고, codex는 신뢰하지 않은 폴더에서 이 옵션 없이 「Not inside a trusted directory and --skip-git-repo-check was not specified.」로 끝남(첫 실제 실행 #141에서 확인)
  - 읽기 전용 샌드박스라 쓰기 권한은 늘지 않음
- `reviewer.command`나 `second_reviewer.command`가 `codex exec`인데 `--skip-git-repo-check`가 없으면 설정을 불러올 때(`doctor`·`run`·`poll`) 항목 이름과 옵션 이름을 담은 오류로 멈춤
  - 구현 에이전트는 Git 저장소(clone)에서 돌아 `agent.command`는 보지 않음
- `OPENAI_API_KEY`, `CODEX_API_KEY`는 비밀값임
  - 가림과 올릴 내용 검사에 씀
  - 격리 없는 방식의 준비·검증 단계에서 지움
  - 에이전트 단계에는 넘김
- `agent.auth: subscription`이면 이 둘과 `OPENAI_BASE_URL`도 모든 단계에서 지움
  - `run`·`poll`·`doctor`는 codex 명령마다 `codex login status`를 에이전트 단계 환경으로 돌려 `Logged in using ChatGPT` 줄이 없으면 멈춤(`doctor`는 「ChatGPT 로그인」 줄)
  - API 키 로그인의 출력에는 키 일부가 있어 오류에 넣지 않음
- 격리 없는 방식에서 `agent.auth`가 subscription이 아니고 codex 명령이 있는데 셸에 `OPENAI_API_KEY`나 `CODEX_API_KEY` 값이 있으면 `doctor`가 이름마다 `알림	환경변수 <이름>	...` 줄을 찍음
  - codex가 ChatGPT 로그인을 두고 그 키로 과금할 수 있다는 알림임
  - 실패로 세지 않음
  - 값은 글에 넣지 않음
- Docker 방식에서 `agent.auth: subscription`이면 codex를 쓸 수 없음
  - 컨테이너는 이 컴퓨터의 ChatGPT 로그인(`~/.codex/auth.json`이나 키체인)을 읽지 못함
- `-c forced_login_method="chatgpt"`는 Codex가 ChatGPT 로그인이 아니면 스스로 멈추게 하는 설정임(https://learn.chatgpt.com/docs/auth)
- Codex의 사용량 한도 문구는 문서에 없어 기본 패턴에 넣지 않음
  - 알게 되면 `agent.limit_patterns`에 적음
- 이벤트 모양은 문서(https://learn.chatgpt.com/docs/non-interactive-mode)의 예시를 따름
  - `codex login status`의 글은 codex-cli 0.160.1에서 확인함
  - 실제 `codex exec --json` 출력으로는 확인하지 못함

#### 격리 없는 방식에서 토큰을 환경변수로 주기

- macOS의 cron과 launchd는 로그인한 셸이 아니라서 `claude`가 키체인의 로그인을 읽는다는 보장이 없음
- 리눅스 서버에는 키체인이 없고 `gh` 로그인도 없을 수 있음. 토큰을 모두 파일로 둠
  - 못 읽으면 `agent.auth: subscription`의 확인이 「로그인돼 있지 않습니다」로 `poll`을 멈춤
  - 그때는 구독 토큰을 환경변수 `CLAUDE_CODE_OAUTH_TOKEN`으로 줌

- 토큰은 `claude setup-token`으로 받아 저장소 밖의 권한 600 파일(`~/.config/factory/claude-oauth-token`)에 둠
  - 파일이 없으면 `examples/personal/poll.sh`는 토큰 없이 이 컴퓨터의 로그인을 씀
- `examples/personal/poll.sh`가 그 파일이 있으면 읽어 토큰을 넘김
  - `GITHUB_TOKEN`은 권한 600 파일 `~/.config/factory/github-token`이 있으면 거기서, 없으면 `gh auth token -u <계정>`에서 받음(gh에 계정이 여럿이면 계정을 적지 않은 명령은 활성 계정의 토큰을 냄)
    - 둘 다 없으면 그 사실을 로그에 한 줄 남기고 1로 끝남
  - `~/.config/factory/digest-webhook`이 있으면 `DIGEST_WEBHOOK`으로 넘김
  - 첫 인자가 명령임. 없으면 `poll`이고 로그는 `poll.log`, 그 밖의 명령은 `<명령>-cron.log`
  - 표준 출력이 터미널이면 로그 파일 대신 화면에 냄
- cron이나 타이머와 같은 PATH로 `doctor`를 보려면 그 PATH만 주고 실행함
  - `env -i HOME="$HOME" PATH='<crontab이나 유닛의 PATH>' sh ~/factory-projects/poll.sh doctor`
  - 손으로 친 `factory doctor`는 셸의 PATH로 도구를 찾아 cron에서만 없는 도구(2026-12-18의 `golangci-lint`)를 놓침
  - 2026-12-18에 이렇게 돌려 nvm 아래 깔린 `codex`가 crontab 예시의 PATH에 없는 것을 찾음
  - 같은 때 `USER`가 없으면 `claude`가 키체인 로그인을 읽지 못하는 것도 찾음(`LOGNAME`만으로는 안 됨). `poll.sh`가 비어 있는 `USER`를 `id -un`으로 채움
  - `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`로 자동 업데이트와 텔레메트리를 비활성화함
  - `ANTHROPIC_API_KEY`는 지움
- cron은 `examples/personal/crontab`, systemd는 `examples/personal/systemd/`, launchd는 `examples/personal/launchd/com.example.factory-poll.plist`(10분마다 poll)가 이 스크립트를 부름
  - 토큰 값은 crontab, 유닛 파일, plist 어디에도 적지 않음
- 명령에 `--bare`를 함께 쓰면 `claude`가 `CLAUDE_CODE_OAUTH_TOKEN`을 읽지 않음
- 에이전트 명령은 `--permission-mode dontAsk --allowedTools <목록>`임
  - `dontAsk`는 목록에 없는 도구 호출을 묻지 않고 거부하고 실행은 계속함
  - 목록에는 파일 읽기·편집 도구와 검증 명령(`Bash(go test:*)` 등)만 둠
  - `acceptEdits`는 셸 명령을 허용하지 않아 에이전트가 테스트를 돌리지 못함
  - `bypassPermissions`는 격리가 없는 방식에서 범위가 너무 넓음
  - 리뷰어는 `Read,Glob,Grep`만 씀

- 위 내용은 Claude Code 문서(code.claude.com, 2026-12-09)에서 확인함
- 구독 토큰으로 실제 실행은 아직 못 함

#### 사용량 한도에 걸렸을 때

- 에이전트나 리뷰어 명령이 0이 아닌 코드로 끝나고 출력의 한 줄이 한도 패턴에 맞으면 사용량 한도로 봄
- 그 실행은 시도 수를 세지 않고 `interrupted`로 닫고, 일감을 `ready`로 되돌림
  - 재작업이면 `review` 그대로이고 다음 `poll`이 같은 수정 요청을 다시 반영함
- 그 `poll`은 남은 이어 가기, 재작업, 새 일감을 시작하지 않음
  - 결말 확인과 검토 알림만 함
- 진행 로그에 `사용량 한도로 멈춤: <맞은 줄>`을 남김
- 알림은 하루 한 번 보냄
- 한도가 아닌 에이전트 오류는 전처럼 `failed`임

```yaml
agent:
  command: [...]
  limit_patterns: ['(?i)hit your (session|weekly|usage) limit|usage_limit_reached']   # 적지 않으면 이 값
```

- 패턴은 JSON이 아닌 줄(표준 오류 등)과 JSON 오류 결과(`"is_error": true`)의 `subtype`·`errors`·`api_error`·`api_error_type`에만 맞춤
  - 에이전트가 쓴 답 글(`result`)에 한도 문구가 있어도 한도로 보지 않음
  - `api_error`와 `api_error_type`은 한도 패턴에만 쓰고 일시 오류 패턴에는 쓰지 않음

- `usage_limit_reached`는 claude 2.1.346의 `-p --output-format json`이 5시간 한도에 걸렸을 때 낸 실제 출력(2026-12-15)으로 확인함
  - 그 출력은 `"subtype":"success"`, `"is_error":true`, `"api_error_type":"rate_limit_error"`, `"api_error":"usage_limit_reached"`이고 `errors`가 없음
  - 문구 `You've hit your 5-hour limit · resets 6:30pm (Asia/Seoul)`은 `result`에만 있음
- `hit your ... limit`은 Claude Code 문서의 대화형 메시지(`You've hit your session limit`, `You've hit your weekly limit`)에서 골랐고 실제 출력으로는 확인하지 못함
- 다른 한도 출력을 직접 확인하려면 한도에 걸린 날 `poll.log`의 `실패:` 줄이나 `sqlite3 .factory/journal.db "select detail from steps where name = 'agent' and ok = 0 order by id desc limit 1"`의 글을 보고, 한도를 가리키는 줄에 맞게 `limit_patterns`를 고침

#### 일시 오류로 끝났을 때

- `agent.retries`를 적으면 에이전트나 리뷰어 명령이 0이 아닌 코드로 끝나고 출력이 일시 오류 패턴에 맞을 때 같은 작업 폴더에서 같은 지시로 다시 부름
  - 사용량 한도와 자기 상한(`error_max_budget_usd`, `error_max_turns`)은 다시 부르지 않음
  - 다시 부를 때마다 진행 로그에 `에이전트 명령이 일시 오류로 끝나 1m0s 뒤 다시 부릅니다 (1/2): <맞은 줄>`을 남김
  - 다 써도 실패하면 전처럼 `failed`이고 오류에 `(일시 오류로 N번 다시 불렀음)`을 붙임
- 패턴은 JSON이 아닌 줄(표준 오류 등)과 JSON 오류 결과(`"is_error": true`)의 `subtype`·`errors`에만 맞춤
  - 에이전트가 쓴 답 글(`result`)에 `overloaded` 같은 낱말이 있어도 다시 부르지 않음
- 실패한 호출의 비용과 턴 수는 마지막 출력에 더해 그 단계에 적고 `max_cost_usd` 셈에 넣음
  - 마지막 출력이 JSON 객체가 아니면 더할 자리가 없어 앞 호출 몫이 남지 않음

```yaml
agent:
  command: [...]
  retries: 2                  # 적지 않으면 0 (다시 부르지 않음)
  retry_delay_seconds: 60     # 적지 않으면 60
  transient_patterns: ['(?i)overloaded', '(?i)api error: 5\d\d', '(?i)(econnreset|etimedout|socket hang up)']   # 적지 않으면 이 값
```

- 기본 패턴은 Anthropic API의 과부하(529 `overloaded_error`)와 5xx, 연결 끊김 오류 이름에서 골랐음
  - `claude -p`의 실제 출력으로는 확인하지 못함

### 이미지

```sh
docker build -t factory-proxy images/proxy
docker build -t factory-agent images/agent                              # Claude Code + git
docker build -t factory-agent --build-arg JAVA=17 images/agent          # + JDK 17
docker build -t factory-agent --build-arg GO_VERSION=1.27.5 images/agent
docker build -t factory-agent-go --build-arg GO_VERSION=1.27.5 --build-arg GOLANGCI_LINT_VERSION=2.15.0 images/agent   # + golangci-lint
docker build -t factory-agent-python --build-arg PYTHON=3 images/agent                                                # + python3
```

- Claude Code는 빌드 인자 `CLAUDE_CODE_VERSION`(기본 `2.1.332`, 2026-12-14의 npm stable 태그)으로 고정함
  - 올릴 때는 `--build-arg CLAUDE_CODE_VERSION=<새 버전>`으로 빌드해 일감 몇 개를 돌려 본 뒤 Dockerfile의 기본값을 고침

- 빌드 인자는 함께 줄 수 있음
- 대상 레포의 검증 명령이 부르는 도구가 이미지에 있어야 함
  - `doctor`가 검증 명령이 부르는 도구를 이미지 안에서 찾음(「대상 레포 명령」 줄)

- `GO_VERSION`은 대상 레포 `go.mod`의 `go` 줄 이상으로 줌
  - 낮으면 Go가 그 버전의 도구 모음을 내려받으려 함
  - 받은 파일의 SHA-256을 확인한 뒤 풂. Dockerfile에 든 체크섬은 1.27.5의 것임
  - 다른 버전은 `https://go.dev/dl/?mode=json`에서 `GO_SHA256_AMD64`와 `GO_SHA256_ARM64`를 함께 줌. 맞지 않으면 빌드가 멈춤
- `GOLANGCI_LINT_VERSION`은 릴리스 파일을 받아 SHA-256을 확인한 뒤 넣음
  - Dockerfile에 든 체크섬은 2.15.0(CI와 같은 버전)의 것임
  - 다른 버전은 그 릴리스의 `checksums.txt`에서 `GOLANGCI_LINT_SHA256_AMD64`와 `GOLANGCI_LINT_SHA256_ARM64`를 함께 줌
  - 값이 맞지 않으면 빌드가 멈춤
- `PYTHON=3`은 Debian의 `python3` 패키지를 넣음

#### 일감 본문 규칙

- 일감 본문에는 `## 완료 조건` 절과 목록 항목이 있어야 함
  - 없으면 접수하지 않고 사유를 코멘트로 남김
- 완료 조건, 필수 절, 고쳐도 되는 경로, `테스트 삭제 허용`은 코드 블록과 각주(`[^이름]:`) 밖에 적은 것만 읽음. 네 칸 들여쓴 줄도 GitHub 화면에서 코드 블록이면 읽지 않음(SPEC §5)
- 고쳐도 되는 경로를 각주에 적으면 일감이 돌지 않음. 각주 밖의 본문에 적음
- 일감 본문의 `## 범위` 절(제목에 `범위`나 `scope`)에 `고쳐도 되는 경로` 또는 `allowed paths`로 시작하는 항목을 두면 에이전트가 그 밖을 고쳤을 때 올리지 않고 `escalated`로 멈춤
  - 패턴은 그 줄에서 백틱으로 감싼 값만 읽음(``- 고쳐도 되는 경로: `docs/`, `README.md` ``)
  - 고쳐도 되는 경로의 패턴은 보호 경로와 같은 모양을 읽되 넓히지 않음(SPEC §2의 5)
  - 빈 값, 공백이나 제어 문자가 든 값, 256자를 넘는 값이 있으면 접수하지 않고 사유를 코멘트로 남김. 이름에 공백이 든 파일은 그 자리에 `?`를 적음(`docs/my?file.md`)
  - 숨은 글을 지운 뒤 고쳐도 되는 경로가 화면에 보이는 것과 달라지면 접수하지 않음. 본문에 `<!--`를 글자로 적을 때는 코드 블록이나 인라인 코드에 넣음(SPEC §5)
  - `/`로 끝나면 그 폴더 아래 전부, 그 밖은 경로 전체와 맞을 때만 허용함
  - `/`가 있으면 맨 위부터 맞추는 경로 glob, 없으면 어느 폴더에 있든 그 이름의 파일임
  - `**`는 폴더 0개 이상임
  - `internal/*`는 `internal/a.go`만 허용함
  - 준비 명령이 다시 쓴 잠금 파일은 범위 밖이어도 멈추지 않음
  - 항목이 없으면 검사하지 않음
- 일감 화면에 나오지 않는 글은 지운 뒤 읽음(SPEC §5)
  - HTML 주석, 보이지 않는 문자, 링크 정의의 제목, 아무 데서도 쓰지 않는 링크 정의
- 에이전트가 테스트 파일을 지웠거나 테스트 파일에 건너뛰기 표시(`t.Skip(`, `@Disabled`, `pytest.mark.skip`, `.skip(`, Go 빌드 제약 등)를 더했으면 검증 전에 그 시도를 끝냄
  - 다음 시도에 어느 파일인지 적어 되돌리라고 시킴
  - 시도를 다 쓰면 `escalated`(원인 `tests_weakened`)
  - 판정은 diff 글자로만 하고 에이전트의 설명이나 리뷰어 판정은 보지 않음
- 테스트를 지우는 것이 맞는 일감이면 일감 본문에 `테스트 삭제 허용`으로 시작하는 줄을 둠(`- 테스트 삭제 허용: 낡은 패키지를 걷어냄`)
  - 그러면 이 판정을 건너뛰고 검토 요청 본문에 경고만 넣음
  - 목록 항목이어도 되고 어느 절이든 됨
  - 문장 가운데나 백틱 안에 나온 것은 세지 않음
  - 허용은 일감 본문에서만 읽음
  - 단언 줄이 준 것과 테스트 실행 설정 파일을 바꾼 것은 허용 줄과 상관없이 경고만 넣음
- 이 저장소의 GitHub 이슈는 「에이전트 일감」 양식(`.github/ISSUE_TEMPLATE/agent-task.md`)으로 씀
  - 구현 세션이 이슈만 보고 일할 수 있게 목적, 배경과 사실, 완료 조건, 범위, 검증, 멈춤 조건 같은 절을 미리 둠
  - 채우지 않은 양식도 접수 조건은 통과하므로 `ready`를 붙이기 전에 사람이 채웠는지 봄

### 고정한 일감으로 설정 견주기

- 지시문, 모델, 리뷰 설정, 위키 규범을 바꾼 뒤 나아졌는지를 같은 일감으로 다시 돌려서 봄
- 에이전트의 결과는 돌릴 때마다 달라서 한 번의 성공과 실패로는 가를 수 없음. 사례마다 여러 번 돌려 성공 수를 견줌
- 실제 이슈, PR, 알림, 운영 저널에는 닿지 않음(SPEC §2-5)

```sh
factory -c base/factory.yaml replay run -label base -cases ../cases -n 3
factory -c cand/factory.yaml replay run -label cand -cases ../cases -n 3
factory replay compare -a base -b cand results.csv
# 지금 지시가 짧은 대조 지시보다 나은지
factory -c cand/factory.yaml replay run -label control -control -cases ../cases -n 3
factory replay compare -a control -b cand results.csv
```

- 사례 폴더

```
cases/
  login-message/
    case.yaml      # repo, base_sha, holdout. 꺼낸 사례는 source
    task.md        # 로컬 md 일감과 같은 모양
    holdout/       # 선택. holdout 명령 전에 올라간 커밋 위에 얹을 파일
```

```yaml
# case.yaml
repo: https://github.com/누구/레포.git
base_sha: 3f2a9c1            # 저널 runs.base_sha
expect: published            # published(기본) | halted
split: dev                   # dev(기본) | test
holdout:
  - go test ./internal/login/ -run TestHiddenMessage
```

- `base_sha`는 그 일감을 처음 돌렸을 때의 커밋임
  - ontology로 꺼냄: `ontology -d .factory/journal.db list run task_id=42`
- holdout은 에이전트가 보지 못하는 확인임
  - 팩토리의 검증은 통과했는데 holdout에서 실패한 실행이 거짓 성공임
  - 사례 폴더를 대상 레포나 `memory.dir` 안에 두면 에이전트가 읽으므로 따로 둠
  - holdout 명령은 검증 명령과 같은 방식으로 실행됨. `sandbox.kind`가 `docker`면 컨테이너 안에서 네트워크가 닫힌 채 비밀값 없이, `host`면 격리 없이 이 컴퓨터에서 실행됨
- 결과는 `results.csv`에 실행마다 한 줄씩 덧붙음
  - 중간에 멈춰도 끝난 실행은 남음
  - 끝난 칸(정체, 사례, 사례 해시, 회차)은 다시 돌지 않음. `-n`을 3에서 10으로 올리면 7번만 돎
  - 정체는 설정과 에이전트가 보는 지시의 해시임. 지시를 고치면 새 칸으로 재고 옛 줄은 남음
  - 에이전트 명령이 부르는 스크립트나 에이전트 CLI의 판이 바뀐 것은 정체가 알지 못함. `-label`을 바꾸고 새 `-out`에 잼
  - 옛 10열 결과 파일에는 덧붙이지 않음
- `compare`는 사례마다와 합계의 성공 수, 거짓 성공 수, 시도 수 중앙값, 비용 합, Fisher 정확 검정의 p를 냄
  - 후보가 기준보다 나쁘고 그 차이가 유의하면(`-alpha`, 기본 0.05) 3으로 끝남
  - `expect: halted`는 모호한 일감, 이미 된 일감, 범위 밖처럼 PR이 나오면 안 되는 사례임. 멈춘 까닭을 알고 멈춰야 성공임
  - 성공과 실패가 섞였거나 마지막 시도에서 성공한 사례는 `경계 사례`로 따로 보임. 안내 줄의 `-only`, `-n`을 두 설정에 모두 돌림
  - `split: test` 사례는 지시를 고치는 동안 돌리지 않음. 결정을 확인할 때 `-split test`로 돌리고 `compare -split test`는 합계, p, 판정만 냄
  - 반복이 3번이면 3/3 대 0/3도 p = 0.1이라 유의하지 않음. 가르려면 사례를 늘리거나 반복을 늘림
- 실제 에이전트로 돌리면 사례 수 × 반복 수만큼 사용량을 씀

#### 반려한 PR을 사례로 꺼내기

```sh
factory -c <설정> replay extract -out ../drafts -since 4w
```

- 사람이 수정을 요청했거나 병합 없이 닫은 팩토리 PR이 `pr-<번호>/` 초안이 됨(SPEC §2-5). `publisher.kind: github`와 `GITHUB_TOKEN`이 필요함
- 순서
  1. `review.md`와 `source` 주소를 읽고 무엇이 잘못이었는지 봄. 닫은 까닭을 PR의 일반 댓글에만 적었으면 `review.md`에 없음
  2. PR을 내지 말았어야 하는 일감이면 `expect: halted`로 바꿈. 아니면 그 잘못을 잡는 `holdout`을 씀
  3. `task.md`는 꺼낸 때의 일감 글임. 첫 실행 뒤에 이슈를 고쳤으면 되돌림
  4. `draft: true` 줄을 지우고 사례 폴더로 옮김
- 이미 있는 `pr-<번호>/`는 덮지 않음

#### 재생이 필요한 변경

- 이 저장소의 PR이 아래를 바꾸면 PR 본문의 「재생 결과」에 `replay compare` 출력을 붙임
  - 에이전트에게 주는 지시문: `internal/pipeline/prompts.go`, 명세 검사 지시(`internal/pipeline/speccheck.go`)
  - 에이전트와 리뷰어를 부르고 답을 읽는 곳: `internal/agent/`
  - 리뷰 판정과 재작업 흐름: `internal/pipeline/pipeline.go`의 리뷰 단계
  - 설정 기본값: 시도 수, 문맥 상한, 리뷰 설정의 기본값
- 그 밖의 변경(문서, 저널, 조회 명령, 일감 창구 어댑터)은 붙이지 않음
- 반려 PR에서 꺼낸 사례는 `dev`에 두고 함께 돌림. 고친 지시에서 같은 반려가 다시 나오는지 보는 것임
- CI에서는 돌리지 않음. 실제 에이전트 사용량이 들고 구독 토큰을 CI에 둘 수 없음
- 위키 규범을 바꿨을 때도 같은 방법으로 잼. 순서는 llm-wiki README에 있음

### 로컬 md 일감

- `tracker: {kind: localmd, dir: tasks}`로 두면 `tasks/<ID>.md`가 일감임

```markdown
---
title: 로그인 실패 메시지 고치기
status: ready
priority: high
blocked_by: [T-1]
kind: bug          # 선택. 결함을 고치는 일감
---
설명

## 완료 조건

- 비밀번호가 틀리면 401과 `invalid_credentials`를 돌려준다
```

- `agent.ask_questions: true`면 구현 지시 규칙에 한 줄이 더해짐
  - 완료 조건만으로 정할 수 없고 되돌리기 어려운 선택이 있으면 파일을 바꾸지 말고 줄마다 `FACTORY_QUESTION: <질문>`을 적으라는 것임
  - 답에 그 줄이 있으면 `blocked`(원인 `question`)로 멈추고 일감 코멘트에 `질문` 머리말과 질문 목록을 남김
  - 사람이 일감 글에 답을 적고 `ready`로 되돌리면 처음부터 다시 함
  - `FACTORY_BLOCKED:`가 함께 있으면 그쪽이 먼저임
  - 재작업에서는 쓰지 않음
  - 모델이 모호한 일감을 잘 알아채지 못한다는 조사 결과(#104)가 있어 켜도 질문이 드물 수 있음
  - 적지 않으면 지시도 판정도 전과 같음

- 구현 에이전트는 셸로 파일을 지울 권한이 없음
  - 지울 파일은 답에 줄마다 `FACTORY_DELETE: <저장소 기준 상대 경로>`로 적음(구현 지시 규칙에 늘 들어감)
  - 파이프라인이 변경을 모으기 전에 작업 폴더에서 그 파일을 지움
  - 지운 파일은 diff에 삭제로 나와 보호 경로·범위·비밀값 검사를 다른 변경과 똑같이 거침
- 지우지 않고 그 사유를 다음 시도의 지시에 넣는 경우
  - 절대 경로
  - 작업 폴더를 벗어나는 경로
  - 디렉터리
  - 심볼릭 링크를 따라 작업 폴더 밖을 가리키는 경로
  - `.git` 아래
  - 없는 파일
- `FACTORY_BLOCKED:`나 질문으로 멈추는 답이면 지우지 않음

- `kind: bug`(GitHub에서는 `bug` 레이블, Jira에서는 이슈 유형 Bug)인 일감은 고치는 것만으로 올라가지 않음
  - 바뀐 테스트 파일만 고치기 전 코드에 얹어 검증 명령을 돌렸을 때 실패해야 함
  - 테스트 없이 고쳤거나 고치기 전에도 통과하는 테스트면 다시 시킴

- 결함 일감이 아니어도 테스트 파일과 그 밖의 파일을 함께 바꾸면 검증 통과 뒤 바뀐 테스트 파일만 고치기 전 코드에 얹어 검증 명령을 한 번 더 실행함
  - 결과는 저널의 `repro` 단계와 검토 요청 본문, 리뷰 지시에 `변경 전 확인: ...` 한 줄로 남김
  - 통과해도 다시 시키지 않음
  - 새 기능의 테스트는 고치기 전 코드에서 컴파일조차 안 돼 「실패했습니다」로 나오므로 약한 신호임
  - 검증 명령 한 번만큼 시간이 더 듦

- 검토 요청 본문에는 `테스트 변경:` 줄 다음에 `변경 크기: 파일 N개, 추가 A줄, 삭제 D줄 (테스트 파일 추가 a줄, 삭제 d줄)`이 붙음
  - diff 글자로 세고(재작업은 브랜치와 base의 갈림점 기준 전체 변경), 이진 파일은 줄 0, 잠금 파일도 그대로 셈
  - 크기로 막거나 다시 시키지는 않음

- 대상 레포의 지시 파일(`AGENTS.md` 등)에 「문서와 코드가 다르면 `문서 불일치:` 줄에 적는다」를 두면 그 줄이 남음
  - 구현 에이전트의 마지막 답에서 `문서 불일치:`로 시작하는 줄(목록 기호, 인용 `>`, 굵은 글씨 허용)을 뽑아 검토 요청 본문의 코드 블록, 저널 `agent` 단계, 실행 기록에 적음
  - 본문에서만 `@user`, `#1`을 `@ user`, `# 1`로 끊음. 본문이 스쿼시 병합의 커밋 메시지가 되면 코드 블록 안의 언급과 이슈 닫기도 동작할 수 있기 때문임
  - 에이전트가 오류로 끝난 답의 줄도 저널 `agent` 단계와 실행 기록에 적음
  - 줄이 없으면 본문은 그대로임
  - 재작업에서는 GitHub PR 본문을 고치지 않으므로 새 줄은 저널과 실행 기록에만 남음

- 올릴 내용(재작업은 base 기준 전체)에 의존성 선언이나 잠금 파일이 있으면 본문이 `## 의존성 변경` 절로 시작함
  - `의존성 선언이나 잠금 파일이 바뀌었습니다. 새 패키지 이름과 받는 주소를 병합 전에 직접 확인해 주세요.` 한 줄 뒤에 그 경로를 이름 순으로 늘어놓음
  - 파일은 경로의 마지막 이름으로 고름: `go.mod`, `go.sum`, `package.json`, `package-lock.json`, `npm-shrinkwrap.json`, `pnpm-lock.yaml`, `yarn.lock`, `bun.lock`, `requirements*.txt`, `pyproject.toml`, `uv.lock`, `poetry.lock`, `Pipfile`, `Pipfile.lock`, `Cargo.toml`, `Cargo.lock`, `Gemfile`, `Gemfile.lock`, `build.gradle`, `build.gradle.kts`, `gradle.lockfile`, `pom.xml`
  - 준비 명령이 다시 쓴 잠금 파일과 지운 파일도 듦
  - 경로는 한 줄에 하나씩 인라인 코드로 적음
  - 경로에 줄바꿈 같은 출력되지 않는 문자가 있으면 Go 따옴표 표기(`"x\n## y/package.json"`)로 바꿈
  - 백틱이 있으면 더 긴 백틱으로 감싸 경로가 제목이나 링크로 보이지 않게 함
  - 경로만 적고 바뀐 줄은 싣지 않으며 막지도 않음
  - 잠금 파일 안의 바뀐 주소는 사람이 diff에서 봄

## 상태 폴더

- `factory.yaml` 옆 `.factory/`에 저널(`journal.db`), 잠금, 작업 폴더가 생김
- `scout`는 점검마다 지난 결과를 `checks-baseline.json`에 둠. 지우면 처음부터 다시 봄
- 저널은 SQLite 파일이라 `sqlite3 .factory/journal.db 'select * from steps'`로 볼 수 있음

- 작업 폴더(`.factory/work/<일감>/`)에는 일감마다 clone 하나, 사본 둘, 의존성 폴더가 남음
- 실행이 끝나도 저절로 지우지 않으므로 `factory clean`으로 결말이 난 일감의 폴더를 지움
  - 검토 요청이 병합되거나 닫혔다고 저널에 적힌 일감만 지움
  - 검토를 기다리거나 사람에게 넘어간 일감의 폴더는 두므로 사유를 볼 수 있음
  - 결말은 GitHub PR일 때만 적혀서 로컬 기록 창구에서는 지우는 것이 없음
  - cron에 걸어도 됨(`factory -C . clean`)

## 확인한 것과 못 한 것

확인함 (2026-12-08)
- 정적 분석과 테스트: `gofmt`, `go vet`, `golangci-lint` 0건, `go test ./...` 통과
- Docker 격리로 끝까지 실행(alpine 이미지, 로컬 md 일감)
  - 준비 단계만 네트워크가 열림
  - 검증 단계는 네트워크 닫힘·루트 아님·Docker 소켓 없음
  - 에이전트에 호스트 환경변수와 홈 폴더가 안 보임
- 실행 중 Ctrl-C
  - 컨테이너가 남지 않음
  - 다음 `poll`이 이어 감
- 동시에 둘 띄우면 두 번째가 거절됨
- 위키 레포(llm-wiki) 사본을 대상으로 실행(격리 없이)
  - 정상 페이지 추가는 올라감
  - `norms/`를 바꾸면 보호 경로로 멈춤
  - 검사기가 실패하면 시도를 다 쓴 뒤 멈춤
  - 이때 한글 경로가 보호 경로 비교에서 빠지는 결함을 찾아 고침

- 네트워크 허용 목록(curl 이미지)
  - 허용한 호스트는 통과
  - 다른 호스트는 프록시가 거절
  - 프록시를 거치지 않은 직접 접속은 실패
  - 실행 뒤 프록시 컨테이너와 네트워크가 남지 않음
- 에이전트 이미지 빌드(1.11GB)
  - 컨테이너 안에서 루트가 아닌 사용자로 Claude Code 2.1.337이 뜸
  - 키가 없으면 "Not logged in"으로 끝남
- 프로젝트 두 개를 `-C`로 실행(`poll`, `scout`, 재작업)
  - `scout`로 실패한 점검이 draft 일감 하나가 됨
  - `scout`를 다시 돌려도 중복 없음
  - draft는 `poll`이 건드리지 않음
  - `ready`로 올리면 처리함
  - 로컬 수정 요청 파일로 재작업하면 같은 브랜치에 커밋 하나가 더 올라감
  - 같은 요청을 두 번 반영하지 않음

확인함 (2026-12-09, 별도 코드 리뷰에서 나온 결함을 고친 뒤)
- 고친 것마다 회귀 테스트를 두었고, 수정을 되돌리면 그 테스트가 실패하는 것을 확인함
  - 에이전트가 하위 폴더에 만든 저장소의 설정 명령이 호스트에서 실행되던 것
  - 보호 파일을 다른 이름으로 옮기면 안 걸리던 것
  - 폴더 규칙이 같은 이름의 심볼릭 링크를 못 잡던 것
  - 멈춘 명령을 실패로 닫던 것
  - 원격에 작업 브랜치가 남아 있으면 push가 거절되던 것
  - 닫히지 않은 실행이 있는데 같은 수정 요청을 또 반영하던 것
  - 검증 출력이 태그 없이 다음 지시에 들어가던 것
- 허용 목록을 켠 Docker 실행 도중 SIGTERM
  - 에이전트 컨테이너·프록시·네트워크가 남지 않음
  - 실행은 열린 채 남음
- `doctor`: 격리 없는 방식과 Docker 방식에서 통과·실패가 맞게 나옴
- `doctor`의 API 키 알림(격리 없이, 가짜 값)
  - 에이전트 명령이 `claude`이고 `ANTHROPIC_API_KEY`가 있으면 알림 한 줄이 붙고 0으로 끝남
  - 키가 없거나 명령이 `sh`면 전과 같은 출력
  - 그 키로 실제 과금되는지는 에이전트를 돌려 확인하지 않음(Claude Code 문서의 인증 우선순위가 근거)

- 검증 폴더 분리(Docker)
  - 에이전트가 홈 폴더의 파일과 `.gitignore`에 걸리는 파일을 바꿨지만 검증은 준비 직후의 홈과 올릴 내용만 보고 통과함
  - 에이전트 쪽 홈은 바뀐 값, 검증 쪽 홈은 준비 직후 값이었음
- 실행 중 SIGKILL
  - 에이전트 컨테이너·프록시·네트워크가 남음
  - 다음 `poll`이 시작하면서 지운 뒤 그 일감을 처음부터 다시 해서 올림

- colima를 쓰면 `factory.yaml`을 홈 폴더 아래에 둠
  - colima는 홈 폴더만 컨테이너와 공유해서, 다른 곳(`/tmp` 등)에 두면 컨테이너가 작업 폴더에 쓰지 못함

- 실제 Claude Code로 끝까지 실행(격리 없이, 이 컴퓨터에 로그인된 `claude -p`, 임시 Python 레포)
  - 구현 23초·검증·리뷰 8초 뒤 올라감
  - 로컬 수정 요청을 반영해 같은 브랜치에 커밋 하나 추가
  - 완료 조건이 모순인 일감은 `FACTORY_BLOCKED`로 멈추고 브랜치를 만들지 않음
- 실행 기록을 위키로 되돌리는 고리(llm-wiki 사본, 실제 Claude Code)
  - 실행 기록을 원본으로 들여옴
  - `scout`가 "요약 안 된 원본" 점검 실패로 draft 일감을 만듦
  - 그 일감을 `ready`로 올림
  - 에이전트가 원본에 적힌 것만으로 관찰 페이지와 목차 한 줄을 써서 올림
  - 그 브랜치에서 위키 검사기와 점검이 모두 통과함
- 이 레포의 사본을 대상으로 실행(격리 없이, 실제 Claude Code)
  - "cmd/factory 설정 읽기 테스트 추가" 일감이 구현 50초·검증 19초·리뷰 15초 뒤 한 번에 올라감
  - 올라온 `cmd/factory/main_test.go`는 사람이 읽고 이 레포에 가져옴

확인함 (2026-12-09, 실제 GitHub의 비공개 테스트 레포, 격리 없이 실제 Claude Code)
- 이슈(`ready` 레이블)를 `poll`로 처리
  - PR이 열리고 본문에 `Closes #1`이 들어감
  - 이슈에 `status:review` 레이블과 주소 코멘트가 붙음
  - 다시 `poll`해도 아무 일도 없음
- 재작업
  - 자기 PR에는 "Request changes"를 낼 수 없어서(GitHub가 거절) `/rework`로 시작하는 일반 리뷰를 받게 고침
  - 그 리뷰의 글과 줄 코멘트 2건이 반영돼 같은 PR에 커밋이 하나 더 올라감
  - 다시 `poll`해도 또 반영하지 않음
- `scout`
  - 실패한 점검이 `factory-check` 레이블의 이슈가 되고 `list`에는 나오지 않음
  - 몇 초 간격으로 연달아 돌렸을 때는 GitHub의 목록 반영이 늦어 이슈가 둘 생김
  - 시간이 지난 뒤에는 중복되지 않음
- `init`
  - GitHub 레포 하나와 로컬 레포 둘에 돌려 프로젝트 설정 초안이 만들어짐
  - 만든 설정은 `allowed_authors`를 채우기 전에는 거절됨
  - 준비·검증 명령 짐작은 Go와 Node만 테스트로 확인함
  - Gradle·Maven·Rust·Python 초안은 실제 레포에서 돌려 보지 않음
- `-j 3`
  - 프로젝트 셋이 3초씩 걸리는 에이전트를 4초에 함께 끝냄
  - 출력 방식을 바꾼 뒤 `doctor`·`list`·`poll`·`scout`·`stats`의 출력이 전과 같은 것을 확인함

확인함 (2026-12-09, 검토 대기 알림, 로컬 md 일감·격리 없이)
- 열이 늘기 전의 바이너리로 올려 둔 저널을 새 바이너리로 열어 `poll`
  - `review_reminder_days`를 적지 않으면 알리지 않음
  - 3으로 적고 저널의 올린 때를 5일 전으로 고치면 "5일째" 알림 한 번
  - 다시 `poll`하면 알리지 않음
  - 알린 때를 3일 전으로 고치면 한 번 더 알림
  - 웹훅 알림으로는 돌려 보지 않음

확인함 (2026-12-09, 준비 명령을 base의 파일로, 로컬 md 일감·격리 없이)
- 에이전트가 첫 실행에서 준비 명령이 부르는 스크립트를 고쳐 올린 뒤 로컬 수정 요청으로 재작업
  - 고치기 전 바이너리는 준비 단계에서 에이전트가 고친 스크립트를 실행함
  - 고친 바이너리는 base의 스크립트를 실행함
  - 두 경우 모두 에이전트의 폴더에는 브랜치의 변경이 그대로 있었고 같은 브랜치에 커밋이 하나 더 올라감
  - Docker 격리로는 돌려 보지 않음

확인함 (2026-12-09, 의존성 선언이 바뀌면 준비 명령을 다시, 로컬 md 일감·격리 없이)
- 실제 Go 모듈 레포(`setup: go mod download all`, `refresh_setup_on: [go.mod, go.sum]`)에서 에이전트가 `go.mod`에 `github.com/google/uuid`를 더하고 그것을 쓰는 코드를 올림
  - 준비 명령이 한 번 더 돌았고 검증(`go build`, `go run`)이 통과함
  - 올라간 브랜치에는 에이전트가 손대지 않은 `go.sum`에 uuid 줄이 들어 있었음
  - 준비 명령을 `go mod download`로 두면 `go.sum`이 채워지지 않아 검증이 실패함
  - Docker 격리로는 돌려 보지 않음

확인함 (2026-12-09, 통계의 기간 조건, 로컬 md 일감·격리 없이)
- 프로젝트 둘에 일감 넷을 `poll`로 돌린 뒤 한 실행의 시작 시각을 저널에서 10일 전으로 고침
  - `stats`는 올라간 실행 2건
  - `stats -since 7d`는 첫 줄에 기간을 적고 1건
  - `-C`와 날짜(`-since 2026-12-09`)로는 프로젝트마다 같은 기간으로 집계
  - `-since week`와 남는 인자는 오류로 끝남
- 주의 수(2026-12-10 목요일에 실행)
  - 실행 넷의 시작을 지난주 월요일 0시, 그 1분 전, 지난주 화요일, 오늘로 둠
  - `stats -since 1w`는 `기간: 2026-11-30 00:00 이후에 시작한 실행`과 3건(`-since 2026-11-30`과 같음)
  - `7d`는 1건
  - `0w`는 `2026-12-07 00:00`부터 1건
  - `digest -since 1w`도 같은 셋을 실음
  - `1.5w`, `-1w`는 오류로 끝남

확인함 (2026-12-10, 자모가 풀린 이름의 문맥 페이지, 로컬 md 일감·격리 없이)
- 문맥 폴더에 이름의 자모가 풀린 `배포 규칙.md`를 두고 제목이 "배포 규칙 고치기"인 일감을 실행
  - 고치기 전 바이너리는 에이전트가 받은 지시에 그 페이지가 없었음
  - 고친 바이너리는 `## 배포 규칙.md` 아래에 본문이 들어 있었음
- 문맥 상한: `max_bytes: 8000`에서 이름순으로 짧은 규범, 12,500바이트 규범, 짧은 규범을 두고 셋의 제목이 모두 나오는 일감을 실행
  - 고치기 전 바이너리는 첫 규범만 지시에 넣고 아무것도 알리지 않았음
  - 고친 바이너리는 첫째와 셋째를 넣고 `T-8 문맥 상한(memory.max_bytes)을 넘어 지시에 넣지 못한 페이지: 배포 절차.md`를 진행 로그에 남김

확인함 (2026-12-09, 여러 프로젝트 요약, 로컬 md 일감·격리 없이)
- 프로젝트 둘에 일감 넷을 `poll`로 돌린 뒤 `-C projects digest -since 7d`
  - 10일 전으로 옮긴 실행은 빠짐
  - 올라간 것 2건과 `escalated` 1건이 `projects/digest.log`에 한 덩어리로 쌓임
  - 프로젝트의 `notify.log`는 줄 수가 그대로
- 내일 날짜를 기간으로 주면 보내지 않고 한 줄만 출력하며 0으로 끝남
- 오류로 끝나는 경우
  - `digest.yaml`이 없을 때
  - `-C`가 없을 때
  - `-since`가 없을 때
  - 웹훅 환경변수가 없을 때
- 웹훅(slack 형식)은 이 컴퓨터에 띄운 수신기로 받아 본문이 출력과 같은 것을 확인함
  - 실제 Slack·Discord로는 보내 보지 않음
- Discord 형식의 긴 요약(올라간 일감 40여 건, 3070자)을 같은 수신기로 받음
  - 고치기 전 바이너리는 메시지 하나가 1900자에서 잘려 뒤의 일감 17건이 없었음
  - 고친 바이너리는 메시지 둘(1846자, 1223자)로 와서 이어 붙이면 출력과 같았음
  - 실제 Discord의 요청 수 제한에 걸리는지는 보지 않음
- 검토 대기와 병합: 한 프로젝트의 결과물 창구를 github로 바꾸고 저널에 병합을 직접 적어 두 항목이 실리는 것을 확인함
  - 실제 GitHub PR이 병합된 저널로는 돌려 보지 않음
  - 그 프로젝트에서 `GITHUB_TOKEN`을 빼면 "읽지 못함"으로 실려 가고 1로 끝남
- 닫힘
  - 같은 방법으로 저널에 병합 없이 닫힘을 직접 적으면 건수 줄에 `닫힘 1`이 붙고 그 일감이 닫힘 묶음에 실림
  - 고치기 전 바이너리는 같은 저널에서 그 일감을 어디에도 싣지 않았음
  - 닫힌 뒤 다시 올린 실행을 저널에 더하면 닫힘에서 빠지고 검토 대기에 실림
  - 실제 GitHub PR을 닫은 저널로는 돌려 보지 않음

확인함 (2026-12-09, 프로젝트 폴더 예시, 격리 없이)
- `examples/personal/`을 `~/.cache` 아래에 복사해 `<계정>`만 채우고 `-C <폴더> doctor`
  - 프로젝트 셋 모두 대상 레포의 브랜치와 `.factory.yaml`, 일감 창구, 명령 `claude`가 통과하고 0으로 끝남
  - `list`와 `digest -since 7d`(소식 없음)도 0으로 끝남
- Docker 쪽 주석을 푼 설정은 설정 검증을 지나 `stats`가 0으로 끝나는 데까지만 봄
  - `poll`과 `run`은 돌리지 않음
  - `crontab`도 cron에 걸어 보지 않음

확인함 (2026-12-18, 실제 세 저장소 운영)
- 폴더: `examples/personal`을 `~/factory-projects`로 복사, 격리 없는 방식, 구독 로그인, `poll.sh`로 손으로 실행
- `poll`
  - llm-wiki #121: 1회차는 두 번째 리뷰어(codex)가 "input is not valid UTF-8"로 거부해 `failed`. 검증 출력을 바이트로 잘라 한글이 깨진 것(#178). 고친 뒤 다시 돌려 시도 1회로 PR이 열림
  - llm-wiki #124: 시도 1회로 PR이 열림. 레이블을 붙이자마자 돌린 첫 `poll`은 GitHub 목록에 아직 없어 가져가지 않았고 다음 `poll`이 가져감
  - 병합 뒤 다음 `poll`이 `검토 요청: merged`를 적고 저널 `settled=merged`, `merged_head=same`
  - 같은 날 네 번째 `poll`의 재작업은 `오늘 시작한 실행이 3개라 재작업을 시작하지 않습니다 (상한 3)`로 멈춤
- `status`, `stats`는 `GITHUB_TOKEN` 없이 0으로 끝남(고치기 전에는 토큰을 요구함, #179)
- `digest -since 1w`: `올라감 1, 사람에게 넘어감 0, 검토 대기 0, 병합 1 (손대지 않음 1)`
- `scout`
  - llm-wiki: 점검 6개 중 「새 원본이 언급하는 관찰 페이지」가 실패해 draft 일감(#125)이 됨
  - software-factory: 「알려진 취약점」(Go 1.27.4 표준 라이브러리)과 「테스트 보강」이 실패해 draft 일감(#181, #182)이 됨. #181은 Go 1.27.5로 올려 닫음
  - ontology: `.factory.yaml`에 `checks`가 없어 아무것도 하지 않음. 뒤에 점검을 더함

확인함 (2026-12-18, 리눅스 주기 실행)
- `debian:bookworm-slim` 컨테이너에서 systemd를 PID 1로 띄우고 일반 사용자로 테스트
  - `factory`는 `CGO_ENABLED=0 GOOS=linux`로 교차 빌드함(SQLite 드라이버가 순수 Go라 C 컴파일러가 필요 없음)
  - 일감 창구는 로컬 md, 에이전트는 `sh -c 'echo hi > hello.txt'`, GitHub 토큰은 `~/.config/factory/github-token`의 가짜 값
- systemd 사용자 타이머
  - `systemd-analyze --user verify`가 유닛 여섯 개를 오류 없이 통과
  - `loginctl enable-linger` 뒤 `systemctl --user enable --now`로 타이머 셋을 활성화함
  - poll 타이머가 혼자 불러 `ready` 일감을 처리하고(`published`), 다음 실행이 끝난 시각부터 10분 뒤로 잡힘
  - scout 서비스는 `scout-cron.log`, digest 서비스는 `digest-cron.log`와 `digest.log`(`{kind: log}`)에 남김
- cron
  - `examples/personal/crontab`의 poll 줄을 매분으로 바꿔 걸자 cron이 그 사용자로 `poll.sh`를 불러 일감을 처리함
- 실제 GitHub와 실제 Claude Code로는 리눅스에서 돌려 보지 않음
  - 리눅스 서버에서는 `claude setup-token`으로 받은 토큰과 GitHub 토큰을 파일로 둠(`poll.sh`)

확인함 (2026-12-18, Docker 방식 끝까지, 가짜 에이전트)
- 로컬 bare 저장소, 로컬 md 일감, `sandbox: docker`(`factory-agent-go`, `agent_allow: [api.anthropic.com]`, `factory-proxy`)로 `poll`
- 에이전트 자리에 `sh -c`로 `curl` 세 번과 파일 쓰기를 넣음. 실제 Claude Code는 구독 토큰이 없어 돌리지 않음
- 결과: `published`(시도 1회). 에이전트 컨테이너 안에서
  - `api.anthropic.com` 404(프록시를 거쳐 닿음), `example.com`·`github.com` 차단됨
  - `id -u`는 501(이 컴퓨터 사용자). root가 아님
- 검증은 네트워크 없는 컨테이너에서 `go version`과 `! curl … https://example.com`을 통과
- 끝난 뒤 `factory.owner` 표가 붙은 컨테이너와 `factory-net-` 네트워크가 남지 않음
- 테스트 폴더가 `/private/tmp` 아래일 때는 에이전트가 `Permission denied`로 실패함. 이 컴퓨터의 Docker 엔진(VM 안 Ubuntu)이 그 폴더를 root 소유로 공유하기 때문. 이 일로 `doctor`에 「작업 폴더 쓰기」를 더함

확인함 (2026-12-18, Docker 이미지와 허용 목록)
- `docker build`로 `factory-proxy`, `factory-agent-go`(`GO_VERSION=1.27.4`, `GOLANGCI_LINT_VERSION=2.15.0`), `factory-agent-python`(`PYTHON=3`)을 만듦
- `examples/personal/llm-wiki`의 Docker 주석을 푼 설정(`second_reviewer`를 지움)으로 `doctor`
  - docker 데몬, 이미지 둘, 대상 레포, `.factory.yaml`, 일감 창구, 명령 `claude`가 통과함
  - `CLAUDE_CODE_OAUTH_TOKEN`이 비어 있어 실패하고 1로 끝남
- 팩토리의 `openEgress`, `Args`와 같은 옵션(`--internal` 네트워크, `--cap-drop ALL`, `--user`)으로 프록시와 에이전트 컨테이너를 손으로 띄워 `curl`
  - `api.anthropic.com` 404, `platform.claude.com` 200, `claude.ai` 403: 셋 다 닿음
  - `example.com`, `github.com`: 프록시가 막음
  - 프록시 없이와 `--network none`: 어디에도 못 나감
- 이미지 안의 `claude --version`: `2.1.332 (Claude Code)`

못 함
- 실제 Jira에 붙이는 것
  - Jira 어댑터는 Atlassian이 공개한 API 명세 파일(2026-12-09 받음)에서 경로·파라미터·응답 모양을 확인하고 가짜 HTTP 서버로만 테스트함
  - GitHub 때처럼 실제로 붙여야 드러나는 문제가 있을 수 있음
- 다른 사람이 낸 "Request changes" 리뷰로 하는 재작업
  - 계정이 하나라 테스트하지 못함
  - 가짜 서버로만 테스트함
- 실제 코딩 에이전트를 Docker 안에서 돌리는 것
  - API 키나 구독 토큰이 필요함
  - `claude -p`가 환경변수의 키나 토큰과 프록시 환경변수로 동작하는지 이때 확인해야 함
  - 구독 토큰일 때 `agent_allow`에 필요한 최소 호스트가 무엇인지도 이때 확인해야 함
- 에이전트 이미지의 `GOLANGCI_LINT_VERSION`, `PYTHON` 빌드 인자로 이미지를 만드는 것
  - golangci-lint를 받아 체크섬을 확인하고 푸는 단계는 이 컴퓨터의 sh로 돌려 봄(아키텍처 둘 통과, 틀린 체크섬·모르는 아키텍처·없는 버전은 0이 아닌 코드)
  - `docker build`는 2026-12-18에 돌려 통과함(위 「확인함」). 그 기록의 빌드는 `GO_VERSION=1.27.4`이고 Go 체크섬 확인을 넣기 전임
  - Go 체크섬 확인을 넣은 뒤 `GO_VERSION=1.27.5`로 다시 빌드해 이미지 안 `go version`이 `go1.27.5 linux/arm64`이고, 체크섬을 틀리게 주면 빌드가 1로 멈추는 것을 확인함(#183)
- Spring·Rust·프런트 레포를 대상으로 한 실행
