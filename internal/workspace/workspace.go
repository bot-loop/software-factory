// Package workspace는 일감마다 따로 받는 작업 폴더를 다룬다.
//
// Clean은 이 프로그램만 만지는 clone이고, Tree는 에이전트가 보는 사본이다.
// 에이전트가 .git 안(훅, 설정)을 고쳐도 이 프로그램의 git 명령에 닿지 않게, 변경은 Tree의 파일을
// Clean으로 복사해서만 받아 온다.
//
// 준비 명령은 Tree가 아니라 base 커밋의 파일만 꺼낸 폴더에서 돈다. Tree가 작업 브랜치(지난 실행의 에이전트가
// 올린 내용)에서 만들어졌어도, 네트워크가 열린 준비 단계에서 실행되는 레포의 파일은 base의 것이다.
// 준비 명령이 만든 것(의존성 등)만 Tree로 옮긴다.
//
// 검증은 Tree가 아니라 시도마다 새로 만드는 폴더에서 돈다. 그 폴더에는 올릴 내용(Clean)과
// 준비 명령이 만든 것만 들어가고, 에이전트가 올릴 내용 밖에 남긴 것은 들어가지 않는다.
package workspace

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"syscall"

	"gopkg.in/yaml.v3"

	"software-factory/internal/gitx"
	"software-factory/internal/runner"
)

// ConfigPath는 대상 레포가 준비·검증 방법을 적어 두는 파일이다. 이 값들은 팩토리가 아니라 레포가 정한다.
const ConfigPath = ".factory.yaml"

// ErrConfig는 대상 레포의 설정 파일이 없거나 잘못됐을 때다. 다시 시도해도 소용없다.
var ErrConfig = errors.New("대상 레포 설정 오류")

type repoConfig struct {
	Setup          []string `yaml:"setup"`
	Verify         []string `yaml:"verify"`
	ProtectedPaths []string `yaml:"protected_paths"`
	RefreshSetupOn []string `yaml:"refresh_setup_on"`
	Checks         []Check  `yaml:"checks"`
	// 이 날수마다 paths와 지난 결과를 보지 않고 점검을 모두 돌린다. 0이면 defaultFullEvery
	ChecksFullEvery int `yaml:"checks_full_every"`
	// 일감 설명에 있어야 하는 절 제목. 작업 폴더를 만들기 전에 RequiredSections로 읽는다
	RequiredSections []string `yaml:"required_sections"`
	// 참이면 에이전트를 부르기 전에 base 그대로 검증을 한 번 돌린다
	VerifyBaseline bool `yaml:"verify_baseline"`
	// 참이면 검증이 실패했을 때 같은 시도에서 한 번 더 돌린다
	VerifyRerun bool `yaml:"verify_rerun"`
	// 0보다 크면 에이전트가 바꾼 파일이 이보다 많을 때 다시 시키지 않고 멈춘다
	MaxChangedFiles int `yaml:"max_changed_files"`
	// 이 규칙에 맞는 파일을 바꾸면 테스트 파일도 함께 바꿔야 한다. 규칙은 보호 경로와 같다
	RequireTestsFor []string `yaml:"require_tests_for"`
	// 저장소 주인이 쓴 위협 모델 파일(저장소 안 상대 경로). 두 번째 리뷰 지시에 넣는다. 자동으로 보호 경로가 된다
	ThreatModel string `yaml:"threat_model"`
}

// ThreatModelMax는 두 번째 리뷰 지시에 넣는 위협 모델 파일의 최대 크기다. 넘으면 설정 오류로 멈춘다(잘라 넣으면 빠진 항목을 모른다).
const ThreatModelMax = 32 << 10

// Check는 레포가 주기적으로 돌려 보라고 정한 점검이다. 실패하면 일감이 된다.
type Check struct {
	Name    string `yaml:"name"`
	Run     string `yaml:"run"`
	Network bool   `yaml:"network"` // 바깥 접속이 필요한 점검 (의존성 새 버전 확인 등)
	// Done은 점검이 만드는 일감의 완료 조건에 더할 항목이다. "명령이 0으로 끝난다"만으로는 기준을 낮춰 통과시키는 것을 가르지 못하는 점검에 쓴다.
	Done []string `yaml:"done"`
	// Scope는 그 일감이 고쳐도 되는 경로다. 일감 본문의 범위 절이 되어 밖을 고친 시도는 올라가지 않는다.
	Scope []string `yaml:"scope"`
	// Every는 이 점검을 돌리는 최소 간격(날수)이다. 0이면 scout마다 돌린다.
	Every int `yaml:"every"`
	// Paths가 있으면 지난 점검 뒤 이 규칙에 맞는 파일이 바뀌었을 때만 돌린다. 규칙은 보호 경로와 같다.
	Paths []string `yaml:"paths"`
}

const (
	defaultFullEvery = 7
	maxCheckDays     = 365
)

// DefaultProtected는 에이전트가 바꾸면 자동 진행을 멈추는 경로다: CI, 에이전트 설정과 규칙, 검증 설정.
// .gitattributes는 diff에서 파일 내용을 감출 수 있어서 넣는다.
// .codex/는 Codex CLI가 저장소 안 .codex/config.toml의 설정을 그대로 실행해서 넣는다(CVE-2025-61260).
var DefaultProtected = []string{".github/", ".claude/", ".codex/", ConfigPath, "AGENTS.md", "CLAUDE.md", ".mcp.json", ".gitattributes"}

// Workspace는 준비된 작업 폴더다.
type Workspace struct {
	Clean     string
	Tree      string
	Scratch   string // 리뷰어가 도는 폴더. 리뷰마다 EmptyScratch로 비워 지시에 담긴 것만 보게 한다
	Branch    string
	Base      string
	BaseSHA   string // 작업 폴더를 만들 때의 origin/<Base> 커밋
	Setup     []string
	Verify    []string
	Checks    []Check
	FullEvery int // 점검을 전체로 돌리는 주기(날수)
	Protected []string
	Runner    runner.Runner
	Baseline  bool // 대상 레포 설정의 verify_baseline
	Rerun     bool // 대상 레포 설정의 verify_rerun
	MaxFiles  int  // 대상 레포 설정의 max_changed_files. 0이면 세지 않는다
	// 대상 레포 설정의 require_tests_for. 비어 있으면 테스트를 요구하지 않는다
	RequireTests []string
	// 대상 레포 설정의 threat_model 파일 내용. origin/<Base>에서 읽어 변경이 자기 리뷰 기준을 바꾸지 못한다. 없으면 빈 값
	ThreatModel string

	afterSetup string            // base의 파일을 꺼내 준비 명령을 돌린 폴더. 에이전트는 보지 못한다
	verifyDir  string            // 검증을 돌리는 폴더. 시도마다 새로 만든다
	refreshOn  []string          // 의존성 선언 파일의 규칙. 올릴 내용이 이것을 바꾸면 준비 명령을 다시 돌린다
	setupKey   string            // 준비 폴더가 지금 어떤 의존성 선언으로 준비됐는지. 빈 값이면 base의 것
	tracked    map[string]bool   // base에서 git이 관리하는 파일. 준비 폴더에서 이것을 뺀 나머지가 준비 명령이 만든 것이다
	setupInput map[string][]byte // 준비 명령을 돌리기 직전 준비 폴더의 의존성 선언 파일 내용. 준비 명령이 다시 쓴 것을 가리는 데 쓴다
	setupMade  []string          // 지난 준비 때 준비 폴더에서 에이전트의 폴더로 옮긴 파일(상대 경로). 다시 준비할 때 지우고 새로 옮긴다
	// 작업 브랜치와 origin/<Base>의 갈림점(merge-base). 이 일감의 변경은 여기서부터 센다.
	// 새 일감은 origin/<Base>와 같다. 재작업이나 이어 가기는 브랜치를 만든 때의 base라서, 그 뒤 base에 들어온 남의 변경이 섞이지 않는다
	forkPoint string
	// Required는 대상 레포가 정한 일감 설명의 필수 절 제목이다(required_sections)
	Required []string
}

var unsafeChars = regexp.MustCompile(`[^A-Za-z0-9._-]+`)

