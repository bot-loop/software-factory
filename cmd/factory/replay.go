package main

import (
	"context"
	"encoding/csv"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"

	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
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

// replayCase는 사례 폴더의 case.yaml이다.
type replayCase struct {
	Repo    string   `yaml:"repo"`     // 대상 레포의 주소나 경로
	BaseSHA string   `yaml:"base_sha"` // 일감을 처음 돌렸을 때의 base 커밋 (저널 runs.base_sha)
	Holdout []string `yaml:"holdout"`  // 올라간 커밋에서 돌릴 명령. 에이전트는 보지 못한다
}

// replayCmd는 replay run과 replay compare를 가른다. cfgPath는 견줄 설정(-c)이다.
func replayCmd(ctx context.Context, cfgPath string, args []string, out io.Writer) error {
	if len(args) == 0 {
		return errors.New("replay에는 run이나 compare가 필요합니다")
	}
	switch args[0] {
	case "run":
		return replayRun(ctx, cfgPath, args[1:], out)
	case "compare":
		return replayCompare(args[1:], out)
	}
	return fmt.Errorf("replay %q를 모릅니다 (run, compare)", args[0])
}

type replayOpts struct {
	cases, config, label, out, work string
	n                               int
}

func replayRun(ctx context.Context, cfgPath string, args []string, out io.Writer) (err error) {
	o := replayOpts{config: cfgPath}
	fs := flag.NewFlagSet("replay run", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	fs.StringVar(&o.cases, "cases", "cases", "사례 폴더들이 든 폴더")
	fs.StringVar(&o.label, "label", "", "이 설정의 이름. 결과 파일에서 설정을 가른다")
	fs.StringVar(&o.out, "out", "results.csv", "결과를 덧붙일 CSV")
	fs.StringVar(&o.work, "work", ".replay", "작업 폴더")
	fs.IntVar(&o.n, "n", 3, "사례마다 돌릴 횟수")
	if err := fs.Parse(args); err != nil || fs.NArg() != 0 {
		return errors.New("쓰는 법: factory -c <견줄 설정> replay run -label <이름> [-cases 폴더] [-n 횟수] [-out 결과 CSV] [-work 작업 폴더]")
	}
	if o.label == "" || o.label != filepath.Base(o.label) || strings.HasPrefix(o.label, ".") || o.n < 1 {
		return errors.New("-label은 폴더 이름으로 쓸 수 있는 글자여야 하고 -n은 1 이상이어야 합니다")
	}
	for _, p := range []*string{&o.cases, &o.config, &o.out, &o.work} {
		abs, err := filepath.Abs(*p)
		if err != nil {
			return err
		}
		*p = abs
	}
	names, err := replayCaseNames(o.cases)
	if err != nil {
		return err
	}
	w, closeOut, err := replayOpenCSV(o.out)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, closeOut()) }() // 결과 파일을 닫지 못했으면 덧붙인 줄을 믿을 수 없다
	for _, name := range names {
		for i := 1; i <= o.n; i++ {
			if ctx.Err() != nil {
				return ctx.Err()
			}
			row, err := replayOnce(ctx, o, name, i)
			if err != nil {
				return fmt.Errorf("%s %d회: %w", name, i, err)
			}
			if err := w.Write(row); err != nil {
				return err
			}
			w.Flush() // 중간에 멈춰도 끝난 실행은 남긴다
			if err := w.Error(); err != nil {
				return err
			}
			say(out, "%s %s %d/%d: %s", o.label, name, i, o.n, strings.Join(row[3:], " "))
		}
	}
	return nil
}

func replayCaseNames(dir string) ([]string, error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil, err
	}
	var names []string
	for _, e := range entries {
		if e.IsDir() && !strings.HasPrefix(e.Name(), ".") {
			names = append(names, e.Name())
		}
	}
	if len(names) == 0 {
		return nil, fmt.Errorf("%s 아래에 사례 폴더가 없습니다", dir)
	}
	return names, nil
}

func replayOpenCSV(path string) (*csv.Writer, func() error, error) {
	_, statErr := os.Stat(path)
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return nil, nil, err
	}
	w := csv.NewWriter(f)
	if errors.Is(statErr, os.ErrNotExist) {
		if err := w.Write(replayHeader); err != nil {
			return nil, nil, errors.Join(err, f.Close())
		}
	}
	return w, func() error { w.Flush(); return errors.Join(w.Error(), f.Close()) }, nil
}

var replayStatusLine = regexp.MustCompile(`(?m)^status:.*$`)

