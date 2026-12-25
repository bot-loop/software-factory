-- go-schema.sql로 만든 저널에 넣는 자료. Go와 Rust가 같은 board.json과 견준다.
INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome, attempts, url, cause, settled, settled_at) VALUES
	(1,  'T-1',  '멈췄다가 다시 올라간 일감',        1766500000000, 1766500060000, 'escalated',   3, '', 'review_exhausted', '', 0),
	(2,  'T-2',  '리뷰를 다 쓴 일감',                1766500100000, 1766500160000, 'escalated',   3, '', 'review_exhausted', '', 0),
	(3,  'T-3',  '요구사항이 모순인 일감',           1766500200000, 1766500260000, 'blocked',     1, '', 'question', '', 0),
	(4,  'T-4',  '오류로 끝난 일감',                 1766500300000, 1766500360000, 'failed',      1, '', '', '', 0),
	(5,  'T-5',  '병합된 일감',                      1766500400000, 1766500460000, 'published',   1, 'https://example.com/pr/5', '', 'merged', 1766500900000),
	(6,  'T-6',  '병합 없이 닫힌 일감',              1766500500000, 1766500560000, 'published',   1, 'https://example.com/pr/6', '', 'closed', 1766500900000),
	(7,  'T-7',  '바꿀 것이 없던 일감',              1766500600000, 1766500660000, 'no_change',   1, '', '', '', 0),
	(8,  'T-8',  '건너뛴 일감',                      1766500700000, 1766500760000, 'skipped',     0, '', '', '', 0),
	(9,  'T-9',  '기다리는 일감',                    1766500800000, 1766500860000, 'waiting',     0, '', '', '', 0),
	(10, 'T-10', '도중에 끊긴 일감',                 1766500900000, 1766500960000, 'interrupted', 0, '', '', '', 0),
	(11, 'T-1',  '멈췄다가 다시 올라간 일감',        1766501000000, 1766501060123, 'published',   1, 'https://example.com/pr/1?a=1&b=2', '', '', 0),
	(12, 'T-11', '올라간 뒤 재작업이 도는 일감',     1766501100000, 1766501160000, 'published',   1, 'https://example.com/pr/11', '', '', 0),
	(13, 'T-12', '제목에 "따옴표"와 <꺾쇠>, 탭	이 든 일감', 1766501200000, NULL, '',            0, '', '', '', 0),
	(14, 'T-11', '올라간 뒤 재작업이 도는 일감',     1766501300000, NULL,          '',            0, '', '', '', 0),
	(15, 'T-13', '끝난 때가 비어 있는 일감',         1766501400000, NULL,          'failed',      0, '', '', '', 0),
	(16, 'T-14', '검토를 기다리는 일감',             1766501500000, 1766501560999, 'published',   2, 'https://example.com/pr/14', '', '', 0);
INSERT INTO steps (run_id, attempt, name, ok, detail, started_at, ended_at, cost_micros, turns, model, prompt_sha) VALUES
	(11, 1, 'agent',  1, '한 일', 1766501000000, 1766501030000, 125000, 12, 'model-a', 'abc'),
	(11, 1, 'verify', 1, '',      1766501030000, 1766501060000, 0, 0, '', '');
INSERT INTO context_pages (run_id, page, dropped, started_at) VALUES
	(11, 'norms/a.md', 0, 1766501000000),
	(11, 'wiki/b.md',  1, 1766501000000);
INSERT INTO findings (run_id, attempt, step, key, text, created_at) VALUES
	(2, 1, 'review', 'missing-test', '테스트가 없음', 1766500130000);
INSERT INTO checks (name, task_id, created_at) VALUES ('deadcode', 'T-7', 1766500590000);
INSERT INTO shadow_merges (run_id, risk, would_merge, reason, created_at) VALUES (11, 'low', 1, '', 1766501060000);
