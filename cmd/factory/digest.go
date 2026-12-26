package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/pipeline"
)

// digestConfig는 -C 폴더의 digest.yaml이다. 요약을 보낼 한 곳을 적는다.
type digestConfig struct {
	Notifier notifierConfig `yaml:"notifier"`
}

// projectDigest는 프로젝트 하나의 소식이다. err가 있으면 읽지 못한 것이다.
type projectDigest struct {
	name    string
	digest  journal.Digest
	settles bool // 결과물 창구가 검토 요청의 결말을 아는지. 모르면 검토 대기, 병합, 닫힘을 적지 않는다
	// unlisted는 이 프로젝트의 비밀값 목록을 만들지 못했다는 뜻이다. 하나라도 있으면 글에서 일감 목록과 오류 내용을 뺀다.
	unlisted bool
	err      error
}

const timeLayout = "2006-01-02 15:04"

// withheldNote는 일감 목록을 뺀 요약의 끝에 적는 안내다. 오류 내용은 명령의 오류 글에만 남는다.
const withheldNote = "비밀값 목록을 만들지 못한 프로젝트가 있어 일감 제목과 주소, 오류 내용을 뺐습니다 (digest를 돌린 곳의 오류를 확인합니다)"

// digest는 프로젝트마다 저널에서 since 뒤의 소식을 읽어 메시지 하나로 모으고 dir의 digest.yaml에 적힌 곳으로 보낸다.
// 일감 창구와 결과물 창구에는 묻지 않는다. 소식이 없으면 보내지 않는다.
// 읽지 못한 프로젝트는 메시지에 적어 보내고 오류로 끝낸다.
// 메시지, 표준 출력, 오류는 늘 가리는 환경변수, 모든 프로젝트의 비밀값, digest.yaml의 웹훅 주소를 ***로 가린다.
func digest(ctx context.Context, dir string, configs, args []string, out io.Writer, now time.Time) (err error) {
	// 이름이 같아도 프로젝트마다 값이 다를 수 있어(repo.url의 비밀번호) 차례 번호로 담는다
	hidden := map[string]string{}
	hide := func(value string) {
		if value != "" {
			hidden[strconv.Itoa(len(hidden))] = value
		}
	}
	for _, name := range secretNames(config{}) {
		hide(os.Getenv(name))
	}
	defer func() { err = redactError(hidden, err) }()
	since, err := parseSince("digest", args, now)
	if err != nil {
		return err
	}
	if since.IsZero() {
		return errors.New("digest에는 -since가 필요합니다 (예: digest -since 7d)")
	}
	var cfg digestConfig
	if err := readYAML(filepath.Join(dir, "digest.yaml"), &cfg); err != nil {
		return fmt.Errorf("요약을 보낼 곳을 읽지 못했습니다 (-C 폴더의 digest.yaml에 notifier를 적습니다): %w", err)
	}
	if name := cfg.Notifier.URLEnv; name != "" {
		hide(os.Getenv(name))
	}
	logPath := cfg.Notifier.Path
	switch {
	case logPath == "":
		logPath = filepath.Join(dir, "digest.log")
	case !filepath.IsAbs(logPath):
		logPath = filepath.Join(dir, logPath)
	}
	notifier, err := buildNotifier(cfg.Notifier, logPath)
	if err != nil {
		return fmt.Errorf("digest.yaml: %w", err)
	}

	projects := make([]projectDigest, len(configs))
	var failed error
	for i, path := range configs {
		p := &projects[i]
		p.name = filepath.Base(filepath.Dir(path))
		project, _, loadErr := loadConfig(path)
		if loadErr != nil {
			p.unlisted, p.err = true, loadErr
		} else {
			// 저널이나 창구를 열지 못해도 이 프로젝트의 비밀값은 가린다
			for _, value := range secrets(project) {
				hide(value)
			}
			p.digest, p.settles, p.err = readDigest(path, since)
		}
		if p.err != nil {
			failed = errors.Join(failed, fmt.Errorf("%s: %w", p.name, p.err))
		}
	}
	msg, ok := digestMessage(since, now, projects)
	if !ok {
		say(out, "%s 이후의 소식이 없어 보내지 않았습니다 (프로젝트 %d개)", since.Format(timeLayout), len(projects))
		return nil
	}
	msg = pipeline.Redact(hidden, msg)
	say(out, "%s", msg)
	if err := notifier.Notify(ctx, msg); err != nil {
		return errors.Join(fmt.Errorf("요약을 보내지 못했습니다: %w", err), failed)
	}
	return failed
}

func readDigest(cfgPath string, since time.Time) (d journal.Digest, settles bool, err error) {
	_, deps, _, err := openProject(cfgPath, "")
	if err != nil {
		return d, false, err
	}
	defer func() { err = errors.Join(err, deps.Journal.Close()) }()
	_, settles = deps.Publisher.(core.Settler)
	d, err = deps.Journal.Digest(since)
	return d, settles, err
}

