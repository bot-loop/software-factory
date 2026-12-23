package main

import "path"

// maxSkills는 한 작업에 권하는 스킬 수다 (https://arxiv.org/html/2602.12670v1, 심사 전 논문).
const maxSkills = 3

// skills는 에이전트가 읽는 폴더마다 저장소에 든 스킬을 센다. 많아도 경고일 뿐이다.
func (c *checker) skills() error {
	files, err := c.tracked()
	if err != nil {
		return err
	}
	for _, dir := range []string{".claude/skills", ".agents/skills"} {
		count := 0
		for _, name := range files {
			if ok, _ := path.Match(dir+"/*/SKILL.md", name); ok {
				count++
			}
		}
		if count > maxSkills {
			c.printf("경고\t%s\t스킬 %d개\t한 작업에 %d개까지를 권함", dir, count, maxSkills)
		}
	}
	return nil
}
