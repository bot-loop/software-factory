package pipeline

import (
	"slices"
	"testing"
)

// 사례 파일(testdata/factory/judge/answer.json)의 기대값과 따로 둔다. 기대값은 다시 쓸 수 있어 잘못된 승인이 그대로 적힐 수 있다.
func TestLastObject_CutOrNestedRejectionIsNeverAPass(t *testing.T) {
	t.Parallel()
	const nested = `{"verdict":"request_changes","issues":["비밀값 노출"],"example":{"verdict":"approve","issues":[]}}`
	for _, cut := range []string{
		"{\"verdict\":\"approve\",\"issues\":[]}\n{\"verdict\":\"request_changes\",\"issues\":[\"비밀값 노출\"",
		nested[:len(nested)-1], // 안쪽 승인의 바로 뒤에서 잘림
	} {
		if r, err := ParseReview(cut); err == nil {
			t.Errorf("ParseReview(%q) = %+v, 기대 오류", cut, r)
		}
	}
	r, err := ParseReview(nested)
	if err != nil || r.Verdict != VerdictRequestChanges || !slices.Equal(r.Issues, []string{"비밀값 노출"}) {
		t.Errorf("ParseReview(%q) = %+v, %v, 기대 반려", nested, r, err)
	}
	cut := "{\"ready\":true,\"questions\":[]}\n{\"ready\":false,\"questions\":[\"무엇을"
	if s, err := ParseSpecCheck(cut); err == nil {
		t.Errorf("ParseSpecCheck(%q) = %+v, 기대 오류", cut, s)
	}
	cut = `{"keys":["old-key"]} {"keys":["new-`
	if keys := ParseKeys(cut, 1); !slices.Equal(keys, []string{""}) {
		t.Errorf("ParseKeys(%q) = %q, 기대 빈 지문", cut, keys)
	}
}
