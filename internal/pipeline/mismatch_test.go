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

// mismatchBodyLine은 검토 요청 본문에 실리는 mismatchLine이다. 이슈 참조가 끊겨 있다.
const mismatchBodyLine = "문서 불일치: `AGENTS.md`는 딕셔너리를 돌려주라고 하나 코드는 예외를 던집니다. Closes # 5"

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
	want := plain.opened[0].Body + "\n\n" + mismatchNote + "\n```\n" + mismatchBodyLine + "\n" + second + "\n```"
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

// 굵은 글씨와 인용으로 적은 줄도 읽고, 옮긴 줄은 표시로 시작한다.
func TestDocMismatches_BoldAndQuote(t *testing.T) {
	t.Parallel()
	for in, want := range map[string]string{
		"**문서 불일치:** 표시만 굵게":        "문서 불일치: 표시만 굵게",
		"**문서 불일치**: 쌍점은 밖":         "문서 불일치: 쌍점은 밖",
		"**문서 불일치: 줄 전체 굵게**":       "문서 불일치: 줄 전체 굵게",
		"__문서 불일치:__ 밑줄 굵게":         "문서 불일치: 밑줄 굵게",
		"**문서 불일치:** `src/**`가 없음":  "문서 불일치: `src/**`가 없음",
		"- **문서 불일치:** 목록의 굵은 글씨":   "문서 불일치: 목록의 굵은 글씨",
		"> 문서 불일치: 인용":              "문서 불일치: 인용",
		">> 문서 불일치: 겹 인용":           "문서 불일치: 겹 인용",
		"  > - **문서 불일치:** 인용 속 목록": "문서 불일치: 인용 속 목록",
		"**문서 불일치:**":               "",
		"> **문서 불일치:**":             "",
		"**문서 불일치** 쌍점 없음":          "",
		"> 앞말 문서 불일치: 문장 가운데":       "",
		"**참고** 문서 불일치: 문장 가운데":     "",

		// 줄 전체가 굵으면 줄 끝의 기호가 닫는 기호다. 앞에 나온 경로 패턴은 원문대로 남는다.
		"**문서 불일치: src/** 가 없음**":         "문서 불일치: src/** 가 없음",
		"**문서 불일치: **/x.go 가 없음**":        "문서 불일치: **/x.go 가 없음",
		"**문서 불일치: 없는 경로 src/****":        "문서 불일치: 없는 경로 src/**",
		"__문서 불일치: __init__.py 가 없음__":    "문서 불일치: __init__.py 가 없음",
		"> - **문서 불일치: `src/**` 가 없음**  ": "문서 불일치: `src/**` 가 없음",

		// 표시만 굵거나 앞부분만 굵으면 줄 끝의 기호는 닫는 기호가 아니다.
		"**문서 불일치:** 없는 경로 src/**":    "문서 불일치: 없는 경로 src/**",
		"**문서 불일치:** 명령이 **다름**":      "문서 불일치: 명령이 **다름**",
		"**문서 불일치**: 명령이 **다름**":      "문서 불일치: 명령이 **다름**",
		"**문서 불일치: 제목** 뒤의 글":         "문서 불일치: 제목 뒤의 글",
		"**문서 불일치: 제목** 없는 경로 src/**": "문서 불일치: 제목 없는 경로 src/**",
	} {
		var wantAll []string
		if want != "" {
			wantAll = []string{want}
		}
		if got := DocMismatches(in); !slices.Equal(got, wantAll) {
			t.Errorf("DocMismatches(%q) = %q, 기대 %q", in, got, wantAll)
		}
	}
}

