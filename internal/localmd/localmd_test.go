package localmd

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

func fixedNow() time.Time { return time.Date(2026, 12, 8, 9, 30, 0, 0, time.UTC) }

func writeFile(t *testing.T, path, text string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestTracker_ReadsListsAndUpdates(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "T-1.md"), "---\ntitle: 첫 일감\npriority: high\nmilestone: v1\nblocked_by: [T-0]\nkind: bug\n---\n본문\n\n## 완료 조건\n- 된다\n")
	writeFile(t, filepath.Join(dir, "T-2.md"), "---\ntitle: 끝난 일감\nstatus: done\n---\n본문\n")
	tr := Tracker{Dir: dir, Now: fixedNow}
	ctx := context.Background()

	task, err := tr.Get(ctx, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if task.Status != core.StatusReady || task.Priority != 2 || task.Milestone != "v1" || len(task.BlockedBy) != 1 || !task.Bug {
		t.Fatalf("일감 = %+v", task)
	}
	ready, err := tr.ListReady(ctx)
	if err != nil || len(ready) != 1 || ready[0].ID != "T-1" {
		t.Fatalf("준비된 일감 = %+v, 오류 = %v", ready, err)
	}

	if err := tr.SetStatus(ctx, "T-1", core.StatusInProgress); err != nil {
		t.Fatal(err)
	}
	if err := tr.Comment(ctx, "T-1", "검토 요청을 올렸습니다"); err != nil {
		t.Fatal(err)
	}
	task, err = tr.Get(ctx, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if task.Status != core.StatusInProgress || task.Title != "첫 일감" || task.Milestone != "v1" {
		t.Errorf("고친 뒤 일감 = %+v", task)
	}
	if !strings.Contains(task.Body, "## 완료 조건\n- 된다") || !strings.Contains(task.Body, "## 코멘트 2026-12-08 09:30\n\n검토 요청을 올렸습니다") {
		t.Errorf("본문이 보존되지 않았거나 코멘트가 없음:\n%s", task.Body)
	}
}

func TestTracker_RejectsBadInput(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "bad.md"), "머리말 없음\n")
	writeFile(t, filepath.Join(dir, "odd.md"), "---\ntitle: x\nstatus: 진행\n---\n")
	writeFile(t, filepath.Join(dir, "typo.md"), "---\ntitel: x\n---\n")
	tr := Tracker{Dir: dir, Now: fixedNow}
	for _, id := range []string{"bad", "odd", "typo", "../etc/passwd", ""} {
		if _, err := tr.Get(context.Background(), id); err == nil {
			t.Errorf("Get(%q)가 오류 없이 통과", id)
		}
	}
}

func TestMemory_SelectsPagesByTitleAndRecordsRuns(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "Kafka.md"), "토픽 이름은 raw.<stream>.v1")
	writeFile(t, filepath.Join(dir, "Trino.md"), "뷰는 스키마 SQL로 만든다")
	m := Memory{Dir: dir}
	ctx := context.Background()
	task := core.Task{ID: "T-1", Title: "kafka 토픽 추가", Body: "수신 API에 종류를 더한다"}

	got, _, _, err := m.Context(ctx, task)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(got, "raw.<stream>.v1") || strings.Contains(got, "스키마 SQL") {
		t.Errorf("문맥 = %q", got)
	}

	rec := core.RunRecord{TaskID: "T-1", Title: task.Title, Outcome: core.OutcomeEscalated, Attempts: 3, Notes: []string{"검증 실패: go test"}, At: fixedNow()}
	if err := m.Record(ctx, rec); err != nil {
		t.Fatal(err)
	}
	got, _, _, err = m.Context(ctx, task)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(got, "runs/T-1.md") || !strings.Contains(got, "검증 실패: go test") {
		t.Errorf("지난 실행 기록이 문맥에 없음: %q", got)
	}

	small := Memory{Dir: dir, MaxBytes: 10}
	if got, _, _, err := small.Context(ctx, task); err != nil || got != "" {
		t.Errorf("상한을 넘는 페이지를 넣음: %q, %v", got, err)
	}
	if got, _, _, err := (Memory{Dir: filepath.Join(dir, "없음")}).Context(ctx, task); err != nil || got != "" {
		t.Errorf("폴더가 없을 때 = %q, %v", got, err)
	}
}

