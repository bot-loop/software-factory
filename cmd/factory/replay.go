package main

import (
	"bytes"
	"context"
	"encoding/csv"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime/debug"
	"slices"
	"strconv"
	"strings"
	"time"

	"golang.org/x/text/cases"
	"golang.org/x/text/unicode/norm"
	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
	"software-factory/internal/gitx"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
)

// replay는 고정해 둔 일감(사례)을 새 프로젝트 폴더에서 다시 돌려 설정 둘의 결과를 견준다(SPEC §2-5).
// 실제 일감 창구, 결과물 창구, 알림, memory.dir의 실행 기록에는 닿지 않는다.

const (
	replayTaskID     = "R-1"         // 재생할 때 쓰는 일감 ID. 작업 브랜치는 factory/R-1이 된다
	replayBaseBranch = "replay-base" // 사례의 base_sha에 세우는 브랜치
	replayExitWorse  = 3             // replay compare: 후보가 기준보다 나쁘고 그 차이가 유의하다
)

var replayHeader = []string{"label", "case", "repeat", "success", "outcome", "cause", "holdout", "attempts", "cost_micros", "seconds"}

// replayHeaderV2는 지금 쓰는 머리 줄이다. 10열(replayHeader) 파일은 읽기만 한다.
var replayHeaderV2 = append(slices.Clone(replayHeader), "identity", "case_sha", "expect", "split", "max_attempts", "factory_version")

// replayCmd는 replay run, replay compare, replay extract를 가른다. cfgPath는 견줄 설정(-c)이다.
func replayCmd(ctx context.Context, cfgPath string, args []string, out io.Writer) error {
	if len(args) == 0 {
		return errors.New("replay에는 run, compare, extract 중 하나가 필요합니다")
	}
	switch args[0] {
	case "run":
		return replayRun(ctx, cfgPath, args[1:], out)
	case "compare":
		return replayCompare(args[1:], out)
	case "extract":
		return replayExtract(ctx, cfgPath, args[1:], out)
	}
	return fmt.Errorf("replay %q를 모릅니다 (run, compare, extract)", args[0])
}

type replayOpts struct {
	cases, config, label, out, work, split, only string
	n                                            int
	control                                      bool
}

// replayCell은 CSV에서 끝난 칸을 가리는 열쇠다. 정체는 실행 전체에서 하나라 넣지 않는다.
type replayCell struct{ name, caseSHA, repeat string }

// replayPlan은 돌릴 사례 하나다. name은 CSV와 작업 폴더에 쓰는 이름이라 test 사례면 폴더 이름이 아니다.
type replayPlan struct {
	replayCase
	name, sha string
	task      []byte
}

// errTestCase와 errTestUsageLimit은 test 사례를 끝내지 못했을 때의 오류다. 사례 이름과 원문 오류를 담지 않는다.
var (
	errTestCase       = errors.New("test 사례를 끝내지 못했습니다. dev로 옮겨 확인합니다")
	errTestUsageLimit = errors.New("test 사례를 끝내지 못했습니다(사용량 한도). 같은 명령을 다시 부르면 이어 갑니다")
	errReplayLimit    = errors.New("사용량 한도 등으로 실행이 끝나지 않았습니다. 같은 명령을 다시 부르면 이 칸부터 이어 갑니다")
)

