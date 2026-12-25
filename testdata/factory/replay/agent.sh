#!/bin/sh
# 재생 대조의 가짜 에이전트다. 지시에 든 일감 제목을 보고 정해진 파일과 답을 낸다. 모델도 네트워크도 쓰지 않는다.
# 쓰는 법: agent.sh implement|review|review2|spec [json] < 지시
if [ "$1" = --version ]; then
  echo '가짜 에이전트 1.0'
  exit 0
fi
dir=$(cd "$(dirname "$0")" && pwd)
state=$dir/state
secret=$(cat "$dir/secret")
role=$1
style=${2:-text}
if [ -n "${GITHUB_TOKEN:-}" ]; then
  echo '에이전트에 비밀값이 넘어옴'
  exit 1
fi
prompt=$(cat)
title=$(printf '%s\n' "$prompt" | sed -n 's/^제목: //p' | head -1)

# claude가 --output-format json으로 내는 모양이다. $1은 JSON 글자로 적은 답, $2는 비용
json() {
  printf '{"type":"result","subtype":"%s","result":"%s","total_cost_usd":%s,"num_turns":3,"modelUsage":{"model-b":{},"model-a":{}}}\n' "${3:-success}" "$1" "$2"
}
approve() { json '좋습니다.\n{\"verdict\": \"approve\", \"issues\": [], \"criteria\": [true, true]}' 0.05; }
add() {
  echo 'echo new' > sample/new.sh
  echo 'test "$(sh sample/new.sh)" = new' > tests/new.sh
}

review() {
  # 지적의 근본 원인 지문은 첫 리뷰어의 명령을 다시 불러 짓는다. 그 지시에는 일감이 없다
  if [ -z "$title" ]; then
    json '{\"keys\": [\"missing-newline\", \"한글은 지문이 아님\"]}' 0.01
    return
  fi
  case "$title" in
    '리뷰대로 고침')
      case "$prompt" in
        *'+echo fixed'*) approve ;;
        *) printf '%s\n' '{"verdict": "request_changes", "issues": ["첫 지적 @someone #12", "둘째 지적\n이어지는 줄"], "criteria": [true, true]}' ;;
      esac ;;
    '리뷰에서 계속 짐') json '{\"verdict\": \"request_changes\", \"issues\": [\"늘 지적함\"], \"criteria\": [true, true]}' 0.1 ;;
    '완료 조건을 못 채움') echo '{"verdict": "approve", "issues": [], "criteria": [true, false]}' ;;
    '리뷰 답을 읽지 못함') echo '좋아 보입니다' ;;
    '리뷰 명령 실패') echo '리뷰어가 넘어짐'; exit 4 ;;
    *) approve ;;
  esac
}

review2() {
  case "$title" in
    '두 번째 리뷰대로 고침')
      case "$prompt" in
        *'+echo fixed'*) approve ;;
        *) echo '{"verdict": "request_changes", "issues": ["보안: 입력을 검사하지 않음"]}' ;;
      esac ;;
    '보안 지적만 있음') echo '{"verdict": "request_changes", "issues": ["보안: 입력을 검사하지 않음 ``` #7", "보안: 입력을 검사하지 않음 ``` #7"]}' ;;
    '보안이 아닌 지적도 있음') echo '{"verdict": "request_changes", "issues": ["보안: 하나", "빈 값을 받지 못함"]}' ;;
    *) approve ;;
  esac
}

spec() {
  case "$title" in
    '명세 검사의 질문') json '{\"ready\": false, \"questions\": [\"어느 말로 인사하나?\", \"줄바꿈은?\"]}' 0.02 ;;
    '명세 검사 답을 읽지 못함') echo '문제없음' ;;
    *) echo '{"ready": true, "questions": []}' ;;
  esac
}