// Slug는 일감 ID를 폴더·브랜치 이름에 쓸 수 있게 바꾼다.
func Slug(id string) string {
	return strings.Trim(unsafeChars.ReplaceAllString(id, "-"), "-.")
}

// BranchFor는 일감의 작업 브랜치 이름이다.
func BranchFor(taskID string) string {
	return "factory/" + Slug(taskID)
}

// Prepare는 레포를 새로 받아 작업 브랜치를 만들고, 에이전트가 볼 사본을 만든다.
// 작업 브랜치가 원격에 이미 있으면 그 위에서 이어 가고, 없으면 base에서 새로 시작한다.
// continued는 재작업처럼 작업 브랜치가 꼭 있어야 하는 경우다.
// 준비·검증 명령과 보호 경로는 작업 폴더의 파일이 아니라 base 커밋에서 읽는다.
// 그래서 에이전트가 설정 파일을 고쳐도 이번 실행의 판정 기준은 그대로다.
func Prepare(ctx context.Context, r runner.Runner, repoURL, base, root, taskID string, continued bool) (*Workspace, error) {
	slug := Slug(taskID)
	if slug == "" {
		return nil, fmt.Errorf("일감 ID %q로 작업 폴더 이름을 만들 수 없습니다", taskID)
	}
	return prepare(ctx, r, repoURL, base, filepath.Join(root, slug), BranchFor(taskID), func(clone string) (string, error) {
		pushed := "origin/" + BranchFor(taskID)
		if _, err := gitx.Run(ctx, clone, "rev-parse", "--verify", "--quiet", "refs/remotes/"+pushed); err == nil {
			return pushed, nil
		} else if continued {
			return "", fmt.Errorf("원격에 작업 브랜치 %s가 없습니다", BranchFor(taskID))
		}
		return "origin/" + base, nil
	})
}

// 점검의 작업 폴더와 clone 안의 브랜치 이름이다. Slug는 점으로 시작하는 이름을 만들지 않고
// 일감의 브랜치는 모두 factory/ 아래라서, 어떤 일감과도 겹치지 않는다. 이 브랜치는 원격에서 찾지도 올리지도 않는다.
const (
	scoutFolder = ".scout"
	scoutBranch = "factory-scout"
)

// PrepareScout는 점검의 작업 폴더를 만든다. 원격에 어떤 작업 브랜치가 있든 늘 origin/<base>에서 시작한다.
func PrepareScout(ctx context.Context, r runner.Runner, repoURL, base, root string) (*Workspace, error) {
	return prepare(ctx, r, repoURL, base, filepath.Join(root, scoutFolder), scoutBranch, func(string) (string, error) {
		return "origin/" + base, nil
	})
}

// prepare는 top 아래에 작업 폴더를 만든다. startAt은 받은 clone에서 작업 브랜치를 시작할 자리다.
func prepare(ctx context.Context, r runner.Runner, repoURL, base, top, branch string, startAt func(clone string) (string, error)) (*Workspace, error) {
	if err := RemoveAll(top); err != nil {
		return nil, err
	}
	w := &Workspace{
		Clean: filepath.Join(top, "repo"), Tree: filepath.Join(top, "tree"), Scratch: filepath.Join(top, "review"),
		Branch: branch, Base: base, Runner: r,
		afterSetup: filepath.Join(top, "setup"), verifyDir: filepath.Join(top, "verify"), tracked: map[string]bool{},
	}
	if err := os.MkdirAll(w.Scratch, 0o755); err != nil {
		return nil, err
	}
	// 태그는 받지 않는다. 이름이 origin/<base>인 태그가 있으면 git이 base 브랜치 대신 그것을 읽을 수 있다.
	if _, err := gitx.Run(ctx, top, "clone", "--quiet", "--no-tags", "--", repoURL, w.Clean); err != nil {
		return nil, err
	}
	from, err := startAt(w.Clean)
	if err != nil {
		return nil, err
	}
	if _, err := gitx.Run(ctx, w.Clean, "checkout", "--quiet", "-B", w.Branch, from); err != nil {
		return nil, err
	}
	sha, err := gitx.Run(ctx, w.Clean, "rev-parse", "origin/"+base)
	if err != nil {
		return nil, err
	}
	w.BaseSHA = sha
	fork, err := gitx.Run(ctx, w.Clean, "merge-base", "HEAD", "origin/"+base)
	if err != nil {
		return nil, fmt.Errorf("작업 브랜치 %s와 %s의 갈림점을 찾지 못했습니다: %w", w.Branch, base, err)
	}
	w.forkPoint = fork
	cfg, err := readConfig(ctx, w.Clean, "origin/"+base)
	if err != nil {
		return nil, err
	}
	w.Setup, w.Verify, w.Checks = cfg.Setup, cfg.Verify, cfg.Checks
	w.FullEvery = cfg.ChecksFullEvery
	if w.FullEvery == 0 {
		w.FullEvery = defaultFullEvery
	}
	w.Protected = append(append([]string{}, DefaultProtected...), cfg.ProtectedPaths...)
	w.refreshOn = cfg.RefreshSetupOn
	w.Baseline, w.Rerun, w.MaxFiles = cfg.VerifyBaseline, cfg.VerifyRerun, cfg.MaxChangedFiles
	w.RequireTests = cfg.RequireTestsFor
	w.Required = cfg.RequiredSections
	if cfg.ThreatModel != "" {
		w.Protected = append(w.Protected, cfg.ThreatModel)
		// 폴더나 심볼릭 링크도 git show가 글(목록, 링크 경로)을 내놓으므로 일반 파일인지 먼저 본다
		entry, err := gitx.Run(ctx, w.Clean, "ls-tree", "origin/"+base, "--", cfg.ThreatModel)
		if err != nil {
			return nil, err
		}
		if !strings.HasPrefix(entry, "100") {
			return nil, fmt.Errorf("%w: %s의 threat_model %s가 origin/%s에 일반 파일로 없습니다", ErrConfig, ConfigPath, cfg.ThreatModel, base)
		}
		raw, err := gitx.Run(ctx, w.Clean, "show", "origin/"+base+":"+cfg.ThreatModel)
		if err != nil {
			return nil, err
		}
		if len(raw) > ThreatModelMax {
			return nil, fmt.Errorf("%w: %s의 threat_model %s가 %d바이트입니다 (%d바이트까지)", ErrConfig, ConfigPath, cfg.ThreatModel, len(raw), ThreatModelMax)
		}
		w.ThreatModel = raw
	}

	listed, err := gitx.Run(ctx, w.Clean, "ls-tree", "-r", "--name-only", "-z", "origin/"+base)
	if err != nil {
		return nil, err
	}
	for _, name := range strings.Split(listed, "\x00") {
		w.tracked[name] = true
	}
	if err := copyTree(w.Clean, w.Tree, copyOptions{skipGit: true}); err != nil {
		return nil, err
	}
	// 에이전트가 자기 변경을 git으로 볼 수 있게 사본에 새 저장소를 만든다. 이 뒤로 이 프로그램은 사본에서 git을 돌리지 않는다.
	for _, args := range [][]string{
		{"init", "--quiet", "-b", w.Branch},
		{"add", "-A"},
		{"-c", "user.name=factory", "-c", "user.email=factory@localhost", "commit", "--quiet", "--allow-empty", "-m", "base"},
	} {
		if _, err := gitx.Run(ctx, w.Tree, args...); err != nil {
			return nil, err
		}
	}
	return w, nil
}