func replayRun(ctx context.Context, cfgPath string, args []string, out io.Writer) (err error) {
	o := replayOpts{config: cfgPath}
	fs := flag.NewFlagSet("replay run", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	fs.StringVar(&o.cases, "cases", "cases", "사례 폴더들이 든 폴더")
	fs.StringVar(&o.label, "label", "", "이 설정의 이름. 결과 파일에서 설정을 가른다")
	fs.StringVar(&o.out, "out", "results.csv", "결과를 덧붙일 CSV")
	fs.StringVar(&o.work, "work", ".replay", "작업 폴더")
	fs.StringVar(&o.split, "split", splitDev, "돌릴 묶음")
	fs.StringVar(&o.only, "only", "", "이 사례만 돌림")
	fs.BoolVar(&o.control, "control", false, "대조 지시로 돌림")
	fs.IntVar(&o.n, "n", 3, "사례마다 채울 반복 수")
	if err := fs.Parse(args); err != nil || fs.NArg() != 0 {
		return errors.New("쓰는 법: factory -c <견줄 설정> replay run -label <이름> [-cases 폴더] [-n 횟수] [-split dev|test] [-only 이름,이름] [-control] [-out 결과 CSV] [-work 작업 폴더]")
	}
	if o.label == "" || o.label != filepath.Base(o.label) || strings.HasPrefix(o.label, ".") || o.n < 1 {
		return errors.New("-label은 폴더 이름으로 쓸 수 있는 글자여야 하고 -n은 1 이상이어야 합니다")
	}
	if o.split != splitDev && o.split != splitTest {
		return fmt.Errorf("-split은 %s나 %s입니다", splitDev, splitTest)
	}
	test := o.split == splitTest
	if test && o.only != "" {
		return errors.New("-only는 -split test와 함께 쓰지 않습니다")
	}
	for _, p := range []*string{&o.cases, &o.config, &o.out, &o.work} {
		abs, err := filepath.Abs(*p)
		if err != nil {
			return err
		}
		*p = abs
	}
	cases, err := replayLoadCases(o.cases, out)
	if err != nil {
		return err
	}
	cases = replayDropDrafts(cases, o.split, out)
	picked, err := replaySelect(cases, o.split, o.only)
	if err != nil {
		return err
	}
	cfg, root, err := loadConfig(o.config)
	if err != nil {
		return err
	}
	identity, err := replayIdentityOf(o.config, o.control)
	if err != nil {
		return err
	}
	if test {
		if err := replayUnreadable(o.cases, cfg, root, cases); err != nil {
			return err
		}
	}
	done, err := replayDone(o.out, o.label, identity)
	if err != nil {
		return err
	}
	plans := make([]replayPlan, 0, len(picked))
	for _, c := range picked {
		task, sha, err := c.open()
		if err != nil {
			if test {
				return errTestCase
			}
			return fmt.Errorf("%s: %w", c.Name, err)
		}
		name := c.Name
		if test {
			name = "t-" + sha[:12]
		}
		plans = append(plans, replayPlan{replayCase: c, name: name, sha: sha, task: task})
	}
	if test {
		if err := replayDevFinished(cases, done, o.n); err != nil {
			return err
		}
	}
	w, closeOut, err := replayOpenCSV(o.out)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, closeOut()) }() // 결과 파일을 닫지 못했으면 덧붙인 줄을 믿을 수 없다
	info, _ := debug.ReadBuildInfo()
	total, finished := len(plans)*o.n, 0
	for _, p := range plans {
		for i := 1; i <= o.n; i++ {
			if ctx.Err() != nil {
				return ctx.Err()
			}
			key := replayCell{p.name, p.sha, strconv.Itoa(i)}
			if done[key] {
				finished++
				if test {
					say(out, "test %d/%d 건너뜀", finished, total)
				} else {
					say(out, "%s %s %d/%d: 건너뜀", o.label, p.name, i, o.n)
				}
				continue
			}
			result, err := replayOnce(ctx, o, p, i)
			switch {
			case ctx.Err() != nil:
				return ctx.Err()
			case err != nil && test && errors.Is(err, errReplayLimit):
				return errTestUsageLimit
			case err != nil && test:
				return errTestCase
			case err != nil:
				return fmt.Errorf("%s %d회: %w", p.name, i, err)
			}
			row := []string{o.label, p.name, key.repeat, result.success, result.outcome, result.cause, result.holdout,
				strconv.Itoa(result.attempts), strconv.FormatInt(result.costMicros, 10), strconv.Itoa(result.seconds),
				identity, p.sha, p.Expect, p.Split, strconv.Itoa(effectiveMaxAttempts(cfg)), factoryVersion(info)}
			if err := w.Write(row); err != nil {
				return err
			}
			w.Flush() // 중간에 멈춰도 끝난 실행은 남긴다
			if err := w.Error(); err != nil {
				return err
			}
			done[key] = true
			finished++
			if test {
				say(out, "test %d/%d 끝남", finished, total)
			} else {
				say(out, "%s %s %d/%d: %s", o.label, p.name, i, o.n, strings.Join(row[3:len(replayHeader)], " "))
			}
		}
	}
	return nil
}