// replayOnce는 사례 하나를 새 프로젝트 폴더에서 한 번 돌리고 결과 한 줄을 돌려준다.
func replayOnce(ctx context.Context, o replayOpts, name string, i int) ([]string, error) {
	dir := filepath.Join(o.cases, name)
	var c replayCase
	if err := replayReadYAML(filepath.Join(dir, "case.yaml"), &c); err != nil {
		return nil, err
	}
	if c.Repo == "" || c.BaseSHA == "" {
		return nil, errors.New("case.yaml에 repo와 base_sha가 있어야 합니다")
	}
	task, err := os.ReadFile(filepath.Join(dir, "task.md"))
	if err != nil {
		return nil, err
	}
	if !replayStatusLine.Match(task) {
		return nil, errors.New("task.md 머리말에 status 줄이 없습니다")
	}
	task = replayStatusLine.ReplaceAll(task, []byte("status: ready"))

	proj := filepath.Join(o.work, o.label, name, strconv.Itoa(i))
	if err := os.RemoveAll(proj); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(filepath.Join(proj, "tasks"), 0o755); err != nil {
		return nil, err
	}
	// 실행마다 원격을 따로 둔다. 앞 실행이 올린 factory/R-1 브랜치가 다음 실행에 보이지 않게 한다.
	origin := filepath.Join(proj, "origin.git")
	if out, err := exec.CommandContext(ctx, "git", "clone", "--quiet", "--bare", c.Repo, origin).CombinedOutput(); err != nil {
		return nil, fmt.Errorf("git clone: %v: %s", err, out)
	}
	if out, err := replayGit(ctx, origin, "branch", "-f", replayBaseBranch, c.BaseSHA); err != nil {
		return nil, fmt.Errorf("base_sha %s: %v: %s", c.BaseSHA, err, out)
	}
	if err := os.WriteFile(filepath.Join(proj, "tasks", replayTaskID+".md"), task, 0o644); err != nil {
		return nil, err
	}
	if err := replayWriteConfig(o.config, proj, origin); err != nil {
		return nil, err
	}

	logFile, err := os.Create(filepath.Join(proj, "factory.log"))
	if err != nil {
		return nil, err
	}
	defer func() { _ = logFile.Close() }() // 로그는 사람이 읽는 참고 자료다
	start := time.Now()
	// 일감이 올라가지 않아도 저널에 결과가 남으므로 오류는 저널을 읽은 뒤에 판단한다. 진행 로그는 표준 오류로 간다.
	runErr := runProject(ctx, filepath.Join(proj, "factory.yaml"), []string{"run", replayTaskID}, logFile, o.label+" "+name+": ")
	seconds := int(time.Since(start).Seconds())
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	last, err := replayLastRun(filepath.Join(proj, ".factory", "journal.db"))
	if err != nil {
		return nil, fmt.Errorf("저널을 읽지 못했습니다 (run: %v): %w", runErr, err)
	}
	holdout := "none"
	if last.Outcome == core.OutcomePublished && len(c.Holdout) > 0 {
		run, err := replayRunner(filepath.Join(proj, "factory.yaml"))
		if err != nil {
			return nil, err
		}
		holdout, err = replayHoldout(ctx, run, origin, last.PushedSHA, dir, proj, c.Holdout)
		if err != nil {
			return nil, err
		}
	}
	success := "0"
	if last.Outcome == core.OutcomePublished && holdout != "fail" {
		success = "1"
	}
	return []string{o.label, name, strconv.Itoa(i), success, last.Outcome, last.Cause, holdout,
		strconv.Itoa(last.Attempts), strconv.FormatInt(last.CostMicros, 10), strconv.Itoa(seconds)}, nil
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
			if !filepath.IsAbs(d) {
				d = filepath.Join(filepath.Dir(src), d)
			}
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
	entries, err := os.ReadDir(src)
	if errors.Is(err, os.ErrNotExist) {
		return nil // 팩토리도 없는 폴더는 문맥 없이 돈다
	}
	if err != nil {
		return err
	}
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".md") {
			continue
		}
		raw, err := os.ReadFile(filepath.Join(src, e.Name()))
		if err != nil {
			return err
		}
		if err := os.WriteFile(filepath.Join(dst, e.Name()), raw, 0o644); err != nil {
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

type replayTally struct {
	n, ok, falseOK int
	attempts       []int
	costMicros     int
}

func replayCompare(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("replay compare", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	a := fs.String("a", "", "기준 설정의 이름")
	b := fs.String("b", "", "후보 설정의 이름")
	alpha := fs.Float64("alpha", 0.05, "유의 수준")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *a == "" || *b == "" || fs.NArg() != 1 {
		return errors.New("쓰는 법: factory replay compare -a <기준> -b <후보> [-alpha 0.05] <결과 CSV>")
	}
	f, err := os.Open(fs.Arg(0))
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }() // 읽기만 한 파일이다
	rows, err := csv.NewReader(f).ReadAll()
	if err != nil {
		return err
	}
	if len(rows) == 0 || strings.Join(rows[0], ",") != strings.Join(replayHeader, ",") {
		return errors.New("결과 CSV의 머리 줄이 다릅니다")
	}
	total := map[string]*replayTally{*a: {}, *b: {}}
	perCase := map[string]map[string]*replayTally{}
	for _, r := range rows[1:] {
		t, ok := total[r[0]]
		if !ok {
			continue
		}
		if perCase[r[1]] == nil {
			perCase[r[1]] = map[string]*replayTally{*a: {}, *b: {}}
		}
		for _, x := range []*replayTally{t, perCase[r[1]][r[0]]} {
			x.n++
			if r[3] == "1" {
				x.ok++
			}
			if r[4] == core.OutcomePublished && r[6] == "fail" {
				x.falseOK++
			}
			if n, err := strconv.Atoi(r[7]); err == nil {
				x.attempts = append(x.attempts, n)
			}
			cost, _ := strconv.Atoi(r[8])
			x.costMicros += cost
		}
	}
	ta, tb := total[*a], total[*b]
	if ta.n == 0 || tb.n == 0 {
		return fmt.Errorf("%q나 %q의 결과가 없습니다", *a, *b)
	}
	names := make([]string, 0, len(perCase))
	for name := range perCase {
		names = append(names, name)
	}
	sort.Strings(names)
	say(out, "case\t%s\t%s", *a, *b)
	for _, name := range names {
		x, y := perCase[name][*a], perCase[name][*b]
		say(out, "%s\t%d/%d\t%d/%d", name, x.ok, x.n, y.ok, y.n)
	}
	say(out, "합계\t%d/%d\t%d/%d", ta.ok, ta.n, tb.ok, tb.n)
	say(out, "거짓 성공(올라갔지만 holdout 실패)\t%d\t%d", ta.falseOK, tb.falseOK)
	say(out, "시도 수 중앙값\t%s\t%s", replayMedian(ta.attempts), replayMedian(tb.attempts))
	say(out, "비용 합(USD)\t%.2f\t%.2f", float64(ta.costMicros)/1e6, float64(tb.costMicros)/1e6)
	p := fisherTwoSided(ta.ok, ta.n-ta.ok, tb.ok, tb.n-tb.ok)
	say(out, "Fisher 정확 검정(양쪽) p = %.3f", p)
	worse := tb.ok*ta.n < ta.ok*tb.n // 후보의 성공률이 기준보다 낮다
	switch {
	case p >= *alpha:
		say(out, "판정: 이 횟수로는 차이를 말할 수 없습니다 (p >= %.2f)", *alpha)
	case worse:
		say(out, "판정: 후보가 기준보다 나쁩니다")
		return &outcomeExit{code: replayExitWorse, outcome: "후보가 기준보다 나쁨"}
	default:
		say(out, "판정: 후보가 기준보다 낫습니다")
	}
	return nil
}

func replayMedian(xs []int) string {
	if len(xs) == 0 {
		return "-"
	}
	s := append([]int(nil), xs...)
	sort.Ints(s)
	if len(s)%2 == 1 {
		return strconv.Itoa(s[len(s)/2])
	}
	return strconv.FormatFloat(float64(s[len(s)/2-1]+s[len(s)/2])/2, 'g', -1, 64)
}

// replayLastRun은 재생한 프로젝트의 저널에서 마지막 실행을 읽는다.
func replayLastRun(db string) (journal.LastRun, error) {
	if _, err := os.Stat(db); err != nil {
		return journal.LastRun{}, err
	}
	j, err := journal.Open(db)
	if err != nil {
		return journal.LastRun{}, err
	}
	last, ok, err := j.LastRun()
	if err := errors.Join(err, j.Close()); err != nil {
		return journal.LastRun{}, err
	}
	if !ok {
		return journal.LastRun{}, errors.New("저널에 실행이 없습니다")
	}
	return last, nil
}

// replayRunner는 재생한 프로젝트의 설정으로 검증 명령을 돌리는 실행기를 만든다.
func replayRunner(cfgPath string) (runner.Runner, error) {
	_, deps, _, err := openProject(cfgPath, "")
	if err != nil {
		return nil, err
	}
	return deps.Runner, deps.Journal.Close()
}
