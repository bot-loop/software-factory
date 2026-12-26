package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	"software-factory/internal/gitx"
	"software-factory/internal/workspace"
)

// suggestion은 레포 맨 위의 파일을 보고 짐작한 준비·검증 명령이다.
type suggestion struct {
	Stack  string
	Setup  []string
	Verify []string
}

// suggest는 빌드 도구의 표시 파일로 준비·검증 명령을 짐작한다. scripts는 package.json의 scripts에 있는 이름이다.
// 아는 것이 없으면 Stack이 빈 값이다.
func suggest(files, scripts []string) suggestion {
	has := func(name string) bool { return slices.Contains(files, name) }
	switch {
	case has("go.mod"):
		return suggestion{"Go", []string{"go mod download"}, []string{`test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"`, "go vet ./...", "go test ./..."}}
	case has("Cargo.toml"):
		return suggestion{"Rust", []string{"cargo fetch"}, []string{"cargo fmt --check", "cargo test --offline"}}
	case has("gradlew"):
		return suggestion{"Gradle", []string{"./gradlew --no-daemon testClasses"}, []string{"./gradlew --no-daemon --offline test"}}
	case has("pom.xml"):
		return suggestion{"Maven", []string{"mvn -q dependency:go-offline"}, []string{"mvn -q -o test"}}
	case has("package.json"):
		pm, install := "npm", "npm ci"
		switch {
		case has("pnpm-lock.yaml"):
			pm, install = "pnpm", "pnpm install --frozen-lockfile"
		case has("yarn.lock"):
			pm, install = "yarn", "yarn install --frozen-lockfile"
		}
		s := suggestion{Stack: "Node (" + pm + ")", Setup: []string{install}}
		for _, name := range []string{"lint", "typecheck", "test", "build"} {
			if slices.Contains(scripts, name) {
				s.Verify = append(s.Verify, pm+" run "+name)
			}
		}
		return s
	case has("pyproject.toml") || has("requirements.txt") || has("setup.py"):
		return suggestion{Stack: "Python", Verify: []string{"python3 -m unittest discover -q"}}
	default:
		return suggestion{}
	}
}

var githubRepo = regexp.MustCompile(`^(?:https://github\.com/|git@github\.com:)([^/]+)/([^/]+?)(?:\.git)?/?$`)

// projectConfig는 프로젝트 설정 파일의 초안이다. 일감 창구는 주소가 GitHub면 그 레포의 이슈, 아니면 로컬 폴더다.
func projectConfig(repoURL, base string) string {
	tracker := "tracker: {kind: localmd}        # tasks/ 폴더의 md 파일이 일감\npublisher: {kind: local}        # 검토 요청은 changes/ 폴더에 기록"
	if m := githubRepo.FindStringSubmatch(repoURL); m != nil {
		tracker = fmt.Sprintf("tracker:\n  kind: github\n  owner: %q\n  repo: %q\n  ready_label: ready\n"+
			"  allowed_authors: []           # 꼭 채운다: 일감을 맡기고 수정 요청을 낼 수 있는 GitHub 계정\n"+
			"publisher: {kind: github}       # 환경변수 %s 필요", m[1], m[2], tokenEnv)
	}
	return fmt.Sprintf(`repo: {url: %q, base: %q}
%s
notifier: {kind: log}
sandbox:
  kind: docker
  image: factory-agent            # images/agent로 만든다. 빌드 도구가 든 이미지로 바꾼다
  agent_allow: [api.anthropic.com]
  proxy_image: factory-proxy      # images/proxy로 만든다
  agent_env: [ANTHROPIC_API_KEY]
  memory: 4g
  cpus: "2"
agent: {command: [claude, -p, --permission-mode, acceptEdits]}
reviewer: {command: [claude, -p]}
limits: {max_attempts: 3, max_minutes: 30, max_tasks_per_poll: 1}
`, repoURL, base, tracker)
}

// targetConfig는 대상 레포에 둘 설정 파일의 초안이다.
func (s suggestion) targetConfig() string {
	var b strings.Builder
	b.WriteString("# factory init이 만든 초안이다. 명령을 이 레포에서 직접 돌려 보고 고친 뒤 기본 브랜치에 " + workspace.ConfigPath + "로 둔다.\n")
	list := func(key string, commands []string) {
		if len(commands) == 0 {
			return
		}
		b.WriteString(key + ":\n")
		for _, c := range commands {
			raw, _ := json.Marshal(c) // 문자열은 언제나 JSON으로 적히고, JSON 문자열은 YAML 문자열이다
			fmt.Fprintf(&b, "  - %s\n", raw)
		}
	}
	list("setup", s.Setup)
	if len(s.Verify) == 0 {
		b.WriteString("verify: []   # 꼭 채운다: 통과해야 올려도 되는 명령 (테스트, 린트)\n")
	}
	list("verify", s.Verify)
	return b.String()
}