// 오류로 끝난 시도의 답도 마지막 답이다. 그 줄을 저널과 실행 기록에 남기고 앞 시도의 줄은 실행 기록에 남기지 않는다.
func TestRun_KeepsMismatchOfFailedAnswer(t *testing.T) {
	t.Parallel()
	const earlier = "문서 불일치: 첫 시도의 줄"
	for name, c := range map[string]struct {
		last  string
		notes []string
	}{
		"오류 답에 줄이 있음": {"중간까지 했습니다.\n" + mismatchLine, []string{"문서 불일치 보고:\n  " + mismatchLine}},
		"오류 답에 줄이 없음": {"중간까지 했습니다.", nil},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			db := costJournal(t, &d)
			ok := replying(f, []string{"no\n", "ok\n"}, []string{earlier, c.last})
			d.Agent = core.AgentFunc(func(ctx context.Context, dir, prompt string) (string, error) {
				second := len(f.prompts) == 1
				out, err := ok.Run(ctx, dir, prompt)
				if second {
					return out, errors.New("에이전트 명령이 코드 1로 끝났습니다")
				}
				return out, err
			})

			res, err := Run(context.Background(), d, "T-1")
			if err == nil || res.Outcome != core.OutcomeFailed {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			// 첫 메모는 멈춘 사유다
			if len(f.records) != 1 || !slices.Equal(f.records[0].Notes[1:], c.notes) {
				t.Errorf("실행 기록 = %+v, 기대 불일치 메모 %q", f.records, c.notes)
			}
			var detail string
			if err := db.QueryRow(`SELECT detail FROM steps WHERE name = 'agent' AND attempt = 2 AND ok = 0`).Scan(&detail); err != nil {
				t.Fatal(err)
			}
			want := "에이전트 명령이 코드 1로 끝났습니다"
			if c.notes != nil {
				want += "\n" + mismatchLine
			}
			if detail != want {
				t.Errorf("오류 시도의 agent 단계 = %q, 기대 %q", detail, want)
			}
		})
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

// 불일치 줄의 언급과 이슈 참조는 검토 요청 본문에서만 끊긴다. 저널과 실행 기록에는 끊지 않은 글이 남는다.
// 스쿼시 병합의 커밋 메시지에 본문이 그대로 들어갈 수 있어 코드 블록에 넣는 것만으로는 부족하다.
func TestRun_CutsMentionsAndRefsOfMismatchInBody(t *testing.T) {
	t.Parallel()
	const urlSecret = "pw12345@db#7" // 언급과 참조를 끊은 뒤에는 글자 그대로 찾을 수 없는 값
	var answer, kept, cut []string
	for _, c := range []struct{ answer, kept, cut string }{
		{"@user 확인", "@user 확인", "@ user 확인"},
		{"@org/team 확인", "@org/team 확인", "@ org/team 확인"},
		{"Closes #1", "Closes #1", "Closes # 1"},
		{"fixes a/b#12", "fixes a/b#12", "fixes a/b# 12"},
		{"resolves gh-3", "resolves gh-3", "resolves gh- 3"},
		{"Closes https://github.com/a/b/issues/4", "Closes https://github.com/a/b/issues/4", "Closes https://github.com/a/b/issues/ 4"},
		{"https://github.com/a/b/pull/5", "https://github.com/a/b/pull/5", "https://github.com/a/b/pull/ 5"},
		{"가른 글 @\u200bhidden #\u200b6", "가른 글 @hidden #6", "가른 글 @ hidden # 6"},
		{"주소 " + urlSecret + " 노출", "주소 *** 노출", "주소 *** 노출"},
		{"high-1 등급, `# 제목`", "high-1 등급, `# 제목`", "high-1 등급, `# 제목`"},
	} {
		answer = append(answer, MismatchMarker+" "+c.answer)
		kept = append(kept, MismatchMarker+" "+c.kept)
		cut = append(cut, MismatchMarker+" "+c.cut)
	}
	d, f := setup(t, ready("T-1"))
	d.Secrets = map[string]string{"DB_URL": urlSecret}
	d.Agent = replying(f, []string{"ok\n"}, []string{strings.Join(answer, "\n")})
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}

	if block := "\n```\n" + strings.Join(cut, "\n") + "\n```"; !strings.HasSuffix(f.opened[0].Body, block) {
		t.Errorf("본문에 끊은 줄의 코드 블록이 없음. 기대:%s\n본문:\n%s", block, f.opened[0].Body)
	}
	lines := strings.Join(kept, "\n")
	if got := stepDetail(t, d, journal.StepAgent); got != lines {
		t.Errorf("저널의 agent 단계 = %q, 기대 %q", got, lines)
	}
	wantNote := []string{d.runNote(noteMismatch, lines)}
	if len(f.records) != 1 || !slices.Equal(f.records[0].Notes, wantNote) {
		t.Errorf("실행 기록 = %+v, 기대 메모 %q", f.records, wantNote)
	}
}

// 줄바꿈이나 제어 문자가 든 비밀값, 숨은 글이 갈라놓은 비밀값도 문서 불일치 줄에 조각으로 남지 않는다.
func TestDocMismatch_RedactsMultilineAndSplitSecret(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct{ secret, text string }{
		"CRLF 값":    {"first-1\r\nb-crlf", "first-1\r\nb-crlf"},
		"LF 값":      {"first-1\nb-crlf", "first-1\nb-crlf"},
		"CRLF를 LF로": {"first-1\r\nb-crlf", "first-1\nb-crlf"},
		"LF를 CRLF로": {"first-1\nb-lf", "first-1\r\nb-lf"},
		"끝 줄바꿈":     {"first-1\nb-key\n", "first-1\nb-key"},
		"CR 값":      {"first-1\rb-crlf", "first-1\rb-crlf"},
		"숨은 글로 가름":  {"first-1b-crlf", "first-1\u200bb-crlf"},
	} {
		d := Deps{Secrets: map[string]string{"KEY": c.secret}}
		if got := d.docMismatch("문서 불일치: 키 " + c.text + " 노출"); got != "문서 불일치: 키 *** 노출" {
			t.Errorf("%s: 줄 = %q", name, got)
		}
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
	if !strings.Contains(f.opened[0].Body, mismatchBodyLine) {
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
