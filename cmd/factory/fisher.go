package main

import "math"

// fisherTwoSided는 2x2 표 [[a, b], [c, d]]의 Fisher 정확 검정 양쪽 p값이다.
// 행과 열의 합을 고정했을 때 관찰한 표보다 확률이 크지 않은 표들의 확률을 더한다.
func fisherTwoSided(a, b, c, d int) float64 {
	row1, row2, col1, n := a+b, c+d, a+c, a+b+c+d
	if n == 0 {
		return 1
	}
	logP := func(x int) float64 {
		return lchoose(row1, x) + lchoose(row2, col1-x) - lchoose(n, col1)
	}
	observed := logP(a)
	p := 0.0
	for x := max(0, col1-row2); x <= min(col1, row1); x++ {
		if lp := logP(x); lp <= observed+1e-9 {
			p += math.Exp(lp)
		}
	}
	return min(p, 1)
}

func lchoose(n, k int) float64 {
	a, _ := math.Lgamma(float64(n + 1))
	b, _ := math.Lgamma(float64(k + 1))
	c, _ := math.Lgamma(float64(n - k + 1))
	return a - b - c
}