// digestMessage는 요약 글을 만든다. 어느 프로젝트에도 소식이 없고 읽지 못한 프로젝트도 없으면 ok가 false다.
// 비밀값 목록을 만들지 못한 프로젝트가 있으면 무엇을 가려야 할지 다 알 수 없어 건수와 읽지 못했다는 안내만 남긴다.
// 프로젝트별 건수 줄을 모두 앞에 두고 일감 목록을 뒤에 둔다. Discord처럼 긴 글을 여러 메시지로 나누거나 자르는 창구에서도 건수는 첫 메시지에 남는다.
func digestMessage(since, now time.Time, projects []projectDigest) (msg string, ok bool) {
	type section struct {
		head    string
		entries []journal.Entry
		line    func(journal.Entry) string // 일감 ID와 제목 뒤에 붙일 말
		note    string                     // 건수 뒤에 붙일 말
	}
	var counts, lists []string
	withhold := slices.ContainsFunc(projects, func(p projectDigest) bool { return p.unlisted })
	for _, p := range projects {
		if p.err != nil && withhold {
			counts = append(counts, p.name+": 읽지 못함")
			continue
		}
		if p.err != nil {
			counts = append(counts, fmt.Sprintf("%s: 읽지 못함 (%v)", p.name, p.err))
			continue
		}
		url := func(e journal.Entry) string { return e.URL }
		sections := []section{
			{"올라감", p.digest.Published, url, ""},
			{"사람에게 넘어감", p.digest.Handed, handedLine, causeNote(p.digest.Handed)},
		}
		if p.settles {
			sections = append(sections,
				section{"검토 대기", p.digest.Waiting, func(e journal.Entry) string {
					return fmt.Sprintf("%d일째 %s", int(now.Sub(e.Ended).Hours()/24), e.URL)
				}, ""},
				section{"병합", p.digest.Merged, url, mergedNote(p.digest.Merged)},
				section{"닫힘", p.digest.Closed, url, ""})
		}
		var count, list []string
		total := 0
		for _, s := range sections {
			total += len(s.entries)
			count = append(count, fmt.Sprintf("%s %d%s", s.head, len(s.entries), s.note))
			if len(s.entries) == 0 {
				continue
			}
			list = append(list, s.head)
			for _, e := range s.entries {
				list = append(list, fmt.Sprintf("- %s %s %s", e.TaskID, e.Title, s.line(e)))
			}
		}
		if total == 0 {
			continue
		}
		counts = append(counts, p.name+": "+strings.Join(count, ", "))
		lists = append(lists, "== "+p.name+"\n"+strings.Join(list, "\n"))
	}
	if len(counts) == 0 {
		return "", false
	}
	head := fmt.Sprintf("[요약] %s 이후 (프로젝트 %d개)", since.Format(timeLayout), len(projects))
	if withhold {
		lists = []string{withheldNote}
	}
	return strings.Join(append([]string{head, strings.Join(counts, "\n")}, lists...), "\n\n"), true
}

// mergedNote는 요약의 병합 수 옆에 붙일 말이다. 병합 시점 head를 아는 병합 중 올린 커밋 그대로인 것의 수다.
func mergedNote(merged []journal.Entry) string {
	known, same := 0, 0
	for _, e := range merged {
		if e.MergedHead != "" {
			known++
		}
		if e.MergedHead == journal.MergedHeadSame {
			same++
		}
	}
	return untouched(known, same)
}

// handedLine은 사람에게 넘어간 일감 줄 끝에 붙일 결과와 원인이다. 원인을 모르면 결과만 적는다.
func handedLine(e journal.Entry) string {
	if e.Cause == "" {
		return "(" + e.Outcome + ")"
	}
	return "(" + e.Outcome + ", " + e.Cause + ")"
}

// causeNote는 사람에게 넘어간 수 옆에 붙일 원인별 수다. 많은 순, 같으면 이름순이다. 원인을 아는 일감이 없으면 빈 값이다.
func causeNote(entries []journal.Entry) string {
	counts := map[string]int{}
	var causes []string
	for _, e := range entries {
		if e.Cause == "" {
			continue
		}
		if counts[e.Cause] == 0 {
			causes = append(causes, e.Cause)
		}
		counts[e.Cause]++
	}
	if len(causes) == 0 {
		return ""
	}
	sort.Slice(causes, func(i, j int) bool {
		if counts[causes[i]] != counts[causes[j]] {
			return counts[causes[i]] > counts[causes[j]]
		}
		return causes[i] < causes[j]
	})
	parts := make([]string, len(causes))
	for i, c := range causes {
		parts[i] = fmt.Sprintf("%s %d", c, counts[c])
	}
	return " (" + strings.Join(parts, ", ") + ")"
}
