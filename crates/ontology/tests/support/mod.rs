//! 대조 시험이 쓰는 작업 폴더를 만든다. 고정 자료(`testdata/ontology`)에서 저널과 스키마를 꺼내 임시 폴더에 둔다.
//!
//! 사례는 이 폴더에서 돌아가므로 경로는 모두 상대 경로이고 골든 출력에 이 기계의 경로가 남지 않는다.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

/// `testdata/ontology` 폴더.
pub fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ontology")
}

/// 표 정의와 데이터 표지. `journal.sql`은 이 줄 앞이 표 정의, 뒤가 프로젝트 alpha의 데이터다.
const DATA_MARK: &str = "-- ==== 데이터 ====";

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// SQL을 새 SQLite 파일에 실행해 만든다.
fn make_db(path: &Path, sql: &str) {
    fs::create_dir_all(path.parent().expect("부모 폴더")).unwrap();
    let _ = fs::remove_file(path);
    let conn = Connection::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    conn.execute_batch(sql)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// 프로젝트 폴더 `<root>/<name>/.factory/journal.db`를 만든다.
fn project(root: &Path, name: &str, sql: &str) {
    make_db(&root.join(name).join(".factory").join("journal.db"), sql);
}

/// 작업 폴더를 만든다. 이미 있으면 지우고 다시 만든다.
pub fn build_work(work: &Path) {
    let _ = fs::remove_dir_all(work);
    fs::create_dir_all(work).unwrap();
    let data = testdata();
    fs::copy(data.join("schema.yaml"), work.join("schema.yaml")).unwrap();
    let schemas = work.join("schemas");
    fs::create_dir_all(&schemas).unwrap();
    for e in fs::read_dir(data.join("schemas")).unwrap() {
        let e = e.unwrap();
        fs::copy(e.path(), schemas.join(e.file_name())).unwrap();
    }

    let journal = read(&data.join("journal.sql"));
    let (ddl, alpha) = journal
        .split_once(DATA_MARK)
        .expect("journal.sql에 데이터 표지가 없다");
    let alpha_sql = format!("{ddl}\n{alpha}");
    let beta_sql = format!("{ddl}\n{}", read(&data.join("journal-beta.sql")));
    let gamma_sql = format!("{ddl}\n{}", read(&data.join("journal-gamma.sql")));

    // 저널 하나
    make_db(&work.join("alpha.db"), &alpha_sql);
    make_db(&work.join("beta.db"), &beta_sql);
    make_db(&work.join("공백 있는 이름.db"), &gamma_sql);

    // 프로젝트들의 폴더
    let projects = work.join("projects");
    project(&projects, "alpha", &alpha_sql);
    project(&projects, "beta", &beta_sql);
    project(&projects, "gamma", &gamma_sql);
    fs::create_dir_all(projects.join("notes")).unwrap();
    fs::create_dir_all(projects.join("hollow").join(".factory")).unwrap();
    fs::write(projects.join("readme.txt"), "프로젝트가 아닌 파일\n").unwrap();

    fs::create_dir_all(work.join("projects-empty")).unwrap();
    project(&work.join("projects-one"), "solo", &gamma_sql);

    // 바깥 폴더 이름이 정리되는 경로를 시험하려고 한 겹 더 둔다
    project(&work.join("nest").join("deep"), "alpha", &alpha_sql);

    // 저널 하나가 깨진 프로젝트들
    let broken_root = work.join("projects-broken");
    project(&broken_root, "alpha", &alpha_sql);
    let junk = broken_root.join("zjunk").join(".factory");
    fs::create_dir_all(&junk).unwrap();
    fs::write(
        junk.join("journal.db"),
        "이것은 SQLite 파일이 아닙니다. ".repeat(50),
    )
    .unwrap();

    let nocol_root = work.join("projects-nocol");
    project(&nocol_root, "alpha", &alpha_sql);
    project(
        &nocol_root,
        "old",
        &ddl.replace("outcome     TEXT    NOT NULL DEFAULT '',\n", ""),
    );

    // 어긋난 저널들
    let broken = work.join("broken");
    fs::create_dir_all(&broken).unwrap();
    make_db(&broken.join("empty.db"), "");
    fs::write(
        broken.join("garbage.db"),
        "이것은 SQLite 파일이 아닙니다. ".repeat(50),
    )
    .unwrap();
    fs::create_dir_all(broken.join("dir.db")).unwrap();
    make_db(
        &broken.join("nocol.db"),
        &ddl.replace("outcome     TEXT    NOT NULL DEFAULT '',\n", ""),
    );
    make_db(
        &broken.join("no-reminded.db"),
        &ddl.replace("reminded_at INTEGER NOT NULL DEFAULT 0,\n", ""),
    );
    make_db(
        &broken.join("text-attempts.db"),
        &ddl.replace("attempts    INTEGER", "attempts    TEXT   "),
    );
    make_db(
        &broken.join("text-started.db"),
        &ddl.replace(
            "started_at  INTEGER NOT NULL,\n\tended_at",
            "started_at  TEXT    NOT NULL,\n\tended_at",
        ),
    );
    make_db(
        &broken.join("no-steps.db"),
        &format!("{ddl}\nDROP TABLE steps;\n"),
    );
    make_db(
        &broken.join("no-context.db"),
        &format!("{ddl}\nDROP TABLE context_pages;\n"),
    );
    make_db(
        &broken.join("extra.db"),
        &format!("{ddl}\nALTER TABLE runs ADD COLUMN labeled_at INTEGER;\nALTER TABLE runs ADD COLUMN note TEXT;\nALTER TABLE checks ADD COLUMN owner TEXT;\n"),
    );
    // 값이 어긋난 저널: 시각 칸의 글자, 음수와 아주 큰 시각, 키가 NULL인 행
    make_db(
        &broken.join("weird.db"),
        &format!(
            "{ddl}
INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome, attempts, settled_at, settled) VALUES
  (1, 'W-1', 'w', 1780000000000, 'oops', 'published', 'x', 1780003600000, 'merged'),
  (2, 'W-2', 'w', -86400000, 0, 'published', 1, 0, ''),
  (3, 'W-3', 'w', 9000000000000000, NULL, '', 2, 0, '');
INSERT INTO steps (id, run_id, attempt, name, ok, detail, started_at, ended_at) VALUES
  (1, 1, 1, 'agent', 1, '', 1780000000000, 1780000001000);
INSERT INTO checks (name, task_id, created_at) VALUES (NULL, 'W-1', 1780000000000);
"
        ),
    );
    // 시각 칸이 문자열이라 묶기 시험에 쓴다
    make_db(
        &broken.join("text-times.db"),
        &format!(
            "{ddl}
INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome, attempts, settled_at) VALUES
  (1, 'X-1', 'x', 1780000000000, 1780000100000, 'published', 1, 1780003600000),
  (2, 'X-2', 'x', '2026-12-01', 1780000100000, 'published', 1, 'later');
"
        ),
    );
    // 같은 key의 행이 여럿인 표(속성마다 가장 큰 값)
    make_db(
        &broken.join("dup-keys.db"),
        &format!(
            "{ddl}
CREATE TABLE multi (id INTEGER, grp TEXT, v INTEGER, at INTEGER);
INSERT INTO multi VALUES (1, 'a', 5, 1780000000000), (1, 'b', 7, 1780000100000), (2, 'a', 1, 0), (3, NULL, NULL, NULL);
"
        ),
    );
}

/// 이 크레이트의 실행 파일 경로.
pub fn new_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ontology"))
}
