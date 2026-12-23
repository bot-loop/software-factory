package pipeline

import (
	"context"
	"strings"
	"testing"
	"time"
)

// 점검 실패 일감의 본문에 들어가는 글(출력, 명령, 완료 조건, 병합 목록)에서 비밀값을 가린다.
func TestScout_RedactsSecretsInTaskBody(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, "checks:\n  - name: 점검\n    run: \"cat msg; : cmd="+fakeSecret+"; exit 1\"\n    done:\n      - done="+fakeSecret+"\n",
		map[string]string{"msg": "token=" + fakeSecret + "\n"})
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	d.ScoutMerged = 7 * 24 * time.Hour
	merged(t, d, "42", "title="+fakeSecret, "https://example.com/pull/42", d.Now().Add(-24*time.Hour))

	res := scoutOne(t, d)
	if !res.Created {
		t.Fatalf("결과 = %+v", res)
	}
	body := f.tracker.tasks[res.TaskID].Body
	if strings.Contains(body, fakeSecret) {
		t.Errorf("본문에 값이 남음:\n%s", body)
	}
	for _, want := range []string{"```\ntoken=***\n", "점검 `cat msg; : cmd=***; exit 1`이", "- `cat msg; : cmd=***; exit 1`이 0으로 끝난다\n", "- done=***\n", "- 42 title=*** https://example.com/pull/42\n"} {
		if !strings.Contains(body, want) {
			t.Errorf("본문에 %q가 없음:\n%s", want, body)
		}
	}
	if problem := SpecProblem(body, nil); problem != "" {
		t.Errorf("완료 조건 문제: %q", problem)
	}
}

// 출력을 자르는 자리가 값의 중간이어도 값의 뒷부분이 남지 않는다.
func TestScout_RedactsSecretCutByTail(t *testing.T) {
	t.Parallel()
	const left = 8 // 가리지 않고 자르면 남는 값의 끝 바이트 수
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": fakeSecret + strings.Repeat("x", outputTail-left)})
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}

	res := scoutOne(t, d)
	if !res.Created {
		t.Fatalf("결과 = %+v", res)
	}
	body := f.tracker.tasks[res.TaskID].Body
	if !strings.Contains(body, strings.Repeat("x", outputTail-left)) {
		t.Fatalf("본문에 출력 끝부분이 없음:\n%s", body)
	}
	if part := fakeSecret[len(fakeSecret)-left:]; strings.Contains(body, part) {
		t.Errorf("본문에 값의 조각 %q가 남음", part)
	}
}

// 통과한 점검의 경고 줄에서도 비밀값을 가린다. 여러 줄인 값은 줄로 나누면 찾을 수 없으므로 나누기 전에 가린다.
func TestScout_RedactsSecretsInWarnings(t *testing.T) {
	t.Parallel()
	const multiline = "fake-key-line-one\nfake-key-line-two"
	d, _ := baselineSetup(t, "checks:\n  - {name: 점검, run: cat msg}\n",
		map[string]string{"msg": "경고 token=" + fakeSecret + "\n경고 key=" + multiline + "\n"})
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret, "DEPLOY_KEY": multiline}

	res := scoutOne(t, d)
	if got := strings.Join(res.Warnings, "|"); !res.Passed || got != "경고 token=***|경고 key=***" {
		t.Errorf("결과 = %+v", res)
	}
}

// 준비 명령이 실패한 오류는 표준 오류로 나간다. 명령과 출력을 모두 가리고, 출력은 자르는 자리가 값의 중간이어도 뒷부분이 남지 않는다.
func TestScout_RedactsSecretsInSetupError(t *testing.T) {
	t.Parallel()
	d, _ := baselineSetup(t, "setup:\n  - \"cat msg; : cmd="+fakeSecret+"; exit 1\"\n"+failingCheck, map[string]string{"msg": cutOutput(outputTail)})
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}

	_, err := Scout(context.Background(), d)
	if err == nil {
		t.Fatal("준비 명령 실패가 오류가 아님")
	}
	want := "준비 명령 `cat msg; : cmd=***; exit 1` 실패: ***" + strings.Repeat("x", outputTail-cutLeft)
	if got := err.Error(); got != want {
		t.Errorf("오류 = %q", got)
	}
	checkNoPart(t, "오류", err.Error())
}