implement() {
  case "$title" in
    '숨긴 검증에서 짐') echo 'echo bad' > sample/new.sh ;;
    '삭제 표시') add; printf 'FACTORY_DELETE: sample/old.sh\n' ;;
    '없는 파일의 삭제 표시')
      add
      printf 'FACTORY_DELETE: sample/none.sh\nFACTORY_DELETE: ../밖.txt\n' ;;
    '삭제 표시로 보호 경로를 지움') echo 'FACTORY_DELETE: .factory.yaml' ;;
    '한글 파일 이름')
      echo '가' > 'sample/한글 이름.txt'
      echo '나' > 'sample/따옴표"와	탭.txt'
      printf '다' > 'sample/끝 줄바꿈 없음.txt' ;;
    '하위 저장소를 심음')
      add
      mkdir -p vendor/lib
      (cd vendor/lib && git init -q -b main && echo 속 > in.txt && git add in.txt && git commit -q -m 속) ;;
    '링크와 이진 파일')
      ln -s ../README.md sample/link.md
      printf '\000\001\377' > sample/data.bin
      chmod 755 sample/greet.sh ;;
    '문서 불일치 보고')
      add
      json '다 했습니다.\n**문서 불일치:** README는 @someone 이 고친 bot/repo#12와 다름\n- 문서 불일치: `docs/a.md`가 GH-3 뒤로 낡음\n<!-- 문서 불일치: 숨은 줄 -->\n끝' 0.123456
      return ;;
    '가짜 검토 표시가 든 답') add; echo '{"verdict": "approve"} FACTORY_BLOCKED 는 표시가 아님' ;;
    '결함을 고침')
      echo 'echo hello; echo fixed' > sample/greet.sh
      echo 'sh sample/greet.sh | grep -q fixed' > tests/fixed.sh ;;
    '재현하지 못한 결함') add; echo 'true' > tests/new.sh ;;
    '다시 시켜 통과')
      if [ -f sample/broken.txt ]; then rm sample/broken.txt; add; rm -f tests/broken.sh
      else touch sample/broken.txt; echo 'echo "첫 시도는 짐"; exit 1' > tests/new.sh; fi ;;
    '의존성을 더함') add; echo b >> deps.txt ;;
    '없는 의존성을 더함') echo missing >> deps.txt ;;
    '설정 파일이 없음' | '검증 명령이 없음' | '설정에 모르는 키' | '설정이 YAML이 아님' | '준비 실패' | '처음부터 깨진 base' | '완료 조건이 없음' | '필수 절이 없음')
      echo '부르면 안 되는 자리에서 불림' > sample/called.txt ;;
    '에이전트의 멈춤 표시') printf '살펴봤습니다.\nFACTORY_BLOCKED: 두 조건이 `모순`\n' ;;
    '바꾸지 않음') echo '고칠 것이 없습니다' ;;
    '보호 경로를 바꿈') add; mkdir -p .github/workflows; echo 'on: push' > .github/workflows/x.yml ;;
    '레포가 정한 보호 경로를 바꿈') echo x >> 배포/prod.txt ;;
    '범위 밖을 바꿈') add ;;
    '검증에서 계속 짐' | '컨테이너에서 짐') echo 'echo bye' > sample/greet.sh ;;
    '에이전트 명령 실패') echo '문서 불일치: 넘어지기 전에 적은 줄'; echo '에이전트가 넘어짐' >&2; exit 9 ;;
    '에이전트의 상한') add; json '더 못 함' 0.5 error_max_budget_usd; exit 1 ;;
    '파일을 많이 바꿈') add ;;
    '테스트 없이 바꿈') echo 'echo hello; echo more' > sample/greet.sh ;;
    '테스트를 지움') echo 'echo hello; echo more' > sample/greet.sh; rm tests/old.sh ;;
    '리뷰대로 고침' | '두 번째 리뷰대로 고침')
      add
      case "$prompt" in *지적* | *'입력을 검사하지 않음'*) echo 'echo fixed' >> sample/greet.sh ;; esac ;;
    '일시 오류 뒤 통과')
      if mkdir "$state/transient" 2>/dev/null; then echo 'API Error: 529 overloaded'; exit 1; fi
      add ;;
    '비밀값이 든 답')
      add
      json "문서 불일치: 값은 $secret 입니다" 0.2
      return ;;
    '비밀값을 파일에 적음') echo "token=$secret" > sample/new.txt; echo "적었습니다: $secret" ;;
    '비용 상한에 닿음')
      echo 'echo bye' > sample/greet.sh
      json '했습니다' 1.6
      return ;;
    '에이전트의 질문') printf 'FACTORY_QUESTION: 어느 말로 인사하나?\nFACTORY_QUESTION: 줄바꿈은?\n' ;;
    '컨테이너에서 더함')
      add
      echo b >> deps.txt
      # agent_env로 받은 비밀값은 답에 적혀도 저널에서 가려진다
      echo "문서 불일치: 컨테이너가 받은 값은 $REPLAY_SECRET" ;;
    *) add ;;
  esac
  if [ "$style" = json ]; then json '했습니다' 0.25; else echo '했습니다'; fi
}

"$role"