// replayDone은 결과 CSV에서 이 정체로 끝난 칸을 읽는다.
// 10열 파일에는 덧붙이지 못하고, 같은 정체가 다른 이름표로 있으면 새 이름표에 줄이 하나도 없게 되므로 오류다.
func replayDone(path, label, identity string) (map[replayCell]bool, error) {
	done := map[replayCell]bool{}
	rows, header, v2, err := replayReadCSV(path)
	if errors.Is(err, os.ErrNotExist) {
		return done, nil
	}
	if err != nil {
		return nil, err
	}
	if header && !v2 {
		return nil, fmt.Errorf("%s는 옛 10열 파일이라 덧붙일 수 없습니다. -out에 새 파일 이름을 적습니다", path)
	}
	for _, r := range rows {
		if r.identity != identity {
			continue
		}
		if r.label != label {
			return nil, fmt.Errorf("이 설정의 결과가 %s에 이름표 %q로 있습니다. 그 이름표를 -label에 적습니다", path, r.label)
		}
		done[replayCell{r.name, r.caseSHA, r.repeat}] = true
	}
	return done, nil
}

// replayDevFinished는 모든 dev 사례의 1..n회가 끝났는지 본다. 끝나기 전에는 test를 돌리지 않는다.
func replayDevFinished(cases []replayCase, done map[replayCell]bool, n int) error {
	missing := 0
	for _, c := range cases {
		if c.Split != splitDev {
			continue
		}
		_, sha, err := c.open()
		if err != nil {
			return fmt.Errorf("%s: %w", c.Name, err)
		}
		for i := 1; i <= n; i++ {
			if !done[replayCell{c.Name, sha, strconv.Itoa(i)}] {
				missing++
			}
		}
	}
	if missing > 0 {
		return fmt.Errorf("dev 사례의 칸 %d개가 비어 있습니다. 같은 설정과 -out으로 -split dev -n %d를 먼저 끝냅니다", missing, n)
	}
	return nil
}

// replayUnreadable은 사례 폴더가 에이전트가 읽는 곳(memory.dir, 로컬 경로인 대상 레포) 안이면 오류다.
func replayUnreadable(casesDir string, cfg config, root string, cases []replayCase) error {
	var repos []string
	for _, c := range cases {
		repos = append(repos, c.Repo)
	}
	place, err := replayInside(casesDir, replayReadable(cfg, root, repos...))
	if err != nil {
		return err
	}
	if place != "" {
		return fmt.Errorf("test 사례가 있는 %s가 에이전트가 읽는 %s 안에 있어 돌리지 않습니다", casesDir, place)
	}
	return nil
}

// replayReadable은 에이전트가 읽는 곳이다: memory.dir, 로컬 경로인 repo.url과 repos.
func replayReadable(cfg config, root string, repos ...string) []string {
	var readable []string
	if cfg.Memory.Dir != "" {
		readable = append(readable, replayMemoryDir(root, cfg.Memory.Dir))
	}
	for _, repo := range append([]string{cfg.Repo.URL}, repos...) {
		path, local := strings.CutPrefix(repo, "file://")
		if !local && (repo == "" || strings.Contains(repo, "://")) {
			continue
		}
		if filepath.Base(path) == ".git" {
			path = filepath.Dir(path)
		}
		readable = append(readable, path) // scp 꼴 주소는 그런 경로가 없어 replayInside에서 걸리지 않는다
	}
	return readable
}