// readConfig는 clone의 rev 커밋에서 대상 레포 설정을 읽고 확인한다.
// 멈춤이나 시간 상한으로 git이 끝나면 ctx의 오류를 그대로 돌려준다. 설정 오류(ErrConfig)는 파일이 정말 없을 때뿐이다.
func readConfig(ctx context.Context, clone, rev string) (repoConfig, error) {
	var cfg repoConfig
	raw, err := gitx.Run(ctx, clone, "show", rev+":"+ConfigPath)
	if err != nil {
		if cerr := ctx.Err(); cerr != nil {
			return cfg, cerr
		}
		listed, lerr := gitx.Run(ctx, clone, "ls-tree", "--name-only", rev, "--", ConfigPath)
		if lerr == nil && listed == "" {
			return cfg, fmt.Errorf("%w: %s에 %s 파일이 없습니다", ErrConfig, rev, ConfigPath)
		}
		return cfg, err
	}
	dec := yaml.NewDecoder(strings.NewReader(raw))
	dec.KnownFields(true)
	if err := dec.Decode(&cfg); err != nil {
		return cfg, fmt.Errorf("%w: %s: %v", ErrConfig, ConfigPath, err)
	}
	if len(cfg.Verify) == 0 {
		return cfg, fmt.Errorf("%w: %s의 verify가 비어 있습니다", ErrConfig, ConfigPath)
	}
	if cfg.MaxChangedFiles < 0 {
		return cfg, fmt.Errorf("%w: %s의 max_changed_files는 0 이상이어야 합니다 (0이면 세지 않음)", ErrConfig, ConfigPath)
	}
	if cfg.ChecksFullEvery < 0 || cfg.ChecksFullEvery > maxCheckDays {
		return cfg, fmt.Errorf("%w: %s의 checks_full_every는 1에서 %d 사이여야 합니다 (0이면 %d)", ErrConfig, ConfigPath, maxCheckDays, defaultFullEvery)
	}
	for _, k := range []struct {
		key   string
		rules []string
	}{{"protected_paths", cfg.ProtectedPaths}, {"require_tests_for", cfg.RequireTestsFor}, {"refresh_setup_on", cfg.RefreshSetupOn}} {
		for _, rule := range k.rules {
			if err := CheckPathRule(rule); err != nil {
				return cfg, fmt.Errorf("%w: %s의 %s 규칙 %q를 읽을 수 없습니다: %v", ErrConfig, ConfigPath, k.key, rule, err)
			}
		}
	}
	// threat_model 경로는 그대로 보호 경로 규칙이 된다. git이 읽는 파일과 규칙이 맞추는 파일이 같아야 하므로
	// glob 글자, ./.. 단계, 끝의 /, git의 rev:path 꼴을 받지 않는다. 다르면 위협 모델을 고친 변경이 멈추지 않는다.
	if t := cfg.ThreatModel; t != "" && (strings.ContainsAny(t, "\n:*?[]\\") ||
		strings.HasSuffix(t, "/") || CheckPathRule(t) != nil) {
		return cfg, fmt.Errorf("%w: %s의 threat_model %q는 저장소 안 파일 하나의 상대 경로여야 합니다 (glob 글자, . .. 단계 없이)", ErrConfig, ConfigPath, t)
	}
	for _, c := range cfg.Checks {
		if c.Name == "" || c.Run == "" {
			return cfg, fmt.Errorf("%w: %s의 checks 항목에는 name과 run이 있어야 합니다", ErrConfig, ConfigPath)
		}
		if c.Every < 0 || c.Every > maxCheckDays {
			return cfg, fmt.Errorf("%w: %s의 점검 %q의 every는 0에서 %d 사이여야 합니다", ErrConfig, ConfigPath, c.Name, maxCheckDays)
		}
		for _, rule := range c.Paths {
			if err := CheckPathRule(rule); err != nil {
				return cfg, fmt.Errorf("%w: %s의 점검 %q의 paths 규칙 %q를 읽을 수 없습니다: %v", ErrConfig, ConfigPath, c.Name, rule, err)
			}
		}
		for _, item := range c.Done {
			if strings.TrimSpace(item) == "" || strings.Contains(item, "\n") {
				return cfg, fmt.Errorf("%w: %s의 점검 %q의 done 항목은 비어 있지 않은 한 줄이어야 합니다", ErrConfig, ConfigPath, c.Name)
			}
		}
		for _, rule := range c.Scope {
			// 백틱은 범위 절이 경로를 가르는 글자라 경로 안에 있으면 다른 경로로 읽힌다.
			if err := CheckPathRule(rule); err != nil || strings.Contains(rule, "`") {
				return cfg, fmt.Errorf("%w: %s의 점검 %q의 scope 규칙 %q를 읽을 수 없습니다: %v", ErrConfig, ConfigPath, c.Name, rule, err)
			}
		}
	}
	return cfg, nil
}

// RequiredSections는 레포 base 브랜치의 .factory.yaml에 적힌 required_sections다.
// 일감 상태를 바꾸기 전에 거르려고 작업 폴더 없이 읽는다. root 아래에 레포를 얕게 받았다가 지운다.
func RequiredSections(ctx context.Context, repoURL, base, root string) (sections []string, err error) {
	if err := os.MkdirAll(root, 0o755); err != nil {
		return nil, err
	}
	tmp, err := os.MkdirTemp(root, "base-config-")
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, RemoveAll(tmp)) }()
	peek, err := Look(ctx, repoURL, base, filepath.Join(tmp, "repo"))
	if err != nil {
		return nil, err
	}
	cfg, err := readConfig(ctx, peek.dir, "HEAD")
	return cfg.RequiredSections, err
}

// Peek은 레포의 브랜치 하나를 내용 없이 얕게 받아 온 것이다. 일감을 돌리기 전에 레포를 살펴볼 때 쓴다.
type Peek struct {
	dir    string
	Branch string
}

// Look은 레포를 dir에 얕게 받는다. base가 비어 있으면 레포의 기본 브랜치를 본다.
func Look(ctx context.Context, repoURL, base, dir string) (*Peek, error) {
	args := []string{"clone", "--quiet", "--depth", "1", "--no-checkout"}
	if base != "" {
		args = append(args, "--branch", base)
	}
	if _, err := gitx.Run(ctx, filepath.Dir(dir), append(args, "--", repoURL, dir)...); err != nil {
		return nil, err
	}
	branch, err := gitx.Run(ctx, dir, "rev-parse", "--abbrev-ref", "HEAD")
	return &Peek{dir: dir, Branch: branch}, err
}

// CheckConfig는 그 브랜치의 대상 레포 설정이 있고 올바른지 본다.
func (p *Peek) CheckConfig(ctx context.Context) error {
	_, err := readConfig(ctx, p.dir, "HEAD")
	return err
}

// Commands는 그 브랜치의 대상 레포 설정이 실행 환경에서 돌리는 셸 명령 글이다(준비, 검증, 점검 순).
// 설정이 없거나 잘못됐으면 CheckConfig와 같은 오류다.
func (p *Peek) Commands(ctx context.Context) ([]string, error) {
	cfg, err := readConfig(ctx, p.dir, "HEAD")
	if err != nil {
		return nil, err
	}
	cmds := append(append([]string{}, cfg.Setup...), cfg.Verify...)
	for _, c := range cfg.Checks {
		cmds = append(cmds, c.Run)
	}
	return cmds, nil
}

// RootFiles는 레포 맨 위 폴더에 있는 이름들이다.
func (p *Peek) RootFiles(ctx context.Context) ([]string, error) {
	out, err := gitx.Run(ctx, p.dir, "ls-tree", "--name-only", "-z", "HEAD")
	if err != nil {
		return nil, err
	}
	return strings.FieldsFunc(out, func(r rune) bool { return r == 0 }), nil
}

// File은 그 브랜치의 파일 하나를 읽는다.
func (p *Peek) File(ctx context.Context, name string) (string, error) {
	return gitx.Run(ctx, p.dir, "show", "HEAD:"+name)
}

type copyOptions struct {
	// skipGit이면 이름이 .git인 것을 깊이와 상관없이 뺀다. 에이전트가 하위 폴더에 저장소를 만들어 두면
	// 이 프로그램의 git 명령이 그 저장소의 설정(fsmonitor 등)에 적힌 명령을 이 컴퓨터에서 실행하게 된다.
	skipGit bool
	// skip이 참인 경로(src 기준 상대 경로)는 옮기지 않는다.
	skip func(rel string) bool
	// keepExisting이면 dst에 이미 있는 것은 덮어쓰지 않는다.
	keepExisting bool
}

