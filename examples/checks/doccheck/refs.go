package main

import (
	"errors"
	"go/ast"
	"go/parser"
	"go/token"
	"go/types"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"strings"
)

var (
	funcRef   = regexp.MustCompile(`^(?:([A-Za-z_]\w*)\.)?([A-Za-z_]\w*)\(\)$`)
	otherFunc = regexp.MustCompile(`\b(?:fn|def|function)\s+([A-Za-z_]\w*)`)
	lineRef   = regexp.MustCompile(`(:\d+)+$`)
)

// symbols는 저장소의 함수와 메서드 이름, 그리고 점 앞에 올 수 있는 패키지와 타입 이름이다.
type symbols struct {
	funcs, owners map[string]bool
}

func (c *checker) symbols() (symbols, error) {
	s := symbols{map[string]bool{}, map[string]bool{}}
	files, err := c.tracked()
	if err != nil {
		return s, err
	}
	for _, name := range files {
		ext := path.Ext(name)
		if ext != ".go" && ext != ".rs" && ext != ".py" && ext != ".js" && ext != ".ts" {
			continue
		}
		full := filepath.Join(c.root, filepath.FromSlash(name))
		if info, err := os.Lstat(full); err != nil {
			return s, err
		} else if !info.Mode().IsRegular() {
			continue
		}
		raw, err := os.ReadFile(full)
		if err != nil {
			return s, err
		}
		if ext != ".go" {
			for _, m := range otherFunc.FindAllStringSubmatch(string(raw), -1) {
				s.funcs[m[1]] = true
			}
			continue
		}
		// 문법이 틀린 파일(fixture 등)은 읽은 데까지만 쓴다. 빠진 이름은 경고로 드러난다.
		file, _ := parser.ParseFile(token.NewFileSet(), full, raw, parser.SkipObjectResolution)
		if file == nil || file.Name == nil {
			continue
		}
		s.owners[file.Name.Name] = true
		ast.Inspect(file, func(n ast.Node) bool {
			switch n := n.(type) {
			case *ast.FuncDecl:
				s.funcs[n.Name.Name] = true
			case *ast.TypeSpec:
				s.owners[n.Name.Name] = true
			case *ast.InterfaceType:
				for _, m := range n.Methods.List {
					for _, id := range m.Names {
						s.funcs[id.Name] = true
					}
				}
			}
			return true
		})
	}
	return s, nil
}

// refs는 문서의 인라인 코드가 가리키는 함수, 경로, 실행 대상이 지금 트리에 있는지 본다. 없어도 경고일 뿐이다.
func (c *checker) refs() error {
	docs, err := c.documents()
	if err != nil {
		return err
	}
	known, err := c.symbols()
	if err != nil {
		return err
	}
	checked, warned := 0, 0
	for _, d := range docs {
		for _, l := range d.lines {
			_, spans := splitSpans(l.text)
			for _, span := range spans {
				reason, ok, err := c.checkRef(known, d.name, span)
				if err != nil {
					return err
				}
				if !ok {
					continue
				}
				checked++
				if reason != "" {
					c.printf("경고\t%s:%d\t`%s`\t%s", d.name, l.no, span, reason)
					warned++
				}
			}
		}
	}
	c.printf("참조 %d개, 경고 %d개", checked, warned)
	return nil
}

// checkRef는 인라인 코드 하나를 본다. ok가 거짓이면 보는 모양이 아니고, reason이 있으면 대상이 없다.
func (c *checker) checkRef(known symbols, doc, span string) (reason string, ok bool, err error) {
	if m := funcRef.FindStringSubmatch(span); m != nil {
		qualifier, name := m[1], m[2]
		if qualifier == "" && types.Universe.Lookup(name) != nil || qualifier != "" && !known.owners[qualifier] || c.ignored(span) {
			return "", false, nil
		}
		if !known.funcs[name] {
			return "함수 없음", true, nil
		}
		return "", true, nil
	}
	fields := strings.Fields(span)
	switch {
	case len(fields) >= 3 && fields[0] == "go" && fields[1] == "run":
		for _, f := range fields[2:] {
			if strings.HasPrefix(f, "./") {
				return c.checkPath(doc, f, false, "실행 대상 없음")
			}
		}
		return "", false, nil
	case len(fields) >= 2 && fields[0] == "sh":
		if strings.HasPrefix(fields[1], "-") {
			return "", false, nil
		}
		return c.checkPath(doc, fields[1], false, "실행 대상 없음")
	case len(fields) == 1 && strings.Contains(span, "/") && !strings.ContainsAny(span, "()") && !scheme.MatchString(span):
		return c.checkPath(doc, span, true, "파일 없음")
	}
	return "", false, nil
}

// checkPath는 저장소 맨 위나 문서가 있는 폴더 기준으로 경로를 찾는다.
// topOnly면 첫 폴더가 저장소 맨 위에 있는 경로만 본다. 그 밖의 "/"가 든 글은 경로가 아닐 때가 많다.
func (c *checker) checkPath(doc, ref string, topOnly bool, missing string) (string, bool, error) {
	// 자리표시와 묶음 표기("...")는 파일 하나를 가리키지 않는다
	if strings.ContainsAny(ref, "<*…") || strings.Contains(ref, "...") {
		return "", false, nil
	}
	target := path.Clean(lineRef.ReplaceAllString(ref, ""))
	if topOnly {
		first, _, nested := strings.Cut(target, "/")
		if !nested && !strings.HasSuffix(ref, "/") {
			return "", false, nil
		}
		if info, err := c.stat(first); errors.Is(err, fs.ErrNotExist) || err == nil && !info.IsDir() {
			return "", false, nil
		} else if err != nil {
			return "", false, err
		}
	}
	if c.ignored(ref, target) {
		return "", false, nil
	}
	for _, candidate := range []string{target, path.Join(path.Dir(doc), target)} {
		switch _, err := c.stat(candidate); {
		case err == nil:
			return "", true, nil
		case !errors.Is(err, fs.ErrNotExist):
			return "", false, err
		}
	}
	return missing, true, nil
}