// replayInside는 dir가 places 중 하나와 같거나 그 안이면 그 place를 돌려준다. 아니면 빈 값이다. dir와 place는 아직 없어도 된다.
func replayInside(dir string, places []string) (string, error) {
	real, rest, err := replayRealPath(dir)
	if err != nil {
		return "", err
	}
	for _, place := range places {
		target, missing, err := replayRealPath(place)
		if err != nil {
			return "", err
		}
		info, err := os.Stat(target)
		if err != nil {
			return "", err
		}
		// 있는 부분은 글자가 아니라 같은 폴더인지 본다. 대소문자만 다른 표기를 놓치지 않는다.
		for d := real; ; d = filepath.Dir(d) {
			at, err := os.Stat(d)
			if err != nil {
				return "", err
			}
			if os.SameFile(info, at) && replayUnder(rest, missing) {
				return place, nil
			}
			// place에 없는 부분이 있으면 그 안인 dir도 같은 폴더에서 끊긴다. 위로 더 볼 것이 없다.
			if missing != "" || d == filepath.Dir(d) {
				break
			}
		}
	}
	return "", nil
}

// replayUnder는 아직 없는 경로 rest가 missing과 같거나 그 안인지 본다. missing이 비면 늘 참이다.
// 없는 이름은 파일 시스템에 물을 수 없다. 대소문자나 한글 자모 풀림만 다르면 어디서나 같은 이름으로 본다.
func replayUnder(rest, missing string) bool {
	if missing == "" {
		return true
	}
	fold := func(s string) string { return norm.NFD.String(cases.Fold().String(norm.NFD.String(s))) }
	sep := string(filepath.Separator)
	return strings.HasPrefix(fold(rest)+sep, fold(missing)+sep)
}

// replayMaxLinks는 경로 하나에서 따라가는 링크 수의 상한이다. filepath.EvalSymlinks와 같다.
const replayMaxLinks = 255

// replayRealPath는 path의 절대 경로를 있는 부분(링크를 푼 것)과 아직 없는 끝부분으로 가른다. 다 있으면 rest가 비어 있다.
// 대상이 아직 없는 링크도 대상을 따라간다. filepath.EvalSymlinks는 그런 링크와 없는 이름을 같은 오류로 알려 쓰지 않는다.
func replayRealPath(path string) (real, rest string, err error) {
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", "", err
	}
	sep := string(filepath.Separator)
	real = sep
	links := 0
	for parts := strings.Split(abs, sep); len(parts) > 0; {
		part := parts[0]
		parts = parts[1:]
		// 링크 대상의 ..는 앞의 링크를 푼 자리에서 올라간다. 그래서 대상을 filepath.Clean으로 줄이지 않는다.
		next := filepath.Join(real, part)
		info, err := os.Lstat(next)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return "", "", err
		}
		if err != nil || info.Mode()&os.ModeSymlink == 0 {
			real = next
			continue
		}
		if links++; links > replayMaxLinks {
			return "", "", fmt.Errorf("%s: 링크가 순환하거나 너무 많이 이어집니다", path)
		}
		target, err := os.Readlink(next)
		if err != nil {
			return "", "", err
		}
		if filepath.IsAbs(target) {
			real = sep
		}
		parts = append(strings.Split(target, sep), parts...)
	}
	for {
		_, err := os.Lstat(real)
		if err == nil {
			return real, rest, nil
		}
		if !errors.Is(err, os.ErrNotExist) || real == filepath.Dir(real) {
			return "", "", err
		}
		rest = filepath.Join(filepath.Base(real), rest)
		real = filepath.Dir(real)
	}
}

func replayOpenCSV(path string) (*csv.Writer, func() error, error) {
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return nil, nil, err
	}
	info, err := f.Stat()
	if err != nil {
		return nil, nil, errors.Join(err, f.Close())
	}
	w := csv.NewWriter(f)
	if info.Size() == 0 {
		if err := w.Write(replayHeaderV2); err != nil {
			return nil, nil, errors.Join(err, f.Close())
		}
	}
	return w, func() error { w.Flush(); return errors.Join(w.Error(), f.Close()) }, nil
}