// copyTree는 src의 파일을 dst로 복사한다. 심볼릭 링크는 따라가지 않고 링크 그대로 옮긴다.
func copyTree(src, dst string, opt copyOptions) error {
	return filepath.WalkDir(src, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(src, p)
		if err != nil {
			return err
		}
		pass := func() error {
			if d.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		// macOS의 파일 시스템은 대소문자를 가리지 않아서 ".GIT"도 git에게는 저장소다.
		if (opt.skipGit && strings.EqualFold(d.Name(), ".git")) || (opt.skip != nil && opt.skip(filepath.ToSlash(rel))) {
			return pass()
		}
		target := filepath.Join(dst, rel)
		if opt.keepExisting && rel != "." {
			if existing, err := os.Lstat(target); err == nil {
				if d.IsDir() && existing.IsDir() {
					return nil // 안쪽은 따로 본다
				}
				return pass()
			}
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		switch {
		case d.IsDir():
			return os.MkdirAll(target, 0o755)
		case info.Mode()&fs.ModeSymlink != 0:
			link, err := os.Readlink(p)
			if err != nil {
				return err
			}
			return os.Symlink(link, target)
		case info.Mode().IsRegular():
			return copyFile(p, target, info.Mode().Perm())
		default:
			return nil // 소켓·장치 파일 등은 옮기지 않는다
		}
	})
}

// copyFile은 되는 파일 시스템에서는 내용을 복사하지 않고 복제한다. 의존성 폴더처럼 큰 것을 시도마다 옮기기 때문이다.
func copyFile(src, dst string, perm fs.FileMode) error {
	if cloneFile(src, dst) == nil {
		return nil
	}
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer func() { _ = in.Close() }()
	out, err := os.OpenFile(dst, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, perm)
	if err != nil {
		return err
	}
	_, copyErr := io.Copy(out, in)
	return errors.Join(copyErr, out.Close())
}

// Collect는 사본의 지금 상태를 Clean으로 가져와 스테이징하고, base 이후의 diff와 바뀐 파일 목록을 돌려준다.
// changed는 작업 브랜치의 마지막 커밋 뒤로 바뀐 것이 있는지다.
func (w *Workspace) Collect(ctx context.Context) (diff string, files []string, changed bool, err error) {
	entries, err := os.ReadDir(w.Clean)
	if err != nil {
		return "", nil, false, err
	}
	for _, e := range entries {
		if e.Name() == ".git" {
			continue
		}
		if err := RemoveAll(filepath.Join(w.Clean, e.Name())); err != nil {
			return "", nil, false, err
		}
	}
	if err := copyTree(w.Tree, w.Clean, copyOptions{skipGit: true}); err != nil {
		return "", nil, false, err
	}
	if _, err := gitx.Run(ctx, w.Clean, "add", "-A"); err != nil {
		return "", nil, false, err
	}
	// 하위 저장소로 스테이징된 것이 있으면 멈춘다. 그 안의 파일은 diff에 보이지 않고,
	// 다음 git 명령이 그 저장소의 설정(fsmonitor 등)을 이 컴퓨터에서 실행할 수 있다.
	raw, err := gitx.Run(ctx, w.Clean, "diff", "--cached", "--raw", "--no-renames", w.forkPoint)
	if err != nil {
		return "", nil, false, err
	}
	for _, line := range strings.Split(raw, "\n") {
		if f := strings.Fields(line); len(f) > 1 && f[1] == "160000" {
			return "", nil, false, fmt.Errorf("작업 폴더에 하위 저장소가 생겼거나 바뀌었습니다: %s", line)
		}
	}
	if diff, err = w.stagedDiff(ctx); err != nil {
		return "", nil, false, err
	}
	// -z 없이는 git이 ASCII가 아닌 경로를 따옴표와 8진수로 바꿔 적어서 보호 경로와 비교할 수 없다.
	// --no-renames 없이는 이름을 바꾼 파일의 원래 경로가 빠져서, 보호 파일을 밖으로 옮긴 것을 못 본다.
	names, err := gitx.Run(ctx, w.Clean, "diff", "--cached", "--name-only", "--no-renames", "-z", w.forkPoint)
	if err != nil {
		return "", nil, false, err
	}
	for _, name := range strings.Split(names, "\x00") {
		if name != "" {
			files = append(files, name)
		}
	}
	staged, err := gitx.Run(ctx, w.Clean, "diff", "--cached", "--name-only", "HEAD")
	if err != nil {
		return "", nil, false, err
	}
	return diff, files, staged != "", nil
}

var commitID = regexp.MustCompile(`^[0-9a-f]{7,64}$`)

// ChangedSince는 sha 뒤로 base에서 바뀐 파일이다. sha를 모르면 known이 거짓이다.
func (w *Workspace) ChangedSince(ctx context.Context, sha string) (files []string, known bool, err error) {
	// sha는 상태 파일에서 읽은 값이라 git의 선택 인자로 읽힐 모양은 받지 않는다
	if !commitID.MatchString(sha) {
		return nil, false, nil
	}
	if _, err := gitx.Run(ctx, w.Clean, "rev-parse", "--verify", "--quiet", sha+"^{commit}"); err != nil {
		return nil, false, ctx.Err()
	}
	out, err := gitx.Run(ctx, w.Clean, "diff", "--name-only", "--no-renames", "-z", sha, "origin/"+w.Base)
	if err != nil {
		return nil, false, err
	}
	return strings.FieldsFunc(out, func(r rune) bool { return r == 0 }), true, nil
}

// Delete는 에이전트가 삭제 표시로 알린 파일 하나를 작업 폴더(Tree)에서 지운다. Collect 전에 부른다.
// path는 작업 폴더 기준 상대 경로다. 지우지 않으면 그 사유가 오류로 나온다.
// 지우지 않는 것: 절대 경로, 작업 폴더를 벗어나는 경로, .git 아래, 심볼릭 링크를 따라 작업 폴더 밖이나 .git에 닿는 경로,
// 없는 파일, 디렉터리, 일반 파일이 아닌 것(심볼릭 링크 자체 포함).
func (w *Workspace) Delete(path string) error {
	if path == "" {
		return errors.New("경로가 비어 있음")
	}
	if filepath.IsAbs(path) {
		return errors.New("절대 경로는 지우지 않음")
	}
	clean := filepath.Clean(path)
	if !filepath.IsLocal(clean) {
		return errors.New("작업 폴더를 벗어나는 경로")
	}
	if underGit(clean) {
		return errors.New(".git 아래는 지우지 않음")
	}
	root, err := filepath.EvalSymlinks(w.Tree)
	if err != nil {
		return err
	}
	// 마지막 이름을 뺀 폴더까지만 링크를 따라가 실제 위치를 본다. 마지막 이름은 따라가지 않고 Lstat으로 본다.
	dir, err := filepath.EvalSymlinks(filepath.Join(root, filepath.Dir(clean)))
	if err != nil {
		return unresolvedReason(root, filepath.Dir(clean))
	}
	rel, err := filepath.Rel(root, dir)
	if err != nil || !filepath.IsLocal(rel) {
		return errOutsideLink
	}
	if underGit(rel) {
		return errors.New(".git 아래는 지우지 않음")
	}
	target := filepath.Join(dir, filepath.Base(clean))
	info, err := os.Lstat(target)
	switch {
	case errors.Is(err, fs.ErrNotExist):
		return errMissing
	case err != nil:
		return errUnreadable
	case info.IsDir():
		return errors.New("디렉터리는 지우지 않음")
	case !info.Mode().IsRegular():
		return errors.New("일반 파일이 아님")
	}
	if err := os.Remove(target); err != nil {
		return errors.New("지우지 못함")
	}
	return nil
}

var (
	errOutsideLink = errors.New("심볼릭 링크를 따라 작업 폴더 밖을 가리키는 경로")
	errLinkLoop    = errors.New("순환하는 심볼릭 링크를 지나는 경로")
	errLinkChain   = errors.New("심볼릭 링크가 너무 길게 이어지는 경로")
	errMissing     = errors.New("없는 파일")
	errUnreadable  = errors.New("경로를 읽을 수 없음")
)

// maxLinkHops는 사유를 고를 때 대상이 없는 링크를 따라가는 횟수의 상한이다.
const maxLinkHops = 40

// unresolvedReason은 폴더 경로 rel(root 기준)을 끝까지 따라갈 수 없을 때 그 사유를 고른다.
// 앞에서부터 한 단계씩 따라가, 없는 단계에 닿기 전에 작업 폴더 밖으로 나가면 "없는 파일"이 아니라 밖을 가리키는 경로로 본다.
// 대상이 없는 링크는 적힌 대상 경로로 판단한다. 예: out이 밖의 폴더일 때 out/none/x.go, 밖의 없는 폴더를 가리키는 링크 아래.
// 따라간 링크를 적어 두고, 같은 링크에 다시 닿으면 순환으로 보고 멈춘다. 링크 하나는 한 번만 따라가고 그 횟수도 maxLinkHops를 넘지 않는다.
func unresolvedReason(root, rel string) error {
	followed := map[string]bool{}
	cur := root // 링크를 다 따라간 실제 경로
	parts := strings.Split(filepath.ToSlash(rel), "/")
	for len(parts) > 0 {
		next := filepath.Join(cur, parts[0])
		parts = parts[1:]
		if resolved, err := filepath.EvalSymlinks(next); err == nil {
			if r, err := filepath.Rel(root, resolved); err != nil || !filepath.IsLocal(r) {
				return errOutsideLink
			}
			cur = resolved
			continue
		}
		info, err := os.Lstat(next)
		switch {
		case errors.Is(err, fs.ErrNotExist):
			return errMissing
		case err != nil:
			return errUnreadable
		case info.Mode()&fs.ModeSymlink == 0:
			return errUnreadable // 있는데 따라갈 수 없는 단계 (권한 등)
		case followed[next]:
			return errLinkLoop
		case len(followed) >= maxLinkHops:
			return errLinkChain
		}
		followed[next] = true
		target, err := os.Readlink(next)
		if err != nil {
			return errUnreadable
		}
		if !filepath.IsAbs(target) {
			target = filepath.Join(cur, target)
		}
		r, err := filepath.Rel(root, target)
		if err != nil || !filepath.IsLocal(r) {
			return errOutsideLink
		}
		// 링크 자리에 그 대상 경로를 넣고 작업 폴더 맨 위에서부터 다시 따라간다
		parts = append(strings.Split(filepath.ToSlash(r), "/"), parts...)
		cur = root
	}
	return errMissing
}

// underGit은 작업 폴더 기준 상대 경로에 .git 단계가 있는지 본다. 대소문자를 가리지 않는 파일 시스템이 있어 대소문자는 무시한다.
func underGit(rel string) bool {
	return slices.ContainsFunc(strings.Split(filepath.ToSlash(rel), "/"), func(part string) bool { return strings.EqualFold(part, ".git") })
}

// EmptyScratch는 리뷰어가 돌 폴더(Scratch)와 그 컨테이너의 HOME을 비우고 폴더 경로를 돌려준다. 리뷰 한 번마다 부른다.
// 앞 리뷰어나 지난 시도의 리뷰어가 남긴 파일, 설정, 기록을 다음 리뷰어가 보지 않게 한다.
func (w *Workspace) EmptyScratch() (string, error) {
	if err := errors.Join(RemoveAll(w.Scratch), RemoveAll(runner.HomeDir(w.Scratch))); err != nil {
		return "", err
	}
	return w.Scratch, os.MkdirAll(w.Scratch, 0o755)
}

// StagedText는 Collect가 스테이징한 변경의 diff이되, 이진 파일의 내용도 줄로 적는다. 비밀값 검사만 쓴다.
// git이 이진으로 보거나 속성(-diff)으로 가린 파일은 Collect의 diff에 내용이 나오지 않는다. Collect 뒤에 부른다.
func (w *Workspace) StagedText(ctx context.Context) (string, error) {
	return w.stagedDiff(ctx, "--text")
}

// stagedDiff는 갈림점 대비 스테이징된 변경의 diff다. 판정이 읽는 표기(이름 바꾸기, a/와 b/, 색)를 이 컴퓨터의 git 설정에 맡기지 않는다.
func (w *Workspace) stagedDiff(ctx context.Context, opts ...string) (string, error) {
	args := append([]string{"diff", "--cached", "--find-renames", "--src-prefix=a/", "--dst-prefix=b/",
		"--no-color", "--no-ext-diff", "--no-textconv"}, opts...)
	return gitx.Run(ctx, w.Clean, append(args, w.forkPoint)...)
}

// Kept는 Collect가 스테이징한 변경에서 지우지 않은(더하거나 고친) 파일이다. 이름을 바꾼 파일은 새 이름만 들어간다.
// Collect 뒤에 부른다.
func (w *Workspace) Kept(ctx context.Context) ([]string, error) {
	return w.stagedNames(ctx, "--no-renames", "--diff-filter=d")
}

// Counted는 Collect가 스테이징한 변경을 셀 때 쓰는 파일 이름이다. git이 이름 바꾸기로 알아본 것은 새 이름 하나로 들어간다.
// 보호 경로와 범위 검사는 원래 이름도 봐야 해서 Collect의 목록(--no-renames)을 쓴다. Collect 뒤에 부른다.
func (w *Workspace) Counted(ctx context.Context) ([]string, error) {
	return w.stagedNames(ctx, "--find-renames")
}

// stagedNames는 갈림점 대비 스테이징된 변경의 파일 이름이다. -z 없이는 ASCII가 아닌 경로가 따옴표로 바뀐다.
func (w *Workspace) stagedNames(ctx context.Context, opts ...string) ([]string, error) {
	args := append(append([]string{"diff", "--cached", "--name-only", "-z"}, opts...), w.forkPoint)
	out, err := gitx.Run(ctx, w.Clean, args...)
	if err != nil {
		return nil, err
	}
	return strings.FieldsFunc(out, func(r rune) bool { return r == 0 }), nil
}

// RemoveAll은 쓰기 권한이 없는 폴더가 섞인 트리도 지운다.
// `go mod download`처럼 준비 명령이 읽기 전용 폴더를 남기면 os.RemoveAll만으로는 지워지지 않는다.
func RemoveAll(root string) error {
	err := filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return os.Chmod(p, 0o755)
		}
		return nil
	})
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	return os.RemoveAll(root)
}

