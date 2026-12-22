package main

import (
	"context"
	"errors"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode"
)

type link struct {
	doc    string
	no     int
	target string
}

var (
	refDefinition = regexp.MustCompile(`^ {0,3}\[[^\]]+\]:[ \t]+(<[^>]*>|\S+)`)
	scheme        = regexp.MustCompile(`^([A-Za-z][A-Za-z0-9+.-]+:|//)`)
	headingLine   = regexp.MustCompile(`^ {0,3}#{1,6}[ \t]+(.*?)([ \t]+#+)?[ \t]*$`)
	linkText      = regexp.MustCompile(`!?\[([^\]]*)\]\([^)]*\)`)
	htmlTag       = regexp.MustCompile(`<[^>]*>`)
)

// findLinks는 코드 블록과 인라인 코드 밖의 마크다운 링크 대상이다.
func findLinks(d document) []link {
	var out []link
	add := func(no int, target string) {
		target = strings.TrimSuffix(strings.TrimPrefix(target, "<"), ">")
		if target != "" {
			out = append(out, link{d.name, no, target})
		}
	}
	for _, l := range d.lines {
		text, _ := splitSpans(l.text)
		if m := refDefinition.FindStringSubmatch(text); m != nil {
			add(l.no, m[1])
			continue
		}
		for {
			i := strings.Index(text, "](")
			if i < 0 {
				break
			}
			text = text[i+2:]
			add(l.no, linkTarget(text))
		}
	}
	return out
}

// linkTarget은 "](" 뒤에서 제목을 뺀 대상이다. 대상 안의 괄호는 짝을 맞춰 센다.
func linkTarget(s string) string {
	s = strings.TrimLeft(s, " \t")
	if strings.HasPrefix(s, "<") {
		if i := strings.IndexByte(s, '>'); i >= 0 {
			return s[:i+1]
		}
	}
	depth := 0
	for i, r := range s {
		switch {
		case r == '(':
			depth++
		case r == ')' && depth > 0:
			depth--
		case r == ')' || r == ' ' || r == '\t':
			return s[:i]
		}
	}
	return ""
}

func (c *checker) links() error {
	docs, err := c.documents()
	if err != nil {
		return err
	}
	var all []link
	for _, d := range docs {
		all = append(all, findLinks(d)...)
	}
	if c.external {
		return c.externalLinks(all)
	}
	return c.localLinks(all)
}

func (c *checker) localLinks(all []link) error {
	anchors := map[string][]string{}
	checked, broken, warned := 0, 0, 0
	for _, l := range all {
		if scheme.MatchString(l.target) {
			continue
		}
		target, fragment, _ := strings.Cut(l.target, "#")
		target, _, _ = strings.Cut(target, "?")
		if unescaped, err := url.PathUnescape(target); err == nil {
			target = unescaped
		}
		file := l.doc
		switch {
		case strings.HasPrefix(target, "/"):
			file = path.Clean(strings.TrimPrefix(target, "/"))
		case target != "":
			file = path.Join(path.Dir(l.doc), target)
		}
		if c.ignored(l.target, file) {
			continue
		}
		checked++
		info, err := c.stat(file)
		if errors.Is(err, fs.ErrNotExist) {
			c.printf("없음\t%s:%d\t%s", l.doc, l.no, l.target)
			broken++
			continue
		}
		if err != nil {
			return err
		}
		if fragment == "" || info.IsDir() || !strings.HasSuffix(file, ".md") {
			continue
		}
		if _, ok := anchors[file]; !ok {
			raw, err := os.ReadFile(filepath.Join(c.root, filepath.FromSlash(file)))
			if err != nil {
				return err
			}
			anchors[file] = headingAnchors(parseDocument(file, string(raw)))
		}
		if unescaped, err := url.PathUnescape(fragment); err == nil {
			fragment = unescaped
		}
		if !slices.Contains(anchors[file], fragment) {
			c.printf("경고\t%s:%d\t%s\t제목 없음", l.doc, l.no, l.target)
			warned++
		}
	}
	c.printf("링크 %d개, 없음 %d개, 경고 %d개", checked, broken, warned)
	if broken > 0 {
		return errFound
	}
	return nil
}

// stat은 저장소 기준 경로를 본다. 저장소를 벗어나는 경로는 없는 것으로 본다.
func (c *checker) stat(rel string) (fs.FileInfo, error) {
	if !filepath.IsLocal(filepath.FromSlash(rel)) {
		return nil, fs.ErrNotExist
	}
	return os.Stat(filepath.Join(c.root, filepath.FromSlash(rel)))
}

// headingAnchors는 GitHub의 앵커 규칙을 흉내 낸 것이다. 어긋날 수 있어서 결과는 경고로만 쓴다.
func headingAnchors(d document) []string {
	var out []string
	seen := map[string]int{}
	for _, l := range d.lines {
		m := headingLine.FindStringSubmatch(l.text)
		if m == nil {
			continue
		}
		text := htmlTag.ReplaceAllString(linkText.ReplaceAllString(m[1], "$1"), "")
		slug := strings.Map(func(r rune) rune {
			switch {
			case r == ' ':
				return '-'
			case unicode.IsLetter(r) || unicode.IsNumber(r) || r == '-' || r == '_':
				return r
			}
			return -1
		}, strings.ToLower(text))
		if n := seen[slug]; n > 0 {
			out = append(out, slug+"-"+strconv.Itoa(n))
		} else {
			out = append(out, slug)
		}
		seen[slug]++
	}
	return out
}

const externalParallel = 4

var externalTimeout = 10 * time.Second

// externalLinks는 주소마다 한 번 GET한다. 404와 410만 문제이고 나머지 실패는 확인하지 못한 것으로 적는다.
func (c *checker) externalLinks(all []link) error {
	var urls []string
	where := map[string]link{}
	for _, l := range all {
		u, _, _ := strings.Cut(l.target, "#")
		if !strings.HasPrefix(u, "http://") && !strings.HasPrefix(u, "https://") || c.ignored(u) {
			continue
		}
		if _, ok := where[u]; !ok {
			where[u] = l
			urls = append(urls, u)
		}
	}
	client := &http.Client{Timeout: externalTimeout}
	statuses, failures := make([]int, len(urls)), make([]error, len(urls))
	slots := make(chan struct{}, externalParallel)
	var wg sync.WaitGroup
	for i, u := range urls {
		slots <- struct{}{}
		wg.Add(1)
		go func() {
			defer func() { <-slots; wg.Done() }()
			statuses[i], failures[i] = fetch(context.Background(), client, u)
		}()
	}
	wg.Wait()
	broken, unknown := 0, 0
	for i, u := range urls {
		l := where[u]
		switch status := statuses[i]; {
		case failures[i] != nil:
			c.printf("확인 못 함\t%s:%d\t%s\t%v", l.doc, l.no, u, failures[i])
			unknown++
		case status == http.StatusNotFound || status == http.StatusGone:
			c.printf("없음\t%s:%d\t%s\t%d", l.doc, l.no, u, status)
			broken++
		case status >= 300:
			c.printf("확인 못 함\t%s:%d\t%s\t%d", l.doc, l.no, u, status)
			unknown++
		}
	}
	c.printf("바깥 주소 %d개, 없음 %d개, 확인 못 함 %d개", len(urls), broken, unknown)
	if broken > 0 {
		return errFound
	}
	return nil
}

func fetch(ctx context.Context, client *http.Client, u string) (int, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return 0, err
	}
	req.Header.Set("User-Agent", "doccheck")
	res, err := client.Do(req)
	if err != nil {
		return 0, err
	}
	return res.StatusCode, res.Body.Close()
}
