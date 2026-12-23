package pipeline

import (
	"path"
	"slices"
	"strings"
)

// 그림자 병합의 위험 등급.
const (
	RiskLow    = "low"
	RiskMedium = "medium"
	RiskHigh   = "high"
)

// 등급의 경계값이다. 근거 자료 없이 정한 값이라 판정 자료가 쌓이면 사람이 고친다(docs/결정.md).
const (
	highRiskFiles = 20  // 바뀐 파일이 이보다 많으면 high
	highRiskLines = 400 // 추가와 삭제의 합이 이보다 많으면 high
	lowRiskFiles  = 3   // 테스트가 함께 바뀐 작은 변경의 파일 수
	lowRiskLines  = 50  // 그 변경의 추가와 삭제의 합
)

// ShadowInput은 올릴 변경에서 기계로 센 값이다. 에이전트의 설명은 넣지 않는다.
type ShadowInput struct {
	Files          []string
	Size           Size
	Tests          TestChange
	Attempt        int
	Flaky          bool // 검증이 다시 돌려서 통과함
	Reviewed       bool // 첫 리뷰어가 승인함
	SecondReviewed bool // 두 번째 리뷰어가 승인함
}

// ShadowVerdict는 「자동 병합했다면」의 판정이다. 저널에 적기만 한다.
type ShadowVerdict struct {
	Risk   string
	Merge  bool
	Reason string // 병합하지 않는다고 본 까닭. 쉼표로 나눔. Merge면 빈 값
}

// JudgeShadow는 위험 등급을 매기고 그 등급의 조건을 채웠는지 본다. high는 늘 병합하지 않는다.
func JudgeShadow(in ShadowInput) ShadowVerdict {
	v := ShadowVerdict{Risk: shadowRisk(in)}
	var reasons []string
	if v.Risk == RiskHigh {
		reasons = append(reasons, "high_risk")
	} else {
		if !in.Reviewed {
			reasons = append(reasons, "no_review")
		}
		if v.Risk == RiskMedium && !in.SecondReviewed {
			reasons = append(reasons, "no_second_review")
		}
		if in.Attempt > 1 {
			reasons = append(reasons, "retried")
		}
		if in.Flaky {
			reasons = append(reasons, "flaky")
		}
	}
	v.Merge, v.Reason = len(reasons) == 0, strings.Join(reasons, ",")
	return v
}

// shadowRisk는 위에서부터 처음 맞는 등급이다.
func shadowRisk(in ShadowInput) string {
	lines := in.Size.Added + in.Size.Removed
	if len(dependencyFiles(in.Files)) > 0 || in.Tests.Weakened() || slices.ContainsFunc(in.Files, riskyPath) ||
		len(in.Files) > highRiskFiles || lines > highRiskLines {
		return RiskHigh
	}
	docs := !slices.ContainsFunc(in.Files, func(f string) bool { return !strings.HasSuffix(f, ".md") })
	tests := len(TestFiles(in.Files))
	if docs || tests == len(in.Files) || (len(in.Files) <= lowRiskFiles && lines <= lowRiskLines && tests > 0) {
		return RiskLow
	}
	return RiskMedium
}

// riskyPath는 SQL 파일, migrations 폴더 아래, Dockerfile이다.
func riskyPath(f string) bool {
	return strings.HasSuffix(f, ".sql") || strings.HasPrefix(path.Base(f), "Dockerfile") ||
		slices.Contains(strings.Split(path.Dir(f), "/"), "migrations")
}