// ProtectedChanges는 바뀐 파일 중 보호 경로에 해당하는 것을 고른다. 규칙은 protects다.
// 규칙이 "/"로 끝나면 그 폴더 아래 전부와 그 이름 자체(폴더 자리에 놓은 심볼릭 링크나 파일)다.
func (w *Workspace) ProtectedChanges(files []string) []string {
	var hit []string
	for _, f := range files {
		if slices.ContainsFunc(w.Protected, func(rule string) bool { return protects(rule, f) }) {
			hit = append(hit, f)
		}
	}
	return hit
}

// OutsidePaths는 files 중 patterns의 어느 규칙에도 맞지 않는 것을 고른다. 규칙은 allows다.
// 일감이 정한 고쳐도 되는 경로를 검사할 때 쓴다.
func OutsidePaths(patterns, files []string) []string {
	var out []string
	for _, f := range files {
		if !slices.ContainsFunc(patterns, func(rule string) bool { return allows(rule, f) }) {
			out = append(out, f)
		}
	}
	return out
}

// InsidePaths는 files 중 patterns의 어느 규칙에든 맞는 것을 고른다. 규칙은 보호 경로와 같다.
func InsidePaths(patterns, files []string) []string {
	var out []string
	for _, f := range files {
		if slices.ContainsFunc(patterns, func(rule string) bool { return protects(rule, f) }) {
			out = append(out, f)
		}
	}
	return out
}

// protects는 경로 규칙 rule이 file에 맞는지다. 규칙은 gitignore의 모양을 따른다.
//   - 끝 말고도 "/"가 있거나 "/"로 끝나면 저장소 맨 위에서부터 맞춘다. 없으면 어느 폴더 아래에서든 맞춘다
//   - "**" 한 단계는 폴더 0개 이상이다 ("app/**", "app/**/*.go", "**/x"). 나머지 단계는 path.Match의 glob이다
//   - 규칙이 파일을 담은 폴더에 맞으면 그 아래 파일에도 맞는다 ("app"은 "app/z.go"에도 맞는다)
//
// 모양이 잘못된 규칙은 아무것도 맞히지 않는다. 대상 레포 설정의 규칙은 readConfig가 CheckPathRule로 미리 거른다.
func protects(rule, file string) bool {
	return matchRule(rule, file, true)
}

