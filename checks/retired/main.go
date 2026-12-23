// retired는 은퇴한 모델·API·매개변수를 저장소에서 찾고, 은퇴일이 가까운 항목의 이슈를 만든다.
//
//	go run ./checks/retired scan    # 목록의 이름이 실행 코드와 설정에 있으면 1로 끝남
//	go run ./checks/retired issues  # 기한 안의 항목마다 이슈를 한 번만 만듦 (gh 필요)
//
// 저장소 맨 위에서 실행한다. 설정이나 실행 오류는 2로 끝난다(go run은 1로 바꿔 냄).
package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

	"gopkg.in/yaml.v3"

	"software-factory/internal/workspace"
)

const listPath = "checks/retired/list.yaml"

type config struct {
	NoticeDays  int          `yaml:"notice_days"`
	ExpiredDays int          `yaml:"expired_days"`
	Exclude     []string     `yaml:"exclude"`
	Retirements []retirement `yaml:"retirements"`
}

type retirement struct {
	Provider    string   `yaml:"provider"`
	Date        string   `yaml:"date"`
	Replacement string   `yaml:"replacement"`
	IDs         []string `yaml:"ids"`
}

func main() {
	os.Exit(run(os.Args[1:], time.Now().UTC(), os.Stdout, os.Stderr))
}

func run(args []string, now time.Time, stdout, stderr io.Writer) int {
	if len(args) != 1 || args[0] != "scan" && args[0] != "issues" {
		say(stderr, "쓰는 법: retired scan|issues")
		return 2
	}
	c, err := load(listPath)
	if err != nil {
		say(stderr, "%v", err)
		return 2
	}
	if args[0] == "issues" {
		if err := createIssues(c, now, stdout); err != nil {
			say(stderr, "%v", err)
			return 2
		}
		return 0
	}
	hits, files, err := scan(c)
	if err != nil {
		say(stderr, "%v", err)
		return 2
	}
	for _, h := range hits {
		say(stdout, "%s", h)
	}
	if len(hits) > 0 {
		say(stdout, "은퇴 대상 %d건. 대체로 바꾸거나, 테스트 자료면 %s의 exclude에 경로를 더함", len(hits), listPath)
		return 1
	}
	say(stdout, "파일 %d개에 은퇴 대상 없음", files)
	return 0
}

// say는 한 줄을 쓴다. 표준 출력과 오류에 쓰기가 실패하면 알릴 곳이 없어 오류를 보지 않는다.
func say(w io.Writer, format string, args ...any) {
	_, _ = fmt.Fprintf(w, format+"\n", args...)
}

func load(path string) (config, error) {
	var c config
	raw, err := os.ReadFile(path)
	if err != nil {
		return c, err
	}
	dec := yaml.NewDecoder(bytes.NewReader(raw))
	dec.KnownFields(true)
	if err := dec.Decode(&c); err != nil {
		return c, fmt.Errorf("%s: %w", path, err)
	}
	if c.NoticeDays <= 0 || c.ExpiredDays <= 0 {
		return c, fmt.Errorf("%s: notice_days와 expired_days는 1 이상이어야 함", path)
	}
	if len(c.Retirements) == 0 {
		return c, fmt.Errorf("%s: retirements가 비어 있음", path)
	}
	for _, rule := range c.Exclude {
		if err := workspace.CheckPathRule(rule); err != nil {
			return c, fmt.Errorf("%s: exclude %q: %w", path, rule, err)
		}
	}
	for i, r := range c.Retirements {
		if _, err := time.Parse(time.DateOnly, r.Date); err != nil {
			return c, fmt.Errorf("%s: retirements[%d].date: %w", path, i, err)
		}
		if r.Provider == "" || r.Replacement == "" || len(r.IDs) == 0 || slices.Contains(r.IDs, "") {
			return c, fmt.Errorf("%s: retirements[%d]: provider, replacement, ids를 모두 적어야 함", path, i)
		}
	}
	return c, nil
}

// scan은 git이 아는 파일(추적 중이거나 무시하지 않는 새 파일) 가운데 제외 목록 밖의 것을 읽는다.
func scan(c config) (hits []string, files int, err error) {
	out, err := exec.Command("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard").Output()
	if err != nil {
		return nil, 0, fmt.Errorf("git ls-files: %w", withStderr(err))
	}
	paths := strings.FieldsFunc(string(out), func(r rune) bool { return r == 0 })
	excluded := workspace.InsidePaths(c.Exclude, paths)
	for _, p := range paths {
		if slices.Contains(excluded, p) {
			continue
		}
		name := filepath.FromSlash(p)
		info, err := os.Lstat(name)
		if errors.Is(err, fs.ErrNotExist) {
			continue // 지웠지만 아직 index에 있음
		}
		if err != nil {
			return nil, 0, err
		}
		if !info.Mode().IsRegular() {
			continue // 심볼릭 링크와 서브모듈
		}
		raw, err := os.ReadFile(name)
		if err != nil {
			return nil, 0, err
		}
		if bytes.IndexByte(raw, 0) >= 0 {
			continue // 바이너리
		}
		files++
		for n, line := range strings.Split(string(raw), "\n") {
			for _, r := range c.Retirements {
				for _, id := range r.IDs {
					if contains(line, id) {
						hits = append(hits, fmt.Sprintf("%s:%d: %s (%s 은퇴 %s, 대체: %s)", p, n+1, id, r.Provider, r.Date, r.Replacement))
					}
				}
			}
		}
	}
	if files == 0 {
		return nil, 0, errors.New("검사한 파일이 없음. 저장소 맨 위에서 실행해야 함")
	}
	return hits, files, nil
}

