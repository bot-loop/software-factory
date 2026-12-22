package pipeline

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"
	"unicode/utf8"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

const mismatchLine = "문서 불일치: `AGENTS.md`는 딕셔너리를 돌려주라고 하나 코드는 예외를 던집니다. Closes #5"

// replying은 시도마다 hello.txt를 쓰고 정해 둔 마지막 답을 내는 가짜 에이전트다.
func replying(f *fakes, contents, answers []string) core.Agent {
	write := writer(f, contents...)
	return core.AgentFunc(func(ctx context.Context, dir, prompt string) (string, error) {
		n := len(f.prompts)
		_, err := write.Run(ctx, dir, prompt)
		return answers[n], err
	})
}

// publishOnce는 주어진 마지막 답으로 한 번에 올라간 실행이다.
func publishOnce(t *testing.T, answer string) (Deps, *fakes) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	d.Agent = replying(f, []string{"ok\n"}, []string{answer})
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	return d, f
}

func stepDetail(t *testing.T, d Deps, name string) string {
	t.Helper()
	s, ok, err := d.Journal.Done(1, name)
	if err != nil || !ok {
		t.Fatalf("%s 단계를 읽지 못함: ok = %v, 오류 = %v", name, ok, err)
	}
	return s.Detail
}

func TestDocMismatches(t *testing.T) {
	t.Parallel()
	answer := strings.Join([]string{
		"끝냈습니다. 아래에 문서 불일치: 문장 가운데는 세지 않습니다.",
		"  문서 불일치: 들여 쓴 줄  ",
		"- 문서 불일치: 목록 줄\r",
		"2. 문서 불일치: 번호 줄",
		"\u200b문서 불일치: 숨은\u202e 글자",
		"문서 불일치:   ",
		"`문서 불일치:` 줄은 없습니다",
	}, "\n")
	want := []string{"문서 불일치: 들여 쓴 줄", "문서 불일치: 목록 줄", "문서 불일치: 번호 줄", "문서 불일치: 숨은 글자"}
	if got := DocMismatches(answer); !slices.Equal(got, want) {
		t.Errorf("DocMismatches = %q, 기대 %q", got, want)
	}
}

func TestRun_CarriesDocMismatchToBodyJournalAndRecord(t *testing.T) {
	t.Parallel()
	_, plain := publishOnce(t, "")
	second := "문서 불일치: README의 명령 이름이 다릅니다."
	d, f := publishOnce(t, "구현했습니다.\n"+mismatchLine+"\n- "+second+"\n끝.")

	lines := mismatchLine + "\n" + second
	want := plain.opened[0].Body + "\n\n" + mismatchNote + "\n```\n" + lines + "\n```"
	// 본문 끝의 문맥 줄 따위는 없는 설정이라 불일치 절이 맨 뒤다.
	if got := f.opened[0].Body; got != want {
		t.Errorf("PR 본문 = %q, 기대 %q", got, want)
	}
	if got := stepDetail(t, d, journal.StepPush); got != want {
		t.Errorf("저널의 push 단계 본문 = %q, 기대 %q", got, want)
	}
	if got := stepDetail(t, d, journal.StepAgent); got != lines {
		t.Errorf("저널의 agent 단계 = %q, 기대 %q", got, lines)
	}
	wantNote := []string{"문서 불일치 보고:\n  " + mismatchLine + "\n  " + second}
	if len(f.records) != 1 || !slices.Equal(f.records[0].Notes, wantNote) {
		t.Errorf("실행 기록 = %+v, 기대 메모 %q", f.records, wantNote)
	}
}

func TestRun_NoMismatchLineLeavesBodyUnchanged(t *testing.T) {
	t.Parallel()
	_, plain := publishOnce(t, "")
	d, f := publishOnce(t, "구현했습니다. 문서 불일치는 없습니다.\n문서 불일치:")

	if got, want := f.opened[0].Body, plain.opened[0].Body; got != want {
		t.Errorf("줄이 없는데 본문이 바뀜: %q, 기대 %q", got, want)
	}
	if strings.Contains(f.opened[0].Body, "불일치") {
		t.Errorf("본문에 불일치 절이 있음: %q", f.opened[0].Body)
	}
	if got := stepDetail(t, d, journal.StepAgent); got != "" {
		t.Errorf("저널의 agent 단계 = %q", got)
	}
	if len(f.records) != 1 || len(f.records[0].Notes) != 0 {
		t.Errorf("실행 기록 = %+v", f.records)
	}
}