// allows는 일감이 정한 고쳐도 되는 경로 규칙 rule이 file을 허용하는지다. 허용하는 쪽이라 protects처럼 넓히지 않는다.
// "/"로 끝나는 규칙만 그 폴더 아래 전부를 허용하고, 나머지는 규칙이 경로 전체와 맞을 때만 허용한다.
// "internal/*"는 "internal/a.go"만, "internal"은 어느 폴더에 있든 이름이 internal인 파일만 허용한다.
// 여러 단계는 "**"를 적어 허용한다 ("internal/**").
func allows(rule, file string) bool {
	return matchRule(rule, file, strings.HasSuffix(rule, "/"))
}

// matchRule은 규칙이 file에 맞는지다. under면 file을 담은 폴더에 맞아도 맞는다.
func matchRule(rule, file string, under bool) bool {
	steps, err := ruleSteps(rule)
	if err != nil {
		return false
	}
	parts := strings.Split(file, "/")
	first := len(parts)
	if under {
		first = 1
	}
	for n := first; n <= len(parts); n++ {
		if matchSteps(steps, parts[:n]) {
			return true
		}
	}
	return false
}

// CheckPathRule은 경로 규칙이 protects가 읽을 수 있는 모양인지 본다.
func CheckPathRule(rule string) error {
	_, err := ruleSteps(rule)
	return err
}

// ruleSteps는 규칙을 "/"로 나눈 단계다. 어느 폴더 아래에서든 맞출 규칙은 앞에 "**"를 붙인다.
func ruleSteps(rule string) ([]string, error) {
	anchored := strings.Contains(rule, "/")
	steps := strings.Split(strings.TrimSuffix(rule, "/"), "/")
	for _, step := range steps {
		switch {
		case step == "" || step == "." || step == "..":
			return nil, errors.New("빈 단계나 . .. 단계가 있습니다 (맨 앞의 / 포함)")
		case step != "**" && strings.Contains(step, "**"):
			return nil, errors.New("**는 단계 하나 전체로만 씁니다 (app/**/*.go)")
		}
		if _, err := path.Match(step, ""); err != nil {
			return nil, err
		}
	}
	if !anchored {
		steps = append([]string{"**"}, steps...)
	}
	return steps, nil
}

// matchSteps는 규칙 단계가 경로 단계 전체에 맞는지다.
func matchSteps(steps, parts []string) bool {
	if len(steps) == 0 {
		return len(parts) == 0
	}
	if steps[0] == "**" {
		for i := 0; i <= len(parts); i++ {
			if matchSteps(steps[1:], parts[i:]) {
				return true
			}
		}
		return false
	}
	if len(parts) == 0 {
		return false
	}
	ok, _ := path.Match(steps[0], parts[0])
	return ok && matchSteps(steps[1:], parts[1:])
}

// runAll은 명령을 하나씩 돌리고 첫 실패에서 멈춘다. 실패하면 그 명령의 출력을, 모두 통과하면 전체 출력을 돌려준다.
func (w *Workspace) runAll(ctx context.Context, dir string, phase runner.Phase, commands []string) (ok bool, failed, output string, err error) {
	var all strings.Builder
	for _, command := range commands {
		out, exit, err := w.Runner.Run(ctx, dir, phase, []string{"sh", "-c", command}, "")
		if err != nil {
			return false, command, out, fmt.Errorf("명령 `%s` 실행: %w", command, err)
		}
		if exit != 0 {
			return false, command, out, nil
		}
		fmt.Fprintf(&all, "$ %s\n%s", command, out)
	}
	return true, "", all.String(), nil
}

// RunCheck는 점검 하나를 돌린다. 바깥 접속이 필요한 점검만 네트워크가 열린 단계로 돌린다.
func (w *Workspace) RunCheck(ctx context.Context, c Check) (ok bool, output string, err error) {
	phase := runner.PhaseVerify
	if c.Network {
		phase = runner.PhaseSetup
	}
	ok, _, output, err = w.runAll(ctx, w.Tree, phase, []string{c.Run})
	return ok, output, err
}

// RunSetup은 준비 명령(의존성 받기 등)을 돌린다. 이 단계에서만 네트워크가 열린다.
// 명령은 Tree가 아니라 base의 파일만 꺼낸 폴더에서 돈다. Tree가 작업 브랜치에서 만들어졌으면 그 안의 스크립트는
// 지난 실행의 에이전트가 고친 것일 수 있기 때문이다.
// 끝나면 준비 명령이 만든 것과 홈 폴더를 Tree 쪽으로 옮긴다. 준비 폴더는 에이전트가 손대지 못한 채 남고, 검증이 이것을 쓴다.
func (w *Workspace) RunSetup(ctx context.Context) (ok bool, failed, output string, err error) {
	return w.setupWith(ctx, nil)
}

// Refreshed는 RefreshSetup의 결과다. Ran이 거짓이면 준비 명령을 돌리지 않았고 나머지는 비어 있다.
type Refreshed struct {
	Ran, OK        bool
	Failed, Output string
	Diff           string   // 준비 명령이 선언 파일을 다시 쓴 것까지 넣은 올릴 내용
	Files          []string // 그 내용에서 base와 달라진 파일
}

// RefreshSetup은 올릴 내용이 의존성 선언 파일(대상 레포 설정의 refresh_setup_on)을 바꿨으면 준비 명령을 다시 돌린다.
// 준비 폴더는 base의 파일에 그 선언 파일들만 얹어 새로 만든다. 에이전트가 고친 다른 파일은 들어가지 않는다.
// 준비 명령이 선언 파일을 다시 썼으면(잠금 파일 등) 그것을 에이전트의 폴더로 가져와 올릴 내용에 넣는다.
// 네트워크가 닫힌 에이전트는 잠금 파일을 만들 수 없기 때문이다.
// Collect 뒤에 부른다. files는 base와 달라진 파일이다. 선언이 지난번 준비 때와 같으면 돌리지 않는다.
func (w *Workspace) RefreshSetup(ctx context.Context, files []string) (r Refreshed, err error) {
	declared, key, err := w.declared(ctx, files)
	if err != nil || key == w.setupKey {
		return Refreshed{}, err
	}
	r.Ran = true
	w.setupKey = "\x00" // 아래가 실패하면 준비 폴더가 어중간하다. 다음에 반드시 다시 만든다
	if err := errors.Join(RemoveAll(w.afterSetup), RemoveAll(runner.HomeDir(w.afterSetup))); err != nil {
		return r, err
	}
	if r.OK, r.Failed, r.Output, err = w.setupWith(ctx, declared); err != nil || !r.OK {
		return r, err
	}
	if err := w.takeRewritten(declared); err != nil {
		return r, err
	}
	if r.Diff, r.Files, _, err = w.Collect(ctx); err != nil {
		return r, err
	}
	_, w.setupKey, err = w.declared(ctx, r.Files)
	return r, err
}

// declared는 files 중 의존성 선언 파일과, 그 내용을 대표하는 값을 돌려준다. 선언 파일이 base와 같으면 값은 비어 있다.
func (w *Workspace) declared(ctx context.Context, files []string) (names []string, key string, err error) {
	for _, f := range files {
		if w.declares(f) {
			names = append(names, f)
		}
	}
	if len(names) == 0 {
		return nil, "", nil
	}
	// 이름은 에이전트가 정한다. --literal-pathspecs 없이는 `:!`, `:(…)`로 시작하는 이름을 git이 경로 표기로 읽는다
	staged, err := gitx.Run(ctx, w.Clean, append([]string{"--literal-pathspecs", "ls-files", "--stage", "-z", "--"}, names...)...)
	if err != nil {
		return nil, "", err
	}
	listed := map[string]bool{}
	for _, line := range strings.Split(staged, "\x00") {
		if strings.HasPrefix(line, "120000 ") {
			return nil, "", fmt.Errorf("의존성 선언 파일이 심볼릭 링크입니다: %s", line)
		}
		if _, name, ok := strings.Cut(line, "\t"); ok {
			listed[name] = true
		}
	}
	deleted, err := w.stagedNames(ctx, "--no-renames", "--diff-filter=D")
	if err != nil {
		return nil, "", err
	}
	for _, name := range names {
		// 링크인지 보지 못한 파일이 남으면 안 된다
		if !listed[name] && !slices.Contains(deleted, name) {
			return nil, "", fmt.Errorf("의존성 선언 파일 %s이 스테이징된 목록에 없습니다", name)
		}
	}
	return names, strings.Join(names, "\n") + "\n" + staged, nil // 지워진 파일은 staged에 없으므로 이름도 넣는다
}

