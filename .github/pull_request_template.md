Closes #

## 바꾼 것

-

## 확인

- `"$(go env GOROOT)/bin/gofmt" -l .` 출력 없음(PATH의 `gofmt`는 `go`와 달리 `go.mod`의 판으로 바꾸지 않음), `go vet ./...`, `golangci-lint run`, `go test ./...`
- 새 테스트:
- 실제로 돌려 본 명령과 출력:

## 재생 결과

- 지시문, 에이전트 호출, 리뷰 판정, 기본 설정을 바꾼 PR만 채움. 그 밖이면 "해당 없음"
  - 해당하는 경로는 README 「고정한 일감으로 설정 견주기」의 「재생이 필요한 변경」
- 사례 수와 반복 수:
- `factory replay compare -a <기준> -b <후보> results.csv`의 출력:

```
```

## 사람이 볼 곳

-

## 병합 순서

-
