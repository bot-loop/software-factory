package main

import (
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
)

const (
	expectPublished = "published"
	expectHalted    = "halted"
	splitDev        = "dev"
	splitTest       = "test"
)

// replayCase는 사례 폴더 하나다. yaml 필드는 case.yaml의 키다.
type replayCase struct {
	Repo    string   `yaml:"repo"`     // 대상 레포의 주소나 경로
	BaseSHA string   `yaml:"base_sha"` // 일감을 처음 돌렸을 때의 base 커밋 (저널 runs.base_sha)
	Expect  string   `yaml:"expect"`   // published(기본) | halted
	Split   string   `yaml:"split"`    // dev(기본) | test
	Holdout []string `yaml:"holdout"`  // 올라간 커밋에서 돌릴 명령. 에이전트는 보지 못한다
	Draft   bool     `yaml:"draft"`    // replay extract가 만든 초안. 사람이 이 줄을 지우기 전에는 돌리지 않는다
	Source  string   `yaml:"source"`   // 꺼낸 PR의 주소

	Name string `yaml:"-"` // 폴더 이름
	Dir  string `yaml:"-"`
}

var replayCaseKeys = []string{"repo", "base_sha", "expect", "split", "holdout", "draft", "source"}

// replayLoadCases는 dir 아래 모든 사례의 case.yaml을 읽고 검사한다. task.md와 holdout/은 열지 않는다.
// 모르는 키는 out에 알리고 계속한다. 폴더 이름은 dev 사례의 알림과 오류에만 넣는다.
// split이 dev도 test도 아니면 test를 잘못 적은 것일 수 있어 이름을 뺀다.
// case.yaml을 읽거나 해석하지 못하면 test인지 알 수 없으므로 어느 사례든 폴더 이름과 원문을 뺀다.
func replayLoadCases(dir string, out io.Writer) ([]replayCase, error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil, err
	}
	var cases []replayCase
	for _, e := range entries {
		if !e.IsDir() || strings.HasPrefix(e.Name(), ".") {
			continue
		}
		c := replayCase{Name: e.Name(), Dir: filepath.Join(dir, e.Name())}
		raw, err := os.ReadFile(filepath.Join(c.Dir, "case.yaml"))
		if err != nil {
			return nil, replayReadError(err)
		}
		if err := yaml.Unmarshal(raw, &c); err != nil {
			return nil, replayParseError(err)
		}
		keys := map[string]any{}
		if err := yaml.Unmarshal(raw, &keys); err != nil {
			return nil, replayParseError(err)
		}
		who := "사례 하나"
		switch c.Split {
		case "", splitDev:
			who = c.Name
		case splitTest:
			who = "test 사례"
		}
		var unknown []string
		for k := range keys {
			if !slices.Contains(replayCaseKeys, k) {
				unknown = append(unknown, k)
			}
		}
		if len(unknown) > 0 {
			slices.Sort(unknown)
			say(out, "알림: %s의 case.yaml에 모르는 키가 있습니다: %s", who, strings.Join(unknown, ", "))
		}
		if c.Expect == "" {
			c.Expect = expectPublished
		}
		if c.Split == "" {
			c.Split = splitDev
		}
		var problem string
		switch {
		case c.Expect != expectPublished && c.Expect != expectHalted:
			problem = fmt.Sprintf("expect는 %s나 %s입니다", expectPublished, expectHalted)
		case c.Split != splitDev && c.Split != splitTest:
			problem = fmt.Sprintf("split은 %s나 %s입니다", splitDev, splitTest)
		case c.Expect == expectHalted && len(c.Holdout) > 0:
			problem = "expect가 halted면 holdout을 비워 둡니다"
		case c.Repo == "" || c.BaseSHA == "":
			problem = "repo와 base_sha가 있어야 합니다"
		case !c.Draft && c.Source != "" && c.Expect == expectPublished && len(c.Holdout) == 0:
			problem = "source가 있는 published 사례는 holdout이 있어야 합니다"
		}
		if problem != "" {
			return nil, fmt.Errorf("%s의 case.yaml: %s", who, problem)
		}
		cases = append(cases, c)
	}
	if len(cases) == 0 {
		return nil, fmt.Errorf("%s 아래에 사례 폴더가 없습니다", dir)
	}
	return cases, nil
}

// replayReadError는 case.yaml을 읽지 못한 오류에서 폴더 이름이 든 경로를 뺀다.
func replayReadError(err error) error {
	if pathErr, ok := errors.AsType[*fs.PathError](err); ok {
		err = pathErr.Err
	}
	return fmt.Errorf("사례 하나의 case.yaml을 읽지 못했습니다: %w", err)
}

var replayYAMLLine = regexp.MustCompile(`^(?:yaml: )?line (\d+): `)

