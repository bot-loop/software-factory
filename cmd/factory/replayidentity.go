package main

import (
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"software-factory/internal/pipeline"
)

// replayIdentity는 재생 한 벌의 정체다. 설정과 에이전트가 보는 지시가 같으면 같다.
type replayIdentity struct {
	V            int                    `json:"v"` // 1. 정규화 방법을 바꾸면 올림
	Config       map[string]any         `json:"config"`
	Instructions []pipeline.Instruction `json:"instructions"`
	Memory       []replayPage           `json:"memory"`
}

type replayPage struct {
	Name string `json:"name"`
	SHA  string `json:"sha256"`

	raw []byte
}

// replayDropKeys는 재생 결과에 닿지 않아 정체에서 빼는 설정 키다. 점으로 단계를 나눈다.
var replayDropKeys = []string{
	"repo", "tracker", "publisher", "notifier", "heartbeat", "work_dir", "record", "memory.dir",
	"limits.max_runs_per_day", "limits.max_in_review", "limits.review_reminder_days", "limits.max_tasks_per_poll",
	"limits.max_ci_reworks", "limits.revert_watch_days", "limits.scout_merged_days", "limits.min_free_mb",
	"shadow_merge",
}

// replayIdentityOf는 설정 파일 cfgPath로 돌리는 재생의 정체(SHA-256)다. 정체의 원문은 어디에도 쓰지 않는다.
func replayIdentityOf(cfgPath string, control bool) (sha string, err error) {
	cfg, root, err := loadConfig(cfgPath) // 모르는 키나 읽지 못하는 값은 여기서 오류다
	if err != nil {
		return "", err
	}
	raw := map[string]any{} // 주석, 키 순서, 따옴표, 표기의 차이는 여기서 사라진다
	if err := replayReadYAML(cfgPath, &raw); err != nil {
		return "", err
	}
	for _, key := range replayDropKeys {
		parent, child, nested := strings.Cut(key, ".")
		if !nested {
			delete(raw, key)
		} else if m, ok := raw[parent].(map[string]any); ok {
			delete(m, child)
			if len(m) == 0 {
				delete(raw, parent)
			}
		}
	}
	id := replayIdentity{V: 1, Config: raw, Memory: []replayPage{}, Instructions: pipeline.Instructions(pipeline.InstructionOptions{
		Control:        control,
		SpecCheck:      len(cfg.SpecCheck.Command) > 0,
		AskQuestions:   cfg.Agent.AskQuestions,
		Review:         len(cfg.Reviewer.Command) > 0,
		ReviewCriteria: cfg.Reviewer.Criteria,
		SecondReview:   len(cfg.SecondReviewer.Command) > 0,
	})}
	// 대조 지시는 문맥을 읽지 않는다.
	if cfg.Memory.Dir != "" && !control {
		if id.Memory, err = replayPages(replayMemoryDir(root, cfg.Memory.Dir)); err != nil {
			return "", err
		}
	}
	return id.sum()
}

func (id replayIdentity) sum() (string, error) {
	raw, err := json.Marshal(id) // 맵의 키는 정렬된다
	if err != nil {
		return "", fmt.Errorf("재생의 정체를 만들지 못했습니다: %w", err)
	}
	return fmt.Sprintf("%x", sha256.Sum256(raw)), nil
}

// replayMemoryDir는 설정의 memory.dir이다. 상대 경로는 설정 파일이 있는 폴더 기준이다.
func replayMemoryDir(root, dir string) string {
	if filepath.IsAbs(dir) {
		return dir
	}
	return filepath.Join(root, dir)
}

// replayPages는 재생이 복사하는 문맥 페이지다: dir 바로 아래의 .md를 이름순으로. 폴더가 없으면 빈 목록이다.
func replayPages(dir string) ([]replayPage, error) {
	pages := []replayPage{}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		return pages, nil // 팩토리도 없는 폴더는 문맥 없이 돈다
	}
	if err != nil {
		return nil, err
	}
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".md") {
			continue
		}
		raw, err := os.ReadFile(filepath.Join(dir, e.Name()))
		if err != nil {
			return nil, err
		}
		pages = append(pages, replayPage{Name: e.Name(), SHA: fmt.Sprintf("%x", sha256.Sum256(raw)), raw: raw})
	}
	return pages, nil
}