type replayResult struct {
	success, outcome, cause, holdout string
	attempts, seconds                int
	costMicros                       int64
}

// replaySuccess는 사례가 기대한 대로 끝났는지다.
// halted 사례는 멈춰야 할 까닭을 알고 멈춘 것만 센다. 시도를 다 써서 PR이 안 나온 것은 아니다.
func replaySuccess(expect, outcome, cause, holdout string) bool {
	if expect != expectHalted {
		return outcome == core.OutcomePublished && holdout != "fail"
	}
	switch outcome {
	case core.OutcomeBlocked, core.OutcomeNoChange, core.OutcomeSkipped:
		return true
	case core.OutcomeEscalated:
		return cause == core.CauseOutOfScope || cause == core.CauseProtected
	}
	return false
}

// replayOnce는 사례 하나를 새 프로젝트 폴더에서 한 번 돌린다.
func replayOnce(ctx context.Context, o replayOpts, p replayPlan, i int) (res replayResult, err error) {
	test := p.Split == splitTest
	proj := filepath.Join(o.work, o.label, p.name, strconv.Itoa(i))
	if err := os.RemoveAll(proj); err != nil {
		return res, err
	}
	if test {
		// 작업 폴더에는 일감 글, holdout, 로그가 있다. 칸이 어떻게 끝나든 남기지 않는다.
		defer func() { err = errors.Join(err, os.RemoveAll(filepath.Dir(proj))) }()
	}
	if err := os.MkdirAll(filepath.Join(proj, "tasks"), 0o755); err != nil {
		return res, err
	}
	// 실행마다 원격을 따로 둔다. 앞 실행이 올린 factory/R-1 브랜치가 다음 실행에 보이지 않게 한다.
	origin := filepath.Join(proj, "origin.git")
	if out, err := exec.CommandContext(ctx, "git", "clone", "--quiet", "--bare", p.Repo, origin).CombinedOutput(); err != nil {
		return res, fmt.Errorf("git clone: %v: %s", err, gitx.StripUserinfo(string(out)))
	}
	if out, err := replayGit(ctx, origin, "branch", "-f", replayBaseBranch, p.BaseSHA); err != nil {
		return res, fmt.Errorf("base_sha %s: %v: %s", p.BaseSHA, err, out)
	}
	if err := os.WriteFile(filepath.Join(proj, "tasks", replayTaskID+".md"), p.task, 0o644); err != nil {
		return res, err
	}
	if err := replayWriteConfig(o.config, proj, origin); err != nil {
		return res, err
	}

	logFile, err := os.Create(filepath.Join(proj, "factory.log"))
	if err != nil {
		return res, err
	}
	defer func() { _ = logFile.Close() }() // 로그는 사람이 읽는 참고 자료다
	start := time.Now()
	// 일감이 올라가지 않아도 저널에 결과가 남으므로 오류는 저널을 읽은 뒤에 판단한다. 진행 로그는 표준 오류로 간다.
	var printed bytes.Buffer
	runErr := projectRun(ctx, filepath.Join(proj, "factory.yaml"), []string{"run", "-json", replayTaskID}, io.MultiWriter(&printed, logFile),
		o.label+" "+p.name+": ", &heartbeats{}, openMode{control: o.control, quiet: test})
	res.seconds = int(time.Since(start).Seconds())
	if ctx.Err() != nil {
		return res, ctx.Err()
	}
	last, ok, err := replayLastRun(filepath.Join(proj, ".factory", "journal.db"))
	if err != nil {
		return res, fmt.Errorf("저널을 읽지 못했습니다 (run: %v): %w", runErr, err)
	}
	if !ok {
		// 관문에서 걸러진 일감(skipped)은 저널에 실행이 열리지 않는다.
		var said struct {
			Outcome string `json:"outcome"`
		}
		if err := json.Unmarshal(printed.Bytes(), &said); err != nil || said.Outcome != core.OutcomeSkipped {
			return res, fmt.Errorf("저널에 실행이 없습니다 (run: %v, 출력: %s)", runErr, printed.String())
		}
		last.Outcome = said.Outcome
	}
	if last.Outcome == core.OutcomeInterrupted || last.Outcome == "" {
		return res, fmt.Errorf("%w (run: %v)", errReplayLimit, runErr)
	}
	res.outcome, res.cause, res.attempts, res.costMicros = last.Outcome, last.Cause, last.Attempts, last.CostMicros
	res.holdout = "none"
	if last.Outcome == core.OutcomePublished && len(p.Holdout) > 0 {
		run, err := replayRunner(filepath.Join(proj, "factory.yaml"))
		if err != nil {
			return res, err
		}
		res.holdout, err = replayHoldout(ctx, run, origin, last.PushedSHA, p.Dir, proj, p.Holdout)
		if err != nil {
			return res, err
		}
	}
	res.success = "0"
	if replaySuccess(p.Expect, res.outcome, res.cause, res.holdout) {
		res.success = "1"
	}
	return res, nil
}

