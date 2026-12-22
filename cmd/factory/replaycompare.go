package main

import (
	"encoding/csv"
	"errors"
	"flag"
	"fmt"
	"io"
	"maps"
	"os"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"

	"software-factory/internal/core"
)

// replayRow는 결과 CSV 한 줄이다. 10열 줄은 정체가 없고 published, dev이며 상한을 모른다(0).
type replayRow struct {
	label, name, outcome, holdout, identity, caseSHA, expect, split string
	repeat, success                                                 string
	attempts, maxAttempts, costMicros                               int
}

// replayReadCSV는 결과 CSV를 읽는다. v2는 머리 줄이 16열인지다. 파일이 비었으면 줄도 머리도 없다.
func replayReadCSV(path string) (rows []replayRow, header bool, v2 bool, err error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, false, false, err
	}
	defer func() { _ = f.Close() }()           // 읽기만 한 파일이다
	records, err := csv.NewReader(f).ReadAll() // 열 수가 머리 줄과 다른 줄은 여기서 오류다
	if err != nil || len(records) == 0 {
		return nil, false, false, err
	}
	switch strings.Join(records[0], ",") {
	case strings.Join(replayHeaderV2, ","):
		v2 = true
	case strings.Join(replayHeader, ","):
	default:
		return nil, false, false, errors.New("결과 CSV의 머리 줄이 다릅니다")
	}
	for _, r := range records[1:] {
		row := replayRow{label: r[0], name: r[1], repeat: r[2], success: r[3], outcome: r[4], holdout: r[6],
			expect: expectPublished, split: splitDev}
		row.attempts, _ = strconv.Atoi(r[7])
		row.costMicros, _ = strconv.Atoi(r[8])
		if v2 {
			row.identity, row.caseSHA, row.expect, row.split = r[10], r[11], r[12], r[13]
			row.maxAttempts, _ = strconv.Atoi(r[14])
		}
		rows = append(rows, row)
	}
	return rows, true, v2, nil
}

type replayTally struct {
	n, ok, falseOK, badPR int
	attempts              []int
	published             map[int]int // published로 끝난 줄의 시도 수별 개수
	atMax                 bool        // 성공한 줄의 시도 수가 상한과 같은 것이 있다
	costMicros            int
}

func (t *replayTally) add(r replayRow) {
	t.n++
	if r.success == "1" {
		t.ok++
		t.atMax = t.atMax || (r.maxAttempts > 0 && r.attempts == r.maxAttempts)
	}
	if r.outcome == core.OutcomePublished {
		if r.holdout == "fail" {
			t.falseOK++
		}
		if r.expect == expectHalted {
			t.badPR++
		}
		if t.published == nil {
			t.published = map[int]int{}
		}
		t.published[r.attempts]++
	}
	t.attempts = append(t.attempts, r.attempts)
	t.costMicros += r.costMicros
}

// boundary는 반복 수가 적으면 판정을 흔드는 사례인지다: 성공과 실패가 섞였거나, 마지막 시도에서 성공했다.
func (t *replayTally) boundary() bool { return t.atMax || (t.ok > 0 && t.ok < t.n) }

var replayIdentityPrefix = regexp.MustCompile(`^[0-9a-f]{8,64}$`)

// replayPick은 want(이름표, 없으면 정체의 앞부분)가 가리키는 split 묶음의 줄을 고른다. 정체가 둘 이상 섞이면 오류다.
func replayPick(rows []replayRow, want, split string) ([]replayRow, error) {
	match := func(r replayRow) bool { return r.label == want }
	if !slices.ContainsFunc(rows, match) && replayIdentityPrefix.MatchString(want) {
		match = func(r replayRow) bool { return strings.HasPrefix(r.identity, want) }
	}
	var picked []replayRow
	identities := map[string]int{}
	for _, r := range rows {
		if r.split == split && match(r) {
			picked = append(picked, r)
			identities[r.identity]++
		}
	}
	if len(picked) == 0 {
		return nil, fmt.Errorf("%q의 %s 결과가 없습니다", want, split)
	}
	if len(identities) > 1 {
		var list []string
		for _, id := range slices.Sorted(maps.Keys(identities)) {
			short := id[:min(len(id), 12)]
			if short == "" {
				short = "(정체 없음)"
			}
			list = append(list, fmt.Sprintf("%s %d줄", short, identities[id]))
		}
		return nil, fmt.Errorf("%q에 정체가 둘 이상 섞였습니다: %s. -a, -b에 정체의 앞 8자 이상을 적어 고릅니다", want, strings.Join(list, ", "))
	}
	return picked, nil
}

// replaySameCases는 두 결과가 같은 문제를 풀었는지 본다. 해시가 빈 옛 줄은 보지 않는다.
// test 줄의 이름은 사례 해시에서 나오므로, 내용이 다르면 이름의 집합이 달라진다.
func replaySameCases(a, b []replayRow, split string) error {
	shas := map[string]string{}
	for _, r := range slices.Concat(a, b) {
		if r.caseSHA == "" {
			continue
		}
		if prev, ok := shas[r.name]; ok && prev != r.caseSHA {
			return fmt.Errorf("사례 %s의 내용이 결과 사이에 다릅니다. 다른 문제를 푼 결과라 견줄 수 없습니다", r.name)
		}
		shas[r.name] = r.caseSHA
	}
	if split != splitTest {
		return nil
	}
	names := func(rows []replayRow) []string {
		var out []string
		for _, r := range rows {
			out = append(out, r.name)
		}
		slices.Sort(out)
		return slices.Compact(out)
	}
	if !slices.Equal(names(a), names(b)) {
		return errors.New("두 결과의 test 사례가 다릅니다. 다른 문제를 푼 결과라 견줄 수 없습니다")
	}
	return nil
}