func TestPublisher_WritesRecord(t *testing.T) {
	p := Publisher{Dir: filepath.Join(t.TempDir(), "changes")}
	path, err := p.Open(context.Background(), core.ChangeRequest{TaskID: "T-1", Branch: "factory/T-1", Base: "main", Title: "제목", Body: "본문", Milestone: "v1"})
	if err != nil {
		t.Fatal(err)
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"# 제목", "factory/T-1 → main", "마일스톤: v1", "본문"} {
		if !strings.Contains(string(raw), want) {
			t.Errorf("기록에 %q가 없음:\n%s", want, raw)
		}
	}
}

func TestTracker_CreateMakesDraftOnce(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "CHK-3.md"), "---\ntitle: 끝난 점검\nstatus: done\n---\n본문\n")
	tr := Tracker{Dir: dir, Now: fixedNow}
	ctx := context.Background()

	id, created, err := tr.Create(ctx, "[점검] 의존성", "본문\n\n## 완료 조건\n- 된다")
	if err != nil || id != "CHK-4" || !created {
		t.Fatalf("id=%s created=%v err=%v", id, created, err)
	}
	task, err := tr.Get(ctx, id)
	if err != nil || task.Status != core.StatusDraft || !strings.Contains(task.Body, "## 완료 조건") {
		t.Fatalf("일감 = %+v, 오류 = %v", task, err)
	}
	if ready, _ := tr.ListReady(ctx); len(ready) != 0 {
		t.Errorf("만든 일감이 바로 ready 목록에 나옴: %+v", ready)
	}
	if again, created, err := tr.Create(ctx, "[점검] 의존성", "다른 본문"); err != nil || created || again != id {
		t.Errorf("같은 제목으로 또 만듦: %s %v %v", again, created, err)
	}
	if id, created, err := tr.Create(ctx, "끝난 점검", "본문"); err != nil || !created || id != "CHK-5" {
		t.Errorf("끝난 일감과 제목이 같으면 새로 만들어야 함: %s %v %v", id, created, err)
	}
}

func TestPublisher_ChangesRequestedReadsReviewFileNewerThanSince(t *testing.T) {
	dir := t.TempDir()
	p := Publisher{Dir: dir}
	ctx := context.Background()
	if got, err := p.ChangesRequested(ctx, "T-1", "", time.Time{}); err != nil || got != nil {
		t.Fatalf("파일이 없는데 %+v %v", got, err)
	}
	path := filepath.Join(dir, "T-1.review.md")
	writeFile(t, path, "이름을 바꿔 주세요\n")
	written := time.Date(2026, 12, 8, 10, 0, 0, 0, time.UTC)
	if err := os.Chtimes(path, written, written); err != nil {
		t.Fatal(err)
	}
	got, err := p.ChangesRequested(ctx, "T-1", "", written.Add(-time.Minute))
	if err != nil || len(got) != 1 || got[0].Body != "이름을 바꿔 주세요" {
		t.Fatalf("지적 = %+v, 오류 = %v", got, err)
	}
	if got, err := p.ChangesRequested(ctx, "T-1", "", written.Add(time.Minute)); err != nil || got != nil {
		t.Errorf("이미 반영한 뒤인데 %+v %v", got, err)
	}
}

// 일감 ID가 같아도 프로젝트가 다르면 기록이 섞이지 않는다.
func TestMemory_ProjectsDoNotShareRunRecords(t *testing.T) {
	dir := t.TempDir()
	web := Memory{Dir: dir, Project: "app-web"}
	server := Memory{Dir: dir, Project: "app-server"}
	rec := core.RunRecord{TaskID: "1", Title: "제목", Outcome: core.OutcomeEscalated, Notes: []string{"웹에서 생긴 일"}}
	if err := web.Record(context.Background(), rec); err != nil {
		t.Fatal(err)
	}

	got, _, _, err := server.Context(context.Background(), core.Task{ID: "1", Title: "다른 일감"})
	if err != nil || got != "" {
		t.Errorf("다른 프로젝트의 기록이 문맥에 들어옴: %q, 오류 = %v", got, err)
	}
	got, _, _, err = web.Context(context.Background(), core.Task{ID: "1", Title: "제목"})
	if err != nil || !strings.Contains(got, "runs/app-web--1.md") || !strings.Contains(got, "웹에서 생긴 일") {
		t.Errorf("자기 프로젝트의 기록이 없음: %q, 오류 = %v", got, err)
	}
}

