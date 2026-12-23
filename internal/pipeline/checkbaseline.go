package pipeline

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

	"software-factory/internal/workspace"
)

// CheckBaseline은 점검마다 지난 결과를 두는 파일이다.
type CheckBaseline struct {
	Path string
}

const checkBaselineVersion = 1

// checkSlack은 간격을 잴 때 빼 주는 시간이다. 매주 같은 시각에 도는 cron이 몇 초 일찍 시작해도 한 주를 건너뛰지 않는다.
const checkSlack = time.Hour

// checkRecord는 점검 하나의 지난 결과다.
type checkRecord struct {
	CommandSHA  string    `json:"command_sha"`
	BaseSHA     string    `json:"base_sha"`
	Passed      bool      `json:"passed"`
	Fingerprint string    `json:"fingerprint"`
	TaskID      string    `json:"task_id"`
	RanAt       time.Time `json:"ran_at"`
	FullAt      time.Time `json:"full_at"`
}

type checkRecords struct {
	Version int                    `json:"version"`
	Checks  map[string]checkRecord `json:"checks"`
}

// load는 기준선을 읽는다. 파일이 없으면 빈 기준선이고, 읽을 수 없는 내용이면 덮어쓰지 않게 오류를 낸다.
func (b *CheckBaseline) load() (checkRecords, error) {
	empty := checkRecords{Version: checkBaselineVersion, Checks: map[string]checkRecord{}}
	raw, err := os.ReadFile(b.Path)
	if errors.Is(err, fs.ErrNotExist) {
		return empty, nil
	}
	if err != nil {
		return empty, fmt.Errorf("점검 기준선: %w", err)
	}
	var r checkRecords
	if err := json.Unmarshal(raw, &r); err != nil {
		return empty, fmt.Errorf("점검 기준선 %s를 읽을 수 없습니다. 파일을 지우면 처음부터 다시 봅니다: %w", b.Path, err)
	}
	if r.Version != checkBaselineVersion {
		return empty, fmt.Errorf("점검 기준선 %s의 version이 %d입니다 (%d만 읽음). 파일을 지우면 처음부터 다시 봅니다", b.Path, r.Version, checkBaselineVersion)
	}
	if r.Checks == nil {
		r.Checks = map[string]checkRecord{}
	}
	return r, nil
}

// save는 임시 파일에 쓰고 이름을 바꿔, 중간에 끊겨도 반쯤 쓰인 기준선이 남지 않게 한다.
func (b *CheckBaseline) save(r checkRecords) (err error) {
	raw, err := json.MarshalIndent(r, "", "  ")
	if err != nil {
		return fmt.Errorf("점검 기준선: %w", err)
	}
	tmp, err := os.CreateTemp(filepath.Dir(b.Path), ".checks-baseline-*")
	if err != nil {
		return fmt.Errorf("점검 기준선 저장: %w", err)
	}
	defer func() {
		if err != nil {
			err = errors.Join(err, os.Remove(tmp.Name()))
		}
	}()
	_, werr := tmp.Write(append(raw, '\n'))
	if err := errors.Join(werr, tmp.Close()); err != nil {
		return fmt.Errorf("점검 기준선 저장: %w", err)
	}
	if err := os.Rename(tmp.Name(), b.Path); err != nil {
		return fmt.Errorf("점검 기준선 저장: %w", err)
	}
	return nil
}

// commandSHA는 점검의 결과에 닿는 설정(run, network, paths)의 해시다. done과 scope는 결과에 닿지 않는다.
func commandSHA(c workspace.Check) (string, error) {
	raw, err := json.Marshal(struct {
		Run     string
		Network bool
		Paths   []string
	}{c.Run, c.Network, c.Paths})
	if err != nil {
		return "", err
	}
	return hashString(string(raw)), nil
}

func hashString(s string) string {
	sum := sha256.Sum256([]byte(s))
	return hex.EncodeToString(sum[:])
}

var (
	ansiCodes  = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]`)
	timestamps = regexp.MustCompile(`\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})`)
	durations  = regexp.MustCompile(`\b(\d+h)?(\d+m)?\d+(\.\d+)?(ns|µs|us|ms|s)\b`)
	addresses  = regexp.MustCompile(`\b0x[0-9a-fA-F]+\b`)
	fileLines  = regexp.MustCompile(`(\.[A-Za-z][A-Za-z0-9]*|\bMakefile|\bDockerfile):\d+(:\d+)?`)
)

// checkFingerprint는 점검 출력에서 실행마다 달라지는 것(색, 작업 폴더, 시각, 걸린 시간, 주소, 줄 번호, 줄 순서)을
// 지운 뒤의 해시다. 그 밖의 숫자와 이름은 그대로라 바뀌면 다른 결과다.
func checkFingerprint(output, workDir string) string {
	output = ansiCodes.ReplaceAllString(output, "")
	// macOS의 임시 폴더처럼 링크를 따라간 경로로 찍는 도구가 있다. 긴 쪽부터 바꾼다.
	if resolved, err := filepath.EvalSymlinks(workDir); err == nil && resolved != workDir {
		output = strings.ReplaceAll(output, resolved, "<work>")
	}
	output = strings.ReplaceAll(output, workDir, "<work>")
	output = timestamps.ReplaceAllString(output, "<time>")
	output = durations.ReplaceAllString(output, "<dur>")
	output = addresses.ReplaceAllString(output, "<addr>")
	output = fileLines.ReplaceAllStringFunc(output, func(m string) string {
		parts := strings.Split(m, ":")
		return parts[0] + strings.Repeat(":<n>", len(parts)-1)
	})
	var lines []string
	for _, line := range strings.Split(output, "\n") {
		if line = strings.TrimRight(line, " \t\r"); line != "" {
			lines = append(lines, line)
		}
	}
	slices.Sort(lines)
	return hashString(strings.Join(slices.Compact(lines), "\n"))
}

// checkPlan은 점검 하나를 어떻게 돌릴지다.
type checkPlan struct {
	skip string // 돌리지 않는 까닭. 돌리면 빈 값
	full bool   // 지난 결과와 paths를 보지 않고 돌려 일감까지 만든다
}

// planCheck는 기록을 보고 이번에 점검을 돌릴지 정한다. changed는 sha 뒤로 base에서 바뀐 파일이다.
func planCheck(c workspace.Check, sha string, fullEvery int, prev checkRecord, found bool, now time.Time,
	changed func(sha string) ([]string, bool, error)) (checkPlan, error) {
	due := func(at time.Time, days int) bool {
		return !now.Before(at.Add(time.Duration(days)*24*time.Hour - checkSlack))
	}
	switch {
	case !found || prev.CommandSHA != sha:
		return checkPlan{full: true}, nil
	case c.Every > 0 && !due(prev.RanAt, c.Every):
		return checkPlan{skip: "주기 전"}, nil
	case due(prev.FullAt, fullEvery):
		return checkPlan{full: true}, nil
	case len(c.Paths) > 0:
		files, known, err := changed(prev.BaseSHA)
		if err != nil {
			return checkPlan{}, err
		}
		if known && len(workspace.InsidePaths(c.Paths, files)) == 0 {
			return checkPlan{skip: "바뀐 파일 없음"}, nil
		}
	}
	return checkPlan{}, nil
}
