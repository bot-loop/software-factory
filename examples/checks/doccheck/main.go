// doccheck는 저장소의 지시 파일과 문서를 현재 트리에 견주는 점검이다. .factory.yaml의 checks에 넣으면 scout가 돌린다.
//
//	go run ./examples/checks/doccheck links|refs|commands|skills [-external] [-ignore 규칙]... [-root 폴더]
//
// 종료 코드는 0 통과(경고 포함), 1 찾은 문제 있음, 2 쓰는 법이나 읽기 오류다.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	"software-factory/internal/gitx"
	"software-factory/internal/workspace"
)

const usage = "쓰는 법: doccheck links|refs|commands|skills [-external] [-ignore 규칙]... [-root 폴더]"

func main() {
	os.Exit(run(os.Args[1:], os.Stdout, os.Stderr))
}

// errFound는 점검이 문제를 찾았을 때다. 내용은 이미 출력했다.
var errFound = errors.New("문제를 찾음")

type checker struct {
	root     string
	ignore   []string
	external bool
	out      io.Writer
}

type ruleList []string

func (r *ruleList) String() string { return strings.Join(*r, ",") }

func (r *ruleList) Set(v string) error {
	if err := workspace.CheckPathRule(v); err != nil {
		return err
	}
	*r = append(*r, v)
	return nil
}

func run(args []string, stdout, stderr io.Writer) int {
	if len(args) == 0 {
		_, _ = fmt.Fprintln(stderr, usage)
		return 2
	}
	commands := map[string]func(*checker) error{
		"links": (*checker).links, "refs": (*checker).refs, "commands": (*checker).commands, "skills": (*checker).skills,
	}
	check, ok := commands[args[0]]
	c := &checker{out: stdout}
	var ignore ruleList
	fs := flag.NewFlagSet("doccheck", flag.ContinueOnError)
	fs.SetOutput(stderr)
	fs.StringVar(&c.root, "root", ".", "볼 저장소")
	fs.BoolVar(&c.external, "external", false, "links에서 http, https 주소를 봄")
	fs.Var(&ignore, "ignore", "참조나 링크의 대상에 맞추는 경로 규칙")
	if err := fs.Parse(args[1:]); err != nil || !ok || fs.NArg() != 0 {
		_, _ = fmt.Fprintln(stderr, usage)
		return 2
	}
	c.ignore = ignore
	switch err := check(c); {
	case err == nil:
		return 0
	case errors.Is(err, errFound):
		return 1
	default:
		_, _ = fmt.Fprintln(stderr, "doccheck:", err)
		return 2
	}
}

func (c *checker) printf(format string, args ...any) {
	_, _ = fmt.Fprintf(c.out, format+"\n", args...)
}

// ignored는 대상의 적힌 모양이나 저장소 기준 경로가 -ignore 규칙에 맞는지다.
func (c *checker) ignored(targets ...string) bool {
	return len(workspace.InsidePaths(c.ignore, targets)) > 0
}

// tracked는 git이 관리하는 파일이다.
func (c *checker) tracked() ([]string, error) {
	out, err := gitx.Run(context.Background(), c.root, "ls-files", "-z")
	if err != nil {
		return nil, err
	}
	return strings.FieldsFunc(out, func(r rune) bool { return r == 0 }), nil
}

// documents는 점검이 보는 문서다. 설계 문서는 아직 없는 이름을 적고 testdata는 fixture라 보지 않는다.
func (c *checker) documents() ([]document, error) {
	files, err := c.tracked()
	if err != nil {
		return nil, err
	}
	var docs []document
	for _, name := range files {
		if !isDocument(name) {
			continue
		}
		raw, err := os.ReadFile(filepath.Join(c.root, filepath.FromSlash(name)))
		if err != nil {
			return nil, err
		}
		docs = append(docs, parseDocument(name, string(raw)))
	}
	if len(docs) == 0 {
		return nil, errors.New("볼 문서가 없습니다 (AGENTS.md, CLAUDE.md, README.md, SPEC.md, docs/*.md)")
	}
	return docs, nil
}

func isDocument(name string) bool {
	if slices.Contains(strings.Split(path.Dir(name), "/"), "testdata") || strings.HasPrefix(name, "docs/design/") {
		return false
	}
	switch path.Base(name) {
	case "AGENTS.md", "CLAUDE.md", "README.md", "SPEC.md":
		return true
	}
	ok, _ := path.Match("docs/*.md", name)
	return ok
}

type document struct {
	name   string // 저장소 기준 경로
	lines  []line // 코드 블록 밖의 줄
	blocks []block
}

type line struct {
	no   int
	text string
}

// block은 울타리 코드 블록이다.
type block struct {
	no     int // 여는 울타리의 줄 번호
	lang   string
	body   string
	marked bool // 바로 앞 줄이 runMarker
}

const runMarker = "<!-- doccheck:run -->"

var fence = regexp.MustCompile("^[ \t]*(`{3,}|~{3,})[ \t]*([^`]*)$")

func parseDocument(name, text string) document {
	d := document{name: name}
	lines := strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n")
	for i := 0; i < len(lines); i++ {
		open := fence.FindStringSubmatch(lines[i])
		if open == nil {
			d.lines = append(d.lines, line{i + 1, lines[i]})
			continue
		}
		b := block{no: i + 1, marked: i > 0 && strings.TrimSpace(lines[i-1]) == runMarker}
		if info := strings.Fields(open[2]); len(info) > 0 {
			b.lang = info[0]
		}
		indent := len(lines[i]) - len(strings.TrimLeft(lines[i], " \t"))
		var body strings.Builder
		for i++; i < len(lines); i++ {
			if closing := strings.TrimSpace(lines[i]); strings.HasPrefix(closing, open[1]) && strings.Trim(closing, open[1][:1]) == "" {
				break
			}
			l := lines[i]
			for n := 0; n < indent && len(l) > 0 && (l[0] == ' ' || l[0] == '\t'); n++ {
				l = l[1:]
			}
			body.WriteString(l + "\n")
		}
		b.body = body.String()
		d.blocks = append(d.blocks, b)
	}
	return d
}

// splitSpans는 줄을 인라인 코드와 그 밖의 글로 나눈다. 밖의 글에서 인라인 코드 자리는 빈칸 하나다.
func splitSpans(s string) (outside string, spans []string) {
	var out strings.Builder
	for {
		i := strings.IndexByte(s, '`')
		if i < 0 {
			break
		}
		n := len(s[i:]) - len(strings.TrimLeft(s[i:], "`"))
		rest := s[i+n:]
		end := closingRun(rest, n)
		if end < 0 {
			out.WriteString(s[:i+n])
			s = rest
			continue
		}
		out.WriteString(s[:i] + " ")
		spans = append(spans, strings.TrimSpace(rest[:end]))
		s = rest[end+n:]
	}
	out.WriteString(s)
	return out.String(), spans
}

// closingRun은 s에서 길이가 정확히 n인 백틱 묶음의 위치다.
func closingRun(s string, n int) int {
	for i := 0; i < len(s); {
		if s[i] != '`' {
			i++
			continue
		}
		j := i
		for j < len(s) && s[j] == '`' {
			j++
		}
		if j-i == n {
			return i
		}
		i = j
	}
	return -1
}