// 기록 폴더의 파일과 다른 일감의 기록은 제목 일치로 문맥에 들어가지 않는다.
// 같은 일감의 기록은 들어가되, 사람의 수정 요청과 시도별 리뷰 지적, 문서 불일치 보고 메모는 뺀다.
func TestMemory_ContextSkipsRunRecords(t *testing.T) {
	dir := t.TempDir()
	m := Memory{Dir: dir}
	ctx := context.Background()
	writeFile(t, filepath.Join(dir, "runs", "토픽.md"), "기록 폴더에 둔 글")
	other := core.RunRecord{TaskID: "T-2", Title: "토픽 추가", Outcome: core.OutcomePublished, Attempts: 1, Notes: []string{"다른 일감의 메모"}, At: fixedNow()}
	own := core.RunRecord{TaskID: "T-1", Title: "토픽 추가", Outcome: core.OutcomeEscalated, Attempts: 2, At: fixedNow(), Notes: []string{
		"3번 구현했지만 통과하지 못했습니다.",
		"사람의 수정 요청:\n  - me (a.go:1): 사람이 쓴 지적",
		"시도 1 리뷰 지적:\n  - 리뷰어가 쓴 첫 지적\n  - 리뷰어가 쓴 둘째 지적",
		"시도 12 리뷰 지적:\n  - 열두 번째 시도의 지적",
		"문서 불일치 보고:\n  문서 불일치: 에이전트가 쓴 줄",
	}}
	for _, r := range []core.RunRecord{other, own} {
		if err := m.Record(ctx, r); err != nil {
			t.Fatal(err)
		}
	}
	raw, err := os.ReadFile(filepath.Join(dir, "runs", "T-1.md"))
	if err != nil || !strings.Contains(string(raw), "사람이 쓴 지적") || !strings.Contains(string(raw), "리뷰어가 쓴 둘째 지적") {
		t.Fatalf("기록 파일에 메모가 없음: %q, %v", raw, err)
	}

	got, _, _, err := m.Context(ctx, core.Task{ID: "T-1", Title: "토픽 추가"})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(got, "### 2026-") || !strings.Contains(got, "- 시도: 2회") || !strings.Contains(got, "3번 구현했지만 통과하지 못했습니다.") {
		t.Errorf("같은 일감의 기록이 문맥에 없음: %q", got)
	}
	for _, hidden := range []string{"기록 폴더에 둔 글", "다른 일감의 메모", "사람의 수정 요청", "사람이 쓴 지적", "리뷰 지적", "리뷰어가 쓴", "열두 번째", "문서 불일치", "에이전트가 쓴"} {
		if strings.Contains(got, hidden) {
			t.Errorf("문맥에 %q가 들어감: %q", hidden, got)
		}
	}
}

// 다른 페이지가 대신하게 된 페이지는 일감에 제목이 나와도 문맥으로 주지 않는다.
func TestMemory_SkipsSupersededPages(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "옛 배포 절차.md"), "---\ntitle: 옛 배포 절차\nsuperseded_by: 배포 절차\n---\n낡은 내용\n")
	writeFile(t, filepath.Join(dir, "배포 절차.md"), "---\ntitle: 배포 절차\n---\n지금 내용\n")

	got, _, _, err := Memory{Dir: dir}.Context(context.Background(), core.Task{ID: "1", Title: "옛 배포 절차와 배포 절차 정리"})
	if err != nil || strings.Contains(got, "낡은 내용") || !strings.Contains(got, "지금 내용") {
		t.Errorf("문맥 = %q, 오류 = %v", got, err)
	}
}

// 머리말을 YAML로 읽지 못하면 대체된 페이지인지 알 수 없다. 낡은 내용을 지시에 넣지 않고 오류로 알린다.
func TestMemory_UnreadableFrontmatterIsAnError(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "옛 배포 절차.md"), "---\ntitle: 옛 배포 절차\napproved_by: @me\nsuperseded_by: 배포 절차\n---\n낡은 내용\n")

	got, _, _, err := Memory{Dir: dir}.Context(context.Background(), core.Task{ID: "1", Title: "옛 배포 절차 정리"})
	if err == nil || !strings.Contains(err.Error(), "옛 배포 절차.md") || got != "" {
		t.Errorf("문맥 = %q, 오류 = %v", got, err)
	}
	// 일감과 관련 없는 페이지는 읽지 않으므로 다른 일감을 막지 않는다.
	if _, _, _, err := (Memory{Dir: dir}).Context(context.Background(), core.Task{ID: "2", Title: "다른 일"}); err != nil {
		t.Errorf("관련 없는 일감에서 오류 = %v", err)
	}
}