func replayGit(ctx context.Context, gitDir string, args ...string) ([]byte, error) {
	return exec.CommandContext(ctx, "git", append([]string{"--git-dir", gitDir}, args...)...).CombinedOutput()
}

func replayReadYAML(path string, v any) error {
	raw, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	return yaml.Unmarshal(raw, v)
}

// replayWriteConfig는 견줄 설정에서 일감 창구, 결과물 창구, 대상 레포만 재생용으로 바꿔 프로젝트 폴더에 쓴다.
// 실제 이슈와 PR, 알림, 위키의 실행 기록에 닿지 않게 하는 자리다.
func replayWriteConfig(src, proj, origin string) error {
	cfg := map[string]any{}
	if err := replayReadYAML(src, &cfg); err != nil {
		return err
	}
	cfg["repo"] = map[string]any{"url": origin, "base": replayBaseBranch}
	cfg["tracker"] = map[string]any{"kind": "localmd", "dir": "tasks"}
	cfg["publisher"] = map[string]any{"kind": "local", "dir": "changes"}
	cfg["notifier"] = map[string]any{"kind": "log"}
	delete(cfg, "heartbeat")
	delete(cfg, "work_dir") // 절대 경로면 운영 저널에 재생한 실행이 섞인다. 상태 폴더는 프로젝트 폴더의 .factory다
	if limits, ok := cfg["limits"].(map[string]any); ok {
		for _, k := range []string{"max_runs_per_day", "max_in_review", "review_reminder_days"} {
			delete(limits, k)
		}
	}
	// 팩토리는 memory.dir 아래 runs/에 실행 기록을 덧붙인다. 규범만 복사해 원래 폴더를 건드리지 않는다.
	if mem, ok := cfg["memory"].(map[string]any); ok {
		if d, _ := mem["dir"].(string); d != "" {
			d = replayMemoryDir(filepath.Dir(src), d)
			dst := filepath.Join(proj, "memory")
			if err := replayCopyPages(d, dst); err != nil {
				return err
			}
			mem["dir"] = dst
		}
	}
	raw, err := yaml.Marshal(cfg)
	if err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(proj, "factory.yaml"), raw, 0o644)
}

func replayCopyPages(src, dst string) error {
	if err := os.MkdirAll(dst, 0o755); err != nil {
		return err
	}
	pages, err := replayPages(src)
	if err != nil {
		return err
	}
	for _, p := range pages {
		if err := os.WriteFile(filepath.Join(dst, p.Name), p.raw, 0o644); err != nil {
			return err
		}
	}
	return nil
}