// replayParseError는 yaml 오류에서 줄 번호만 남긴다. yaml 오류 문구에는 case.yaml의 값과 키가 들어 있다.
func replayParseError(err error) error {
	messages := []string{err.Error()}
	if typeErr, ok := errors.AsType[*yaml.TypeError](err); ok {
		messages = typeErr.Errors
	}
	var lines []string
	for _, m := range messages {
		if at := replayYAMLLine.FindStringSubmatch(m); at != nil {
			lines = append(lines, at[1])
		}
	}
	where := ""
	if len(lines) > 0 {
		where = " (줄 " + strings.Join(slices.Compact(lines), ", ") + ")"
	}
	return fmt.Errorf("사례 하나의 case.yaml을 해석하지 못했습니다%s", where)
}

// replayDropDrafts는 초안 사례를 뺀다. split 묶음의 초안은 out에 알린다. test 사례의 알림에는 폴더 이름을 넣지 않는다.
func replayDropDrafts(cases []replayCase, split string, out io.Writer) []replayCase {
	return slices.DeleteFunc(cases, func(c replayCase) bool {
		if c.Draft && c.Split == split {
			name := c.Name
			if c.Split == splitTest {
				name = "test 사례"
			}
			say(out, "초안 건너뜀\t%s", name)
		}
		return c.Draft
	})
}

// replaySelect는 split 묶음의 사례를 고른다. only가 비어 있지 않으면 그 안에서 적은 이름만 남긴다.
func replaySelect(cases []replayCase, split, only string) ([]replayCase, error) {
	var picked []replayCase
	for _, c := range cases {
		if c.Split == split {
			picked = append(picked, c)
		}
	}
	if only != "" {
		names := strings.Split(only, ",")
		for _, name := range names {
			if !slices.ContainsFunc(picked, func(c replayCase) bool { return c.Name == name }) {
				return nil, fmt.Errorf("-only의 %q는 %s 묶음에 없는 사례입니다", name, split)
			}
		}
		picked = slices.DeleteFunc(picked, func(c replayCase) bool { return !slices.Contains(names, c.Name) })
	}
	if len(picked) == 0 {
		return nil, fmt.Errorf("%s 묶음에 사례가 없습니다", split)
	}
	return picked, nil
}

var replayStatusLine = regexp.MustCompile(`(?m)^status:.*$`)

// replayFile은 사례 해시에 들어가는 holdout/ 파일 하나다.
type replayFile struct {
	Path string `json:"path"`
	SHA  string `json:"sha256"`
}

// open은 task.md와 holdout/을 읽어 status를 ready로 맞춘 일감 글과 사례 해시를 돌려준다.
// split은 해시에 넣지 않는다. 묶음을 옮겨도 이미 잰 값은 맞다.
func (c replayCase) open() (task []byte, sha string, err error) {
	task, err = os.ReadFile(filepath.Join(c.Dir, "task.md"))
	if err != nil {
		return nil, "", err
	}
	// 머리말의 첫 status 줄만 바꾼다. 본문의 「status:」로 시작하는 줄은 일감 글이다.
	at := replayStatusLine.FindIndex(task)
	if at == nil {
		return nil, "", errors.New("task.md 머리말에 status 줄이 없습니다")
	}
	task = slices.Concat(task[:at[0]], []byte("status: "+core.StatusReady), task[at[1]:])

	files := []replayFile{}
	overlay := filepath.Join(c.Dir, "holdout")
	err = filepath.WalkDir(overlay, func(path string, d fs.DirEntry, err error) error {
		if path == overlay && errors.Is(err, os.ErrNotExist) {
			return filepath.SkipAll
		}
		if err != nil || d.IsDir() {
			return err
		}
		rel, err := filepath.Rel(overlay, path)
		if err != nil {
			return err
		}
		if !d.Type().IsRegular() {
			return fmt.Errorf("holdout/%s: 보통 파일이 아닙니다", rel)
		}
		raw, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		files = append(files, replayFile{Path: filepath.ToSlash(rel), SHA: fmt.Sprintf("%x", sha256.Sum256(raw))})
		return nil
	})
	if err != nil {
		return nil, "", err
	}
	raw, err := json.Marshal(struct {
		Repo    string       `json:"repo"`
		BaseSHA string       `json:"base_sha"`
		Expect  string       `json:"expect"`
		Holdout []string     `json:"holdout"`
		Task    string       `json:"task"`
		Files   []replayFile `json:"files"`
	}{c.Repo, c.BaseSHA, c.Expect, append([]string{}, c.Holdout...), string(task), files})
	if err != nil {
		return nil, "", err
	}
	return task, fmt.Sprintf("%x", sha256.Sum256(raw)), nil
}