// bedrockSuffix는 Amazon Bedrock이 모델 ID 뒤에 붙이는 판 표시(-v1:0)다.
var bedrockSuffix = regexp.MustCompile(`^-v[0-9]+:[0-9]+`)

// contains는 line에 id가 더 긴 이름의 일부가 아닌 채로 있는지다.
// 뒤에 판 번호나 접미사가 이어지면 다른 이름이고, 앞의 "--"는 명령 인자라 맞는 것으로 본다.
// Bedrock 접미사는 같은 모델이라 떼고 본다.
func contains(line, id string) bool {
	for from := 0; ; {
		i := strings.Index(line[from:], id)
		if i < 0 {
			return false
		}
		start := from + i
		before, after := line[:start], line[start+len(id):]
		after = bedrockSuffix.ReplaceAllString(after, "")
		leftOK := before == "" || strings.HasSuffix(before, "--") || !nameByte(before[len(before)-1])
		versioned := len(after) > 1 && after[0] == '.' && nameByte(after[1])
		rightOK := after == "" || !nameByte(after[0]) && !versioned
		if leftOK && rightOK {
			return true
		}
		from = start + 1
	}
}

func nameByte(b byte) bool {
	return b == '_' || b == '-' || b >= '0' && b <= '9' || b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z'
}

// createIssues는 은퇴일이 [오늘-expired_days, 오늘+notice_days]에 든 항목을 공급사·날짜로 묶어
// 같은 제목의 이슈(닫힌 것 포함)가 없을 때만 만든다.
func createIssues(c config, now time.Time, stdout io.Writer) error {
	today := now.UTC().Truncate(24 * time.Hour)
	due := map[string][]retirement{} // 제목 → 항목
	for _, r := range c.Retirements {
		date, err := time.Parse(time.DateOnly, r.Date)
		if err != nil {
			return err
		}
		if date.After(today.AddDate(0, 0, c.NoticeDays)) || date.Before(today.AddDate(0, 0, -c.ExpiredDays)) {
			continue
		}
		title := fmt.Sprintf("[점검] %s 은퇴 기한 %s", r.Provider, r.Date)
		due[title] = append(due[title], r)
	}
	if len(due) == 0 {
		say(stdout, "기한 안의 항목 없음")
		return nil
	}
	out, err := exec.Command("gh", "issue", "list", "--state", "all", "--limit", "10000", "--json", "title").Output()
	if err != nil {
		return fmt.Errorf("gh issue list: %w", withStderr(err))
	}
	var existing []struct {
		Title string `json:"title"`
	}
	if err := json.Unmarshal(out, &existing); err != nil {
		return fmt.Errorf("gh issue list 출력: %w", err)
	}
	for _, issue := range existing {
		delete(due, issue.Title)
	}
	for _, title := range slices.Sorted(maps.Keys(due)) {
		cmd := exec.Command("gh", "issue", "create", "--title", title, "--body-file", "-")
		cmd.Stdin = strings.NewReader(issueBody(due[title]))
		if _, err := cmd.Output(); err != nil {
			return fmt.Errorf("gh issue create %q: %w", title, withStderr(err))
		}
		say(stdout, "이슈 생성: %s", title)
	}
	return nil
}

func issueBody(rs []retirement) string {
	var b strings.Builder
	fmt.Fprintf(&b, "## 대상 (은퇴일 %s)\n", rs[0].Date)
	for _, r := range rs {
		fmt.Fprintf(&b, "- `%s`\n  - 대체: %s\n", strings.Join(r.IDs, "`, `"), r.Replacement)
	}
	b.WriteString("\n## 할 일\n" +
		"- 저장소 밖 호출을 공급사 콘솔의 사용량 CSV로 확인\n" +
		"- 쓰는 곳이 있으면 대체 모델을 평가해 비교\n" +
		"- 모델 교체는 사람이 함\n" +
		"- 절차: docs/운영.md 「모델·API 은퇴」\n")
	return b.String()
}

// withStderr는 명령이 표준 오류에 남긴 말을 오류에 붙인다.
func withStderr(err error) error {
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return fmt.Errorf("%w: %s", err, bytes.TrimSpace(exit.Stderr))
	}
	return err
}