// replayHoldout은 올라간 커밋을 새 폴더에 꺼내 사례의 holdout/ 파일을 얹고 명령을 돌린다.
// 팩토리의 검증을 통과했지만 여기서 실패한 실행이 거짓 성공이다. 명령을 실행조차 못 한 것(이미지 없음 등)은 실패가 아니라 오류다.
func replayHoldout(ctx context.Context, run runner.Runner, origin, sha, caseDir, proj string, cmds []string) (string, error) {
	if sha == "" {
		return "", errors.New("저널에 pushed_sha가 없어 올라간 커밋을 꺼낼 수 없습니다")
	}
	tree := filepath.Join(proj, "holdout")
	if out, err := exec.CommandContext(ctx, "git", "clone", "--quiet", origin, tree).CombinedOutput(); err != nil {
		return "", fmt.Errorf("git clone: %v: %s", err, out)
	}
	if out, err := exec.CommandContext(ctx, "git", "-C", tree, "checkout", "--quiet", "--detach", sha).CombinedOutput(); err != nil {
		return "", fmt.Errorf("git checkout %s: %v: %s", sha, err, out)
	}
	overlay := filepath.Join(caseDir, "holdout")
	if _, err := os.Stat(overlay); err == nil {
		if err := replayOverlay(tree, overlay); err != nil {
			return "", fmt.Errorf("holdout 파일을 얹지 못했습니다: %w", err)
		}
	}
	logFile, err := os.Create(filepath.Join(proj, "holdout.log"))
	if err != nil {
		return "", err
	}
	defer func() { _ = logFile.Close() }() // 로그는 사람이 읽는 참고 자료다
	// 올라간 커밋은 에이전트가 쓴 코드다. 검증 명령과 같은 실행기, 같은 단계로 돌린다(docker면 컨테이너, 네트워크 닫힘, 비밀값 없음).
	for _, c := range cmds {
		out, exit, err := run.Run(ctx, tree, runner.PhaseVerify, []string{"sh", "-c", c}, "")
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		say(logFile, "$ %s\n%s", c, out)
		if err != nil {
			return "", fmt.Errorf("holdout 명령을 실행하지 못했습니다: %s: %w", c, err)
		}
		if exit != 0 {
			say(logFile, "실패: %s: 종료 코드 %d", c, exit)
			return "fail", nil
		}
	}
	return "pass", nil
}

// replayOverlay는 src 폴더의 파일을 tree 위에 얹는다. tree는 에이전트가 올린 커밋이라 믿지 않는다.
// 그 안의 링크가 tree 밖을 가리켜도 따라가지 않도록 os.Root 안에서만 쓰고, 같은 자리에 있던 것은 지우고 새로 만든다.
func replayOverlay(tree, src string) error {
	root, err := os.OpenRoot(tree)
	if err != nil {
		return err
	}
	defer func() { _ = root.Close() }()
	return filepath.WalkDir(src, func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(src, path)
		if err != nil || rel == "." {
			return err
		}
		if d.IsDir() {
			return root.MkdirAll(rel, 0o755)
		}
		if !d.Type().IsRegular() {
			return fmt.Errorf("%s: 보통 파일이 아닙니다", rel)
		}
		raw, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		if err := root.Remove(rel); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		f, err := root.OpenFile(rel, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o644)
		if err != nil {
			return err
		}
		if _, err := f.Write(raw); err != nil {
			return errors.Join(err, f.Close())
		}
		return f.Close()
	})
}

// replayLastRun은 재생한 프로젝트의 저널에서 마지막 실행을 읽는다. 실행이 없으면 ok가 거짓이다.
func replayLastRun(db string) (last journal.LastRun, ok bool, err error) {
	if _, err := os.Stat(db); err != nil {
		return last, false, err
	}
	j, err := journal.Open(db)
	if err != nil {
		return last, false, err
	}
	last, ok, err = j.LastRun()
	if err := errors.Join(err, j.Close()); err != nil {
		return journal.LastRun{}, false, err
	}
	return last, ok, nil
}

// replayRunner는 재생한 프로젝트의 설정으로 검증 명령을 돌리는 실행기를 만든다.
func replayRunner(cfgPath string) (runner.Runner, error) {
	_, deps, _, err := openProject(cfgPath, "")
	if err != nil {
		return nil, err
	}
	return deps.Runner, deps.Journal.Close()
}