func (w *Workspace) declares(file string) bool {
	return slices.ContainsFunc(w.refreshOn, func(rule string) bool { return protects(rule, file) })
}

// takeRewritten은 준비 명령이 다시 쓴 선언 파일을 준비 폴더에서 에이전트의 폴더로 가져온다.
// 보는 것은 base에 있던 선언 파일과 에이전트가 바꾼 선언 파일뿐이다. 받아 온 의존성 안에 있는 같은 이름의 파일은 보지 않는다.
// 준비 명령이 손대지 않은 파일은 가져오지 않는다. 재작업에서 base가 앞으로 갔으면 준비 폴더의 base 파일이
// 작업 브랜치의 것과 달라, 남이 base에서 바꾼 잠금 파일이 이 일감의 변경으로 들어왔다(2026-12-18 QA).
func (w *Workspace) takeRewritten(declared []string) error {
	names := w.declaredNames(declared)
	for _, name := range names {
		want, perm, err := readPlain(w.afterSetup, name)
		switch {
		case errors.Is(err, errNotPlain):
			continue // 준비 명령이 지웠거나 파일이 아닌 것으로 바꿨으면 에이전트의 것을 둔다
		case errors.Is(err, errFileLink):
			// base에 처음부터 링크인 파일은 setupInput에 없다. 있었으면 준비 명령이 링크로 바꾼 것이다
			if _, ok := w.setupInput[name]; ok {
				return fmt.Errorf("의존성 선언 파일 %s이 심볼릭 링크로 바뀌었습니다", name)
			}
			continue
		case err != nil:
			return err
		}
		if before, ok := w.setupInput[name]; ok && bytes.Equal(before, want) {
			continue
		}
		dst := filepath.Join(w.Tree, filepath.FromSlash(name))
		if have, err := os.ReadFile(dst); err == nil && bytes.Equal(have, want) {
			continue
		}
		if err := replaceFile(w.Tree, name, want, perm); err != nil {
			return err
		}
	}
	return nil
}

var (
	errNotPlain   = errors.New("없거나 일반 파일이 아님")
	errFileLink   = errors.New("심볼릭 링크")
	errFolderLink = errors.New("가는 길에 심볼릭 링크가 있습니다")
)