// macOS의 Finder로 만든 파일은 이름의 한글 자모가 풀려 있다(NFD). 일감 글은 조합형(NFC)이라 글자 그대로 견주면 맞지 않는다.
func TestMemory_MatchesDecomposedFileNames(t *testing.T) {
	const (
		composed   = "배포 규칙"      // NFC
		decomposed = "배포 규칙" // 같은 글의 NFD
	)
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, decomposed+".md"), "금요일에는 배포하지 않는다\n")
	writeFile(t, filepath.Join(dir, "롤백.md"), "되돌릴 때는 이전 태그로\n")
	// 자모가 풀린 한 글자 이름은 룬이 둘이지만 한 글자다. 짧은 제목으로 보고 뺀다.
	writeFile(t, filepath.Join(dir, "배.md"), "한 글자 제목\n")
	names, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	kept := false
	for _, e := range names {
		kept = kept || e.Name() == decomposed+".md"
	}
	if !kept {
		t.Skip("이 파일 시스템은 자모가 풀린 이름을 그대로 두지 않습니다")
	}

	got, _, _, err := Memory{Dir: dir}.Context(context.Background(), core.Task{ID: "1", Title: composed + " 고치기", Body: "배 한 척"})
	if err != nil || !strings.Contains(got, "금요일에는 배포하지 않는다") || strings.Contains(got, "한 글자 제목") {
		t.Errorf("조합형 일감 글과 풀린 파일 이름: 문맥 = %q, 오류 = %v", got, err)
	}
	// 반대로 일감 글의 자모가 풀려 있어도(풀린 이름을 붙여 넣은 글) 조합형 이름의 페이지를 찾는다.
	got, _, _, err = Memory{Dir: dir}.Context(context.Background(), core.Task{ID: "2", Title: "롤백 절차"})
	if err != nil || !strings.Contains(got, "되돌릴 때는 이전 태그로") {
		t.Errorf("풀린 일감 글과 조합형 파일 이름: 문맥 = %q, 오류 = %v", got, err)
	}
}

// 한 페이지가 상한을 넘겨도 이름순으로 뒤에 오는 짧은 페이지는 들어간다. 빠진 페이지는 이름으로 알린다.
func TestMemory_SkipsOnlyPagesOverTheLimit(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "가 배포.md"), "가 배포는 금요일에 하지 않는다")
	writeFile(t, filepath.Join(dir, "배포 절차.md"), strings.Repeat("배포 절차의 긴 줄\n", 500)) // 12,500바이트
	writeFile(t, filepath.Join(dir, "배포 확인.md"), "배포 뒤 상태 확인 주소를 연다")
	task := core.Task{ID: "1", Title: "가 배포, 배포 절차와 배포 확인 고치기"}

	got, used, dropped, err := Memory{Dir: dir, MaxBytes: 8000}.Context(context.Background(), task)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(got, "금요일에 하지 않는다") || !strings.Contains(got, "상태 확인 주소를 연다") || strings.Contains(got, "긴 줄") {
		t.Errorf("문맥에 든 절 = %q", headings(got))
	}
	if !reflect.DeepEqual(dropped, []string{"배포 절차.md"}) {
		t.Errorf("빠졌다고 알린 페이지 = %q", dropped)
	}
	if !reflect.DeepEqual(used, []string{"가 배포.md", "배포 확인.md"}) {
		t.Errorf("넣었다고 알린 페이지 = %q", used)
	}
	// 상한이 없으면 모두 들어가고 빠진 것이 없다.
	if got, _, dropped, err := (Memory{Dir: dir}).Context(context.Background(), task); err != nil || len(headings(got)) != 3 || dropped != nil {
		t.Errorf("상한 없음: 절 %q, 빠진 것 %q, 오류 = %v", headings(got), dropped, err)
	}
}

func headings(memo string) []string {
	var out []string
	for _, line := range strings.Split(memo, "\n") {
		if strings.HasPrefix(line, "## ") {
			out = append(out, line)
		}
	}
	return out
}
