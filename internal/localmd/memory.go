package localmd

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"

	"golang.org/x/text/unicode/norm"
	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
)

// Memory는 폴더의 md 페이지를 기억으로 쓴다.
// 문맥: 페이지 제목(파일 이름)이 일감 글에 나오면 그 페이지를 넣는다. 그 일감의 지난 실행 기록이 있으면 그것도 넣는다.
// 실행 기록 중 사람의 수정 요청과 시도별 리뷰 지적 메모는 넣지 않는다.
// 기록: 실행 결과를 runs/<프로젝트>--<일감 ID>.md 에 덧붙인다.
type Memory struct {
	Dir      string
	MaxBytes int // 문맥 상한. 넘으면 뒤 페이지를 뺀다
	// Project는 여러 프로젝트가 같은 폴더를 기억으로 쓸 때 기록 파일을 가르는 이름이다.
	// 일감 ID는 프로젝트마다 겹친다 (GitHub 이슈 번호 1은 레포마다 있다).
	Project string
}

const (
	runsDir = "runs"
	// llm-wiki의 tools/lint.py가 같은 값을 쓴다(MIN_NORM_TITLE). 바꾸면 그쪽도 고친다.
	minTitleRunes = 2
)

// runNoteHead는 파이프라인이 실행 기록에 남기는 사람의 수정 요청, 시도별 리뷰 지적, 문서 불일치 보고 메모의 머리 줄이다(pipeline.runNote). 바꾸면 그쪽도 고친다.
// 수정 요청과 리뷰 지적은 다음 실행의 지시에 피드백(태그로 감싼 자료)으로만 들어가야 하고,
// 문서 불일치 보고는 사람이 확인하지 않은 에이전트의 글이라 문맥에서 뺀다.
var runNoteHead = regexp.MustCompile(`^(사람의 수정 요청:|시도 [0-9]+ 리뷰 지적:|문서 불일치 보고:)$`)

// withoutRunNotes는 실행 기록에서 runNoteHead로 시작하는 메모를 뺀다. 메모는 빈 줄로 나뉜다.
func withoutRunNotes(record string) string {
	blocks := strings.Split(record, "\n\n")
	kept := blocks[:0]
	for _, b := range blocks {
		head, _, _ := strings.Cut(b, "\n")
		if !runNoteHead.MatchString(head) {
			kept = append(kept, b)
		}
	}
	return strings.Join(kept, "\n\n")
}

func (m Memory) runPath(taskID string) (string, error) {
	if taskID == "" || taskID != filepath.Base(taskID) {
		return "", fmt.Errorf("일감 ID %q가 올바르지 않습니다", taskID)
	}
	name := taskID
	if m.Project != "" {
		if m.Project != filepath.Base(m.Project) {
			return "", fmt.Errorf("프로젝트 이름 %q가 올바르지 않습니다", m.Project)
		}
		name = m.Project + "--" + taskID
	}
	return filepath.Join(m.Dir, runsDir, name+".md"), nil
}

// superseded는 페이지 머리말에 superseded_by가 있는지다. 다른 페이지가 대신하게 된 낡은 페이지다.
// 머리말이 있는데 읽지 못하면 오류다. 대체됐는지 모르는 페이지를 지시에 넣으면 낡은 규칙을 따르게 된다.
func superseded(raw []byte) (bool, error) {
	head, _, err := splitFrontmatter(raw)
	if err != nil {
		return false, nil // 머리말 없는 글(실행 기록 등)
	}
	var meta struct {
		SupersededBy string `yaml:"superseded_by"`
	}
	if err := yaml.Unmarshal(head, &meta); err != nil {
		return false, err
	}
	return meta.SupersededBy != "", nil
}

// Context는 일감과 관련된 페이지를 제목순으로 이어 붙인다. 대체된 페이지는 뺀다.
// 넣으면 MaxBytes를 넘는 페이지는 그것만 건너뛰고 뒤의 페이지를 계속 담는다.
// 넣은 페이지는 used로, 건너뛴 페이지는 dropped로 이름(Dir 기준 상대 경로, 문맥의 "## " 머리와 같은 값)을 돌려준다.
func (m Memory) Context(_ context.Context, t core.Task) (memo string, used, dropped []string, err error) {
	entries, err := os.ReadDir(m.Dir)
	if errors.Is(err, fs.ErrNotExist) {
		return "", nil, nil, nil
	}
	if err != nil {
		return "", nil, nil, err
	}
	// macOS의 Finder로 만든 파일은 이름의 자모가 풀려 있다(NFD). 양쪽을 조합형(NFC)으로 맞춰 견준다.
	text := strings.ToLower(norm.NFC.String(t.Title + "\n" + t.Body))
	var paths []string
	for _, e := range entries {
		name, isPage := strings.CutSuffix(e.Name(), ".md")
		title := norm.NFC.String(name)
		if e.IsDir() || !isPage || len([]rune(title)) < minTitleRunes {
			continue
		}
		if strings.Contains(text, strings.ToLower(title)) {
			paths = append(paths, filepath.Join(m.Dir, e.Name()))
		}
	}
	sort.Strings(paths)
	runPath, err := m.runPath(t.ID)
	if err == nil {
		if _, statErr := os.Stat(runPath); statErr == nil {
			paths = append(paths, runPath)
		}
	}

	var b strings.Builder
	for _, path := range paths {
		raw, err := os.ReadFile(path)
		if err != nil {
			return "", nil, nil, err
		}
		rel, _ := filepath.Rel(m.Dir, path)
		if old, err := superseded(raw); err != nil {
			return "", nil, nil, fmt.Errorf("%s의 머리말을 읽지 못했습니다: %w", rel, err)
		} else if old {
			continue
		}
		text := string(raw)
		if path == runPath {
			text = withoutRunNotes(text)
		}
		section := fmt.Sprintf("## %s\n\n%s\n\n", rel, strings.TrimSpace(text))
		if m.MaxBytes > 0 && b.Len()+len(section) > m.MaxBytes {
			dropped = append(dropped, rel)
			continue
		}
		b.WriteString(section)
		used = append(used, rel)
	}
	return strings.TrimSpace(b.String()), used, dropped, nil
}

// Record는 실행 결과를 그 일감의 기록 파일에 덧붙인다.
func (m Memory) Record(_ context.Context, r core.RunRecord) error {
	path, err := m.runPath(r.TaskID)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	var b strings.Builder
	fmt.Fprintf(&b, "### %s %s\n\n- 일감: %s %s\n- 시도: %d회\n", r.At.Format("2006-01-02 15:04"), r.Outcome, r.TaskID, r.Title, r.Attempts)
	if r.URL != "" {
		fmt.Fprintf(&b, "- 검토 요청: %s\n", r.URL)
	}
	for _, note := range r.Notes {
		fmt.Fprintf(&b, "\n%s\n", strings.TrimSpace(note))
	}
	b.WriteString("\n")
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return err
	}
	_, writeErr := f.WriteString(b.String())
	return errors.Join(writeErr, f.Close())
}