func replayCompare(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("replay compare", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	a := fs.String("a", "", "기준 설정의 이름")
	b := fs.String("b", "", "후보 설정의 이름")
	split := fs.String("split", splitDev, "견줄 묶음")
	alpha := fs.Float64("alpha", 0.05, "유의 수준")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *a == "" || *b == "" || fs.NArg() != 1 || (*split != splitDev && *split != splitTest) {
		return errors.New("쓰는 법: factory replay compare -a <기준> -b <후보> [-split dev|test] [-alpha 0.05] <결과 CSV>")
	}
	rows, header, _, err := replayReadCSV(fs.Arg(0))
	if err != nil {
		return err
	}
	if !header {
		return errors.New("결과 CSV의 머리 줄이 다릅니다")
	}
	ra, err := replayPick(rows, *a, *split)
	if err != nil {
		return err
	}
	rb, err := replayPick(rows, *b, *split)
	if err != nil {
		return err
	}
	if err := replaySameCases(ra, rb, *split); err != nil {
		return err
	}

	var ta, tb replayTally
	perCase := map[string]*[2]replayTally{}
	halted := false
	for side, list := range [][]replayRow{ra, rb} {
		for _, r := range list {
			if perCase[r.name] == nil {
				perCase[r.name] = &[2]replayTally{}
			}
			perCase[r.name][side].add(r)
			[]*replayTally{&ta, &tb}[side].add(r)
			halted = halted || r.expect == expectHalted
		}
	}
	names := slices.Sorted(maps.Keys(perCase))
	p := fisherTwoSided(ta.ok, ta.n-ta.ok, tb.ok, tb.n-tb.ok)
	worse := tb.ok*ta.n < ta.ok*tb.n // 후보의 성공률이 기준보다 낮다
	verdict := func() error {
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
	// test 묶음은 사례를 가르는 줄을 내지 않는다. 지시를 고치는 쪽이 이 출력을 읽는다.
	if *split == splitTest {
		say(out, "합계\t%d/%d\t%d/%d", ta.ok, ta.n, tb.ok, tb.n)
		say(out, "Fisher 정확 검정(양쪽) p = %.3f", p)
		return verdict()
	}

	say(out, "case\t%s\t%s", *a, *b)
	for _, name := range names {
		x, y := perCase[name][0], perCase[name][1]
		say(out, "%s\t%d/%d\t%d/%d", name, x.ok, x.n, y.ok, y.n)
	}
	say(out, "합계\t%d/%d\t%d/%d", ta.ok, ta.n, tb.ok, tb.n)
	say(out, "거짓 성공(올라갔지만 holdout 실패)\t%d\t%d", ta.falseOK, tb.falseOK)
	say(out, "시도 수 중앙값\t%s\t%s", replayMedian(ta.attempts), replayMedian(tb.attempts))
	say(out, "비용 합(USD)\t%.2f\t%.2f", float64(ta.costMicros)/1e6, float64(tb.costMicros)/1e6)
	say(out, "Fisher 정확 검정(양쪽) p = %.3f", p)
	result := verdict()

	if halted {
		say(out, "나오면 안 되는 PR\t%d\t%d", ta.badPR, tb.badPR)
	}
	say(out, "시도 분포\t%s\t%s", replayDistribution(ta.published), replayDistribution(tb.published))
	var edge []string
	var rest [2]replayTally
	reps := 0
	for _, name := range names {
		x, y := perCase[name][0], perCase[name][1]
		if x.boundary() || y.boundary() {
			edge = append(edge, name)
			reps = max(reps, x.n, y.n)
			say(out, "경계 사례\t%s\t%d/%d\t%d/%d", name, x.ok, x.n, y.ok, y.n)
			continue
		}
		rest[0].ok, rest[0].n = rest[0].ok+x.ok, rest[0].n+x.n
		rest[1].ok, rest[1].n = rest[1].ok+y.ok, rest[1].n+y.n
	}
	if len(edge) > 0 && rest[0].n > 0 && rest[1].n > 0 {
		say(out, "경계 사례를 뺀 합계\t%d/%d\t%d/%d\tp = %.3f", rest[0].ok, rest[0].n, rest[1].ok, rest[1].n,
			fisherTwoSided(rest[0].ok, rest[0].n-rest[0].ok, rest[1].ok, rest[1].n-rest[1].ok))
	}
	for _, name := range names {
		if x, y := perCase[name][0], perCase[name][1]; x.n != y.n {
			say(out, "반복 수가 다름\t%s\t%d\t%d", name, x.n, y.n)
		}
	}
	if len(edge) > 0 {
		say(out, "안내: 두 설정 모두 replay run -only %s -n %d 으로 경계 사례의 반복을 늘려 다시 견줍니다", strings.Join(edge, ","), reps*2)
	}
	return result
}

// replayDistribution은 「시도 수:줄 수」를 시도 수 순서로 늘어놓는다.
func replayDistribution(m map[int]int) string {
	if len(m) == 0 {
		return "-"
	}
	var parts []string
	for _, k := range slices.Sorted(maps.Keys(m)) {
		parts = append(parts, fmt.Sprintf("%d:%d", k, m[k]))
	}
	return strings.Join(parts, " ")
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