// 본문과 실행 기록은 마지막 답의 줄만 싣는다. 앞 시도의 줄은 저널의 그 단계에 남는다.
func TestRun_UsesMismatchOfLastAnswer(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Agent = replying(f, []string{"no\n", "ok\n"}, []string{mismatchLine, "고쳤습니다."})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if strings.Contains(f.opened[0].Body, "불일치") {
		t.Errorf("앞 시도의 줄이 본문에 남음: %q", f.opened[0].Body)
	}
	if len(f.records) != 1 || len(f.records[0].Notes) != 0 {
		t.Errorf("실행 기록 = %+v", f.records)
	}
	var first string
	if err := db.QueryRow(`SELECT detail FROM steps WHERE name = 'agent' AND attempt = 1`).Scan(&first); err != nil || first != mismatchLine {
		t.Errorf("첫 시도의 agent 단계 = %q, 오류 = %v", first, err)
	}
}

// 올리지 못하고 멈춘 실행도 실행 기록에 줄을 남긴다.
func TestRun_RecordsMismatchWhenStopped(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = replying(f, []string{""}, []string{mismatchLine})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomeNoChange {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	want := "문서 불일치 보고:\n  " + mismatchLine
	if len(f.records) != 1 || !slices.Contains(f.records[0].Notes, want) {
		t.Errorf("실행 기록 = %+v, 기대 메모 %q", f.records, want)
	}
}

func TestRun_RedactsAndClipsMismatch(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	long := "문서 불일치: token=" + fakeSecret + " " + strings.Repeat("가", noteMaxRunes)
	d.Agent = replying(f, []string{"ok\n"}, []string{long})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	detail := stepDetail(t, d, journal.StepAgent)
	if n := utf8.RuneCountInString(detail); n != noteMaxRunes+1 || !strings.HasSuffix(detail, "가…") {
		t.Errorf("저널 줄 길이 = %d", n)
	}
	body := f.opened[0].Body
	if strings.Contains(body, fakeSecret) || !strings.Contains(body, "\n```\n"+detail+"\n```") {
		t.Errorf("본문의 줄이 가려지지 않았거나 저널과 다름: %q", body)
	}
}

// 올린 뒤 멈춘 실행을 이어 가도 실행 기록에 줄이 남는다.
func TestResume_RecordsMismatch(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = replying(f, []string{"ok\n"}, []string{mismatchLine})
	f.openErr = errors.New("네트워크 끊김")
	if _, err := Run(context.Background(), d, "T-1"); err == nil {
		t.Fatal("검토 요청이 실패했는데 오류가 없음")
	}

	results, err := Resume(context.Background(), d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("이어 간 결과 = %+v, 오류 = %v", results, err)
	}
	want := []string{"문서 불일치 보고:\n  " + mismatchLine}
	if len(f.records) != 1 || !slices.Equal(f.records[0].Notes, want) {
		t.Errorf("실행 기록 = %+v, 기대 메모 %q", f.records, want)
	}
	if !strings.Contains(f.opened[0].Body, mismatchLine) {
		t.Errorf("본문 = %q", f.opened[0].Body)
	}
}

// 줄이 없는 실행을 이어 갈 때는 실행 기록에 빈 불일치 메모를 더하지 않는다.
func TestResume_NoMismatchLineRecordsNoNote(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = replying(f, []string{"ok\n"}, []string{"구현했습니다."})
	f.openErr = errors.New("네트워크 끊김")
	if _, err := Run(context.Background(), d, "T-1"); err == nil {
		t.Fatal("검토 요청이 실패했는데 오류가 없음")
	}

	results, err := Resume(context.Background(), d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("이어 간 결과 = %+v, 오류 = %v", results, err)
	}
	if len(f.records) != 1 || len(f.records[0].Notes) != 0 {
		t.Errorf("실행 기록 = %+v", f.records)
	}
}
