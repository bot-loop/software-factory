package main

import (
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

// csvRow는 16열 결과 한 줄이다. 적지 않은 값은 dev, published 성공, 시도 1, 상한 3이다.
type csvRow struct {
	label, name, identity, sha, expect, split string
	fail                                      bool
	attempts                                  int
}

func writeResults(t *testing.T, rows ...csvRow) string {
	t.Helper()
	var b strings.Builder
	b.WriteString(strings.Join(replayHeaderV2, ",") + "\n")
	for i, r := range rows {
		success, outcome := "1", "published"
		if r.fail {
			success, outcome = "0", "escalated"
		}
		or := func(v, fallback string) string {
			if v == "" {
				return fallback
			}
			return v
		}
		b.WriteString(strings.Join([]string{r.label, r.name, strconv.Itoa(i + 1), success, outcome, "", "none", strconv.Itoa(max(r.attempts, 1)), "0", "1",
			or(r.identity, strings.Repeat(r.label[:1], 8)), or(r.sha, "s-"+r.name), or(r.expect, expectPublished), or(r.split, splitDev), "3", "v"}, ",") + "\n")
	}
	return writeFile(t, filepath.Join(t.TempDir(), "r.csv"), b.String())
}

func compareOut(t *testing.T, args ...string) (string, error) {
	t.Helper()
	var out bytes.Buffer
	err := replayCmd(context.Background(), "", append([]string{"compare"}, args...), &out)
	return out.String(), err
}

func TestReplayCompare_AmbiguousLabelIsError(t *testing.T) {
	old, now := strings.Repeat("1", 64), strings.Repeat("2", 64)
	path := writeResults(t,
		csvRow{label: "base", name: "x", identity: old}, csvRow{label: "base", name: "x", identity: now, fail: true},
		csvRow{label: "cand", name: "x"})
	_, err := compareOut(t, "-a", "base", "-b", "cand", path)
	if err == nil || !strings.Contains(err.Error(), strings.Repeat("1", 12)+" 1줄") || !strings.Contains(err.Error(), strings.Repeat("2", 12)+" 1줄") {
		t.Fatalf("정체 둘: %v", err)
	}
	out, err := compareOut(t, "-a", "22222222", "-b", "cand", path)
	if err != nil || !strings.Contains(out, "합계\t0/1\t1/1") {
		t.Errorf("정체로 고르기: %v\n%s", err, out)
	}
	if _, err := compareOut(t, "-a", "2222222", "-b", "cand", path); err == nil {
		t.Error("8자보다 짧은 앞부분을 받았습니다")
	}
}

func TestReplayCompare_DifferentCaseContentIsError(t *testing.T) {
	path := writeResults(t, csvRow{label: "base", name: "x", sha: "one"}, csvRow{label: "cand", name: "x", sha: "two"})
	if _, err := compareOut(t, "-a", "base", "-b", "cand", path); err == nil || !strings.Contains(err.Error(), "x") {
		t.Errorf("다른 내용: %v", err)
	}
	test := writeResults(t,
		csvRow{label: "base", name: "t-one", sha: "one", split: splitTest}, csvRow{label: "cand", name: "t-two", sha: "two", split: splitTest})
	_, err := compareOut(t, "-a", "base", "-b", "cand", "-split", "test", test)
	if err == nil || strings.Contains(err.Error(), "t-one") {
		t.Errorf("test의 다른 내용: %v", err)
	}
}

func TestReplayCompare_TestSplitShowsTotalsOnly(t *testing.T) {
	var rows []csvRow
	for _, name := range []string{"t-aaa", "t-bbb"} {
		rows = append(rows, csvRow{label: "base", name: name, split: splitTest, expect: expectHalted, attempts: 3},
			csvRow{label: "base", name: name, split: splitTest, fail: true},
			csvRow{label: "cand", name: name, split: splitTest})
	}
	rows = append(rows, csvRow{label: "base", name: "devcase"}, csvRow{label: "cand", name: "devcase"})
	out, err := compareOut(t, "-a", "base", "-b", "cand", "-split", "test", writeResults(t, rows...))
	want := "합계\t2/4\t2/2\nFisher 정확 검정(양쪽) p = 0.467\n판정: 이 횟수로는 차이를 말할 수 없습니다 (p >= 0.05)\n"
	if err != nil || out != want {
		t.Errorf("%v\n%q\n기대 %q", err, out, want)
	}
}

func TestReplayCompare_ReadsOldHeader(t *testing.T) {
	path := writeFile(t, filepath.Join(t.TempDir(), "r.csv"), strings.Join(replayHeader, ",")+"\n"+
		"base,x,1,1,published,,pass,3,0,1\ncand,x,1,0,escalated,verify_exhausted,none,3,0,1\n")
	out, err := compareOut(t, "-a", "base", "-b", "cand", path)
	if err != nil || !strings.Contains(out, "합계\t1/1\t0/1") {
		t.Fatalf("%v\n%s", err, out)
	}
	// 상한을 모르는 줄은 마지막 시도 성공을 경계로 보지 않는다. 옛 줄은 dev다.
	if strings.Contains(out, "경계 사례") {
		t.Errorf("상한을 모르는 줄을 경계로 봤습니다\n%s", out)
	}
	if _, err := compareOut(t, "-a", "base", "-b", "cand", "-split", "test", path); err == nil {
		t.Error("옛 줄을 test로 읽었습니다")
	}
}

func TestReplayCompare_AddedLines(t *testing.T) {
	var rows []csvRow
	for range 3 {
		rows = append(rows,
			csvRow{label: "base", name: "easy"}, csvRow{label: "cand", name: "easy", attempts: 2},
			csvRow{label: "base", name: "stop", expect: expectHalted}, csvRow{label: "cand", name: "stop", expect: expectHalted, fail: true})
	}
	rows = append(rows, csvRow{label: "base", name: "edge", attempts: 3}, csvRow{label: "cand", name: "edge"}, csvRow{label: "cand", name: "edge"})
	out, err := compareOut(t, "-a", "base", "-b", "cand", writeResults(t, rows...))
	var oe *outcomeExit
	if err != nil && !errors.As(err, &oe) {
		t.Fatal(err)
	}
	// stop은 halted 사례라 base의 published 줄은 나오면 안 되는 PR이다.
	for _, want := range []string{
		"나오면 안 되는 PR\t3\t0\n", "시도 분포\t1:6 3:1\t1:2 2:3\n", "경계 사례\tedge\t1/1\t2/2\n",
		"경계 사례를 뺀 합계\t6/6\t3/6\tp = 0.182\n", "반복 수가 다름\tedge\t1\t2\n", "replay run -only edge -n 4 ",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("출력에 %q가 없습니다\n%s", want, out)
		}
	}
	if strings.Contains(out, "반복 수가 다름\teasy") {
		t.Errorf("반복 수가 같은 사례를 냈습니다\n%s", out)
	}
}

// compare -split test가 판정 줄까지 낸다는 것(위의 출력 대조)을 설명하는 글에도 적는다.
func TestReplayCompare_DocsSayTestSplitPrintsVerdict(t *testing.T) {
	for file, sentence := range map[string]string{
		"SPEC.md":              "- `test`는 합계",
		"README.md":            "`compare -split test`는",
		"docs/design/v0.12.md": "`-split test`는 합계",
	} {
		raw, err := os.ReadFile(filepath.Join("..", "..", filepath.FromSlash(file)))
		if err != nil {
			t.Fatal(err)
		}
		_, after, found := strings.Cut(string(raw), sentence)
		after, _, _ = strings.Cut(after, "\n")
		if !found || !strings.Contains(after, "판정") {
			t.Errorf("%s: %q 문장에 판정이 없음", file, sentence)
		}
	}
}