// credentialsInAddress는 비밀번호가 든 주소를 거절하는 글이다. 주소를 싣지 않는다.
const credentialsInAddress = "레포 주소에 비밀번호나 토큰이 들어 있어 설정 파일을 만들지 않습니다. 주소에서 사용자 정보를 빼고 git 자격 증명 도우미(credential.helper)로 로그인하거나 SSH 주소(git@호스트:경로)를 쓰세요"

// initProject는 레포를 살펴보고 프로젝트 폴더에 설정 초안을 만든다. 대상 레포에는 아무것도 쓰지 않는다.
func initProject(ctx context.Context, args []string) (err error) {
	if len(args) < 1 || len(args) > 2 {
		return errors.New("init에는 레포 주소와 (선택) 만들 폴더가 필요합니다")
	}
	repoURL := args[0]
	if len(gitx.Credentials(repoURL)) > 0 {
		return errors.New(credentialsInAddress)
	}
	name := strings.TrimSuffix(path.Base(strings.TrimRight(filepath.ToSlash(repoURL), "/")), ".git")
	dir := name
	if len(args) == 2 {
		dir = args[1]
	} else if name == "" || name == "." || name == ".." {
		return fmt.Errorf("레포 주소 %q에서 폴더 이름을 정할 수 없습니다. 만들 폴더를 함께 주세요", repoURL)
	}
	cfgPath := filepath.Join(dir, "factory.yaml")
	if _, err := os.Stat(cfgPath); !errors.Is(err, fs.ErrNotExist) {
		return fmt.Errorf("%s이 이미 있습니다", cfgPath)
	}
	if abs, absErr := filepath.Abs(repoURL); absErr == nil {
		if _, statErr := os.Stat(repoURL); statErr == nil {
			repoURL = abs // 로컬 경로는 설정 파일 위치와 상관없게 절대 경로로 적는다
		}
	}

	tmp, err := os.MkdirTemp("", "factory-init-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(tmp)) }()
	peek, err := workspace.Look(ctx, repoURL, "", filepath.Join(tmp, "repo"))
	if err != nil {
		return err
	}
	files, err := peek.RootFiles(ctx)
	if err != nil {
		return err
	}
	var scripts []string
	if slices.Contains(files, "package.json") {
		raw, err := peek.File(ctx, "package.json")
		if err != nil {
			return err
		}
		var pkg struct {
			Scripts map[string]string `json:"scripts"`
		}
		if err := json.Unmarshal([]byte(raw), &pkg); err != nil {
			return fmt.Errorf("package.json: %w", err)
		}
		for script := range pkg.Scripts {
			scripts = append(scripts, script)
		}
	}

	if err := os.MkdirAll(filepath.Join(dir, "tasks"), 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(cfgPath, []byte(projectConfig(repoURL, peek.Branch)), 0o644); err != nil {
		return err
	}
	fmt.Printf("만듦\t%s\n", cfgPath)

	if slices.Contains(files, workspace.ConfigPath) {
		if err := peek.CheckConfig(ctx); err != nil {
			return fmt.Errorf("대상 레포에 %s이 있지만 올바르지 않습니다: %w", workspace.ConfigPath, err)
		}
		fmt.Printf("대상 레포의 %s 브랜치에 %s이 이미 있습니다\n", peek.Branch, workspace.ConfigPath)
	} else {
		s := suggest(files, scripts)
		draft := filepath.Join(dir, "target"+workspace.ConfigPath)
		if err := os.WriteFile(draft, []byte(s.targetConfig()), 0o644); err != nil {
			return err
		}
		stack := s.Stack
		if stack == "" {
			stack = "알아보지 못함"
		}
		fmt.Printf("만듦\t%s\t(빌드 도구: %s)\n", draft, stack)
		fmt.Printf("이 초안을 고쳐 대상 레포의 %s 브랜치에 %s로 올려야 일감을 돌릴 수 있습니다\n", peek.Branch, workspace.ConfigPath)
	}
	fmt.Printf("다음: %s을 고친 뒤 `factory -c %s doctor`\n", cfgPath, cfgPath)
	return nil
}