// readPlain은 root 아래 name의 일반 파일을 링크를 따라가지 않고 읽는다. root는 네트워크가 열린 준비 명령이 쓰던 폴더라서,
// 링크를 따라가면 폴더 밖의 파일이 에이전트의 폴더로 들어온다. 가는 길의 폴더가 링크면 errFolderLink, 파일이 링크면 errFileLink,
// 없거나 일반 파일이 아니면 errNotPlain이다.
func readPlain(root, name string) (content []byte, perm fs.FileMode, err error) {
	at := root
	parts := strings.Split(name, "/")
	for _, part := range parts[:len(parts)-1] {
		at = filepath.Join(at, part)
		info, err := os.Lstat(at)
		switch {
		case errors.Is(err, fs.ErrNotExist):
			return nil, 0, errNotPlain
		case err != nil:
			return nil, 0, err
		case info.Mode()&fs.ModeSymlink != 0:
			return nil, 0, fmt.Errorf("의존성 선언 파일 %s의 %w", name, errFolderLink)
		case !info.IsDir():
			return nil, 0, errNotPlain
		}
	}
	at = filepath.Join(at, parts[len(parts)-1])
	// O_NONBLOCK은 이름이 FIFO로 바뀌었을 때 열다가 멈추지 않게 한다
	f, err := os.OpenFile(at, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		info, lerr := os.Lstat(at)
		switch {
		case errors.Is(err, syscall.ELOOP):
			return nil, 0, errFileLink
		case errors.Is(err, fs.ErrNotExist) || (lerr == nil && !info.Mode().IsRegular()):
			return nil, 0, errNotPlain
		}
		return nil, 0, err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil {
		return nil, 0, err
	}
	if !info.Mode().IsRegular() {
		return nil, 0, errNotPlain
	}
	content, err = io.ReadAll(f)
	return content, info.Mode().Perm(), err
}

// declaredNames는 declared에 base가 관리하는 선언 파일을 더한 이름들이다.
func (w *Workspace) declaredNames(declared []string) []string {
	names := slices.Clone(declared)
	for name := range w.tracked {
		if w.declares(name) && !slices.Contains(names, name) {
			names = append(names, name)
		}
	}
	return names
}

// replaceFile은 root 아래 name 자리에 새 파일을 쓴다. root는 에이전트가 쓰던 폴더라서, 가는 길에 심볼릭 링크가 있으면 쓰지 않고
// 그 자리에 링크가 있으면 링크를 지우고 쓴다.
func replaceFile(root, name string, content []byte, perm fs.FileMode) error {
	dir := root
	parts := strings.Split(name, "/")
	for _, part := range parts[:len(parts)-1] {
		dir = filepath.Join(dir, part)
		if info, err := os.Lstat(dir); err != nil || !info.IsDir() {
			return fmt.Errorf("의존성 선언 파일 %s의 폴더가 폴더가 아닙니다", name)
		}
	}
	target := filepath.Join(dir, parts[len(parts)-1])
	if err := os.Remove(target); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	return os.WriteFile(target, content, perm)
}

// setupWith는 준비 폴더를 base의 파일에 overlay(올릴 내용의 파일)만 얹어 만들고 준비 명령을 돌린다.
func (w *Workspace) setupWith(ctx context.Context, overlay []string) (ok bool, failed, output string, err error) {
	if err := w.exportBase(ctx, w.afterSetup); err != nil {
		return false, "", "", err
	}
	if err := w.overlayStaged(ctx, w.afterSetup, overlay, true); err != nil {
		return false, "", "", err
	}
	w.setupInput = map[string][]byte{}
	for _, name := range w.declaredNames(overlay) {
		b, _, err := readPlain(w.afterSetup, name)
		switch {
		case err == nil:
			w.setupInput[name] = b
		case errors.Is(err, errFolderLink):
			return false, "", "", err
		}
		// 그 밖에 읽을 수 없는 선언 파일은 견줄 것이 없다. 준비 명령이 쓴 것이면 가져온다
	}
	if ok, failed, output, err = w.runAll(ctx, w.afterSetup, runner.PhaseSetup, w.Setup); err != nil || !ok {
		return ok, failed, output, err
	}
	// 지난 준비가 옮긴 것을 지워야 다시 받은 의존성이 에이전트의 폴더에 들어간다. 그대로 두면 아래 복사가 덮어쓰지 않는다
	if err := w.dropSetupMade(); err != nil {
		return false, "", "", err
	}
	if w.setupMade, err = w.listSetupMade(); err != nil {
		return false, "", "", err
	}
	if err := copyTree(w.afterSetup, w.Tree, w.fromSetup()); err != nil {
		return false, "", "", err
	}
	return true, "", output, copyIfExists(runner.HomeDir(w.afterSetup), runner.HomeDir(w.Tree))
}

// exportBase는 base 커밋의 파일을 dir에 꺼낸다. 인덱스를 따로 써서 Clean에 스테이징된 내용은 건드리지 않는다.
func (w *Workspace) exportBase(ctx context.Context, dir string) (err error) {
	index := w.Clean + ".index"
	defer func() { err = errors.Join(err, os.RemoveAll(index)) }()
	if _, err := gitx.RunIndex(ctx, w.Clean, index, "read-tree", "origin/"+w.Base); err != nil {
		return err
	}
	if _, err := gitx.RunIndex(ctx, w.Clean, index, "checkout-index", "--all", "--prefix="+dir+string(filepath.Separator)); err != nil {
		return err
	}
	return os.MkdirAll(dir, 0o755) // base에 파일이 하나도 없을 때
}

// SpecTree는 base의 파일만 꺼낸 새 폴더를 만든다. 명세 검사 세션이 여기서 돈다.
// 구현 에이전트의 Tree와 다른 폴더라 그 세션이 파일을 고쳐도 구현에 들어가지 않는다. 다 쓰면 부른 쪽이 지운다.
func (w *Workspace) SpecTree(ctx context.Context) (string, error) {
	dir := filepath.Join(filepath.Dir(w.Clean), "spec")
	if err := RemoveAll(dir); err != nil {
		return "", err
	}
	return dir, w.exportBase(ctx, dir)
}

// SetupStale은 올릴 내용의 의존성 선언 파일이 마지막으로 준비 명령을 돌린 때와 다른지다. Collect 뒤에 부른다.
func (w *Workspace) SetupStale(ctx context.Context, files []string) (bool, error) {
	_, key, err := w.declared(ctx, files)
	return key != w.setupKey, err
}

// listSetupMade는 준비 폴더에서 에이전트의 폴더로 옮길 파일과 링크의 상대 경로다. base가 관리하는 파일과 .git은 뺀다.
func (w *Workspace) listSetupMade() ([]string, error) {
	var made []string
	opt := w.fromSetup()
	err := filepath.WalkDir(w.afterSetup, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(w.afterSetup, p)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		if strings.EqualFold(d.Name(), ".git") || opt.skip(rel) {
			if d.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if !d.IsDir() {
			made = append(made, rel)
		}
		return nil
	})
	return made, err
}

// dropSetupMade는 지난 준비가 에이전트의 폴더로 옮긴 파일을 지운다. 에이전트가 가는 길을 심볼릭 링크나 파일로 바꿔 둔 경로는
// 폴더 밖을 지울 수 있으므로 건너뛴다. 이미 없거나 폴더로 바뀐 것도 건너뛴다.
func (w *Workspace) dropSetupMade() error {
	for _, rel := range w.setupMade {
		dir, parts := w.Tree, strings.Split(rel, "/")
		safe := true
		for _, part := range parts[:len(parts)-1] {
			dir = filepath.Join(dir, part)
			if info, err := os.Lstat(dir); err != nil || !info.IsDir() {
				safe = false
				break
			}
		}
		if !safe {
			continue
		}
		target := filepath.Join(dir, parts[len(parts)-1])
		if info, err := os.Lstat(target); err != nil || info.IsDir() {
			continue
		}
		if err := os.Remove(target); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return nil
}

// fromSetup은 준비 폴더에서 준비 명령이 만든 것만 옮기는 방법이다. base의 파일은 옮기지 않고, 받는 쪽에 이미 있는 것은 덮어쓰지 않는다.
// 그래서 작업 브랜치가 고치거나 지운 base의 파일이 준비 폴더의 것으로 되돌아가지 않는다.
func (w *Workspace) fromSetup() copyOptions {
	return copyOptions{skipGit: true, keepExisting: true, skip: func(rel string) bool { return w.tracked[rel] }}
}

func copyIfExists(src, dst string) error {
	if _, err := os.Stat(src); errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	return copyTree(src, dst, copyOptions{})
}

// RunVerify는 검증 명령을 하나씩 돌리고 첫 실패에서 멈춘다. 통과 여부는 이 프로그램이 받은 종료 코드로만 정한다.
// Collect 뒤에 부른다. 검증 폴더는 올릴 내용(Clean에 스테이징된 것)에 준비 명령이 만든 것을 더해 만든다.
// 에이전트가 .gitignore에 걸리는 파일이나 홈 폴더의 도구 설정을 바꿔도 여기에는 들어오지 않는다.
func (w *Workspace) RunVerify(ctx context.Context) (ok bool, failed, output string, err error) {
	// Clean의 작업 폴더에는 .gitignore에 걸려 올라가지 않는 파일도 있다. 스테이징된 것만 꺼낸다.
	return w.verifyWith(ctx, func(prefix string) error {
		_, err := gitx.Run(ctx, w.Clean, "checkout-index", "--all", prefix)
		return err
	})
}

// RunVerifyOnBase는 base의 코드에 올릴 내용의 파일 몇 개(바뀐 테스트)만 얹어 검증 명령을 돌린다.
// 결함을 고치는 일감에서, 새 테스트가 고치기 전의 코드에서 실패하는지 보는 데 쓴다. Collect 뒤에 부른다.
func (w *Workspace) RunVerifyOnBase(ctx context.Context, overlay []string) (ok bool, failed, output string, err error) {
	return w.verifyWith(ctx, func(string) error {
		if err := w.exportBase(ctx, w.verifyDir); err != nil {
			return err
		}
		return w.overlayStaged(ctx, w.verifyDir, overlay, false) // 지워진 테스트는 base의 것을 그대로 둔다
	})
}

// overlayStaged는 base의 파일을 꺼내 둔 dir에 올릴 내용의 파일 몇 개를 덮어쓴다.
// 올릴 내용에서 지워진 파일은 removeDeleted일 때 dir에서도 지운다.
func (w *Workspace) overlayStaged(ctx context.Context, dir string, files []string, removeDeleted bool) error {
	var present []string
	for _, f := range files {
		if _, err := os.Lstat(filepath.Join(w.Clean, filepath.FromSlash(f))); err == nil {
			present = append(present, f)
		} else if removeDeleted {
			if err := os.Remove(filepath.Join(dir, filepath.FromSlash(f))); err != nil && !errors.Is(err, fs.ErrNotExist) {
				return err
			}
		}
	}
	if len(present) == 0 {
		return nil
	}
	args := append([]string{"--literal-pathspecs", "checkout-index", "--force", "--prefix=" + dir + string(filepath.Separator), "--"}, present...)
	_, err := gitx.Run(ctx, w.Clean, args...)
	return err
}

// verifyWith는 새 검증 폴더를 만들어 fill로 소스를 채우고, 준비 명령이 만든 것을 더한 뒤 검증 명령을 돌린다.
// fill은 git checkout-index에 줄 --prefix 인자를 받는다.
func (w *Workspace) verifyWith(ctx context.Context, fill func(prefix string) error) (ok bool, failed, output string, err error) {
	home := runner.HomeDir(w.verifyDir)
	if err := errors.Join(RemoveAll(w.verifyDir), RemoveAll(home)); err != nil {
		return false, "", "", err
	}
	if err := fill("--prefix=" + w.verifyDir + string(filepath.Separator)); err != nil {
		return false, "", "", err
	}
	if err := os.MkdirAll(w.verifyDir, 0o755); err != nil { // 스테이징된 파일이 하나도 없을 때
		return false, "", "", err
	}
	if err := copyTree(w.afterSetup, w.verifyDir, w.fromSetup()); err != nil {
		return false, "", "", err
	}
	if err := copyIfExists(runner.HomeDir(w.afterSetup), home); err != nil {
		return false, "", "", err
	}
	return w.runAll(ctx, w.verifyDir, runner.PhaseVerify, w.Verify)
}

// CommitAndPush는 스테이징된 변경을 커밋해 원격에 작업 브랜치로 올리고 그 커밋의 SHA를 돌려준다.
func (w *Workspace) CommitAndPush(ctx context.Context, message string) (string, error) {
	if _, err := gitx.Run(ctx, w.Clean, "commit", "--quiet", "-m", message); err != nil {
		return "", err
	}
	sha, err := gitx.Run(ctx, w.Clean, "rev-parse", "HEAD")
	if err != nil {
		return "", err
	}
	if _, err := gitx.Run(ctx, w.Clean, "push", "--quiet", "origin", w.Branch); err != nil {
		return "", err
	}
	return sha, nil
}
