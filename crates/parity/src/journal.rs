//! 두 구현이 남긴 저널을 표마다 견준다.
//!
//! 저널은 사본을 읽는다. 돌릴 때마다 달라지는 값은 `NORMALIZED`에 적은 열뿐이고, 그 밖의 열은 줄 수와 순서까지 같아야 한다.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use ::journal::{Cell, Reader, Table};

use crate::pair::Difference;

/// 견주는 표다. 실행의 기록 전부다.
pub const TABLES: [&str; 6] = [
    "runs",
    "steps",
    "context_pages",
    "findings",
    "checks",
    "shadow_merges",
];

/// 돌릴 때마다 달라지는 열을 견주는 방법이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// 적히지 않음, 0, 0이 아닌 수로만 가른다
    Time,
    /// 커밋의 트리 해시, 부모, 글로 바꿔 견준다. 커밋 시각이 들어 있어 해시는 달라진다
    Commit,
    /// 같은 커밋에서 빌드했는지 본다. Go는 커밋, Rust는 `rs-커밋`이다
    Version,
}

/// 글자 그대로 견주지 않는 열이다. 여기 없는 열은 모두 그대로 견준다.
pub const NORMALIZED: &[(&str, &str, How)] = &[
    ("runs", "started_at", How::Time),
    ("runs", "ended_at", How::Time),
    ("runs", "reminded_at", How::Time),
    ("runs", "settled_at", How::Time),
    ("runs", "reverted_at", How::Time),
    ("runs", "merged_at", How::Time),
    ("runs", "pushed_sha", How::Commit),
    ("runs", "factory_version", How::Version),
    ("steps", "started_at", How::Time),
    ("steps", "ended_at", How::Time),
    ("context_pages", "started_at", How::Time),
    ("findings", "created_at", How::Time),
    ("checks", "created_at", How::Time),
    ("shadow_merges", "created_at", How::Time),
];

/// 목록에 적어도 달라질 수 없는 열이다.
const FIXED: [&str; 2] = ["outcome", "cause"];
/// 이 원인으로 멈춘 실행의 기록은 어느 열도 달라질 수 없다.
const GUARDS: [&str; 2] = ["protected_path", "secret_leak"];

/// 어느 구현이 쓴 저널인지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Go,
    Rust,
}

/// 저널 하나에서 읽은 표들이다.
#[derive(Clone, Debug, PartialEq)]
pub struct Dump {
    side: Side,
    tables: BTreeMap<&'static str, Table>,
}

impl Dump {
    /// 저널의 사본에서 표를 모두 읽는다. `commit`은 커밋 해시를 트리 해시, 부모, 글로 바꾼다.
    pub fn read(
        path: &Path,
        side: Side,
        commit: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Dump, String> {
        let copy = Copied::of(path)?;
        let reader = Reader::open(&copy.0.join("journal.db")).map_err(|e| e.to_string())?;
        let mut tables = BTreeMap::new();
        for name in TABLES {
            let mut table = reader.table(name).map_err(|e| e.to_string())?;
            in_order(name, &table)?;
            if name == "context_pages" {
                used_first(&mut table);
            }
            for (i, column) in table.columns.iter().enumerate() {
                let Some(how) = how(name, column) else {
                    continue;
                };
                for row in &mut table.rows {
                    row[i] = normal(how, side, &row[i], &commit)?;
                }
            }
            tables.insert(name, table);
        }
        Ok(Dump { side, tables })
    }

    /// 표들의 줄 수를 더한 것이다. 견준 것이 있는지 보는 데 쓴다.
    pub fn rows(&self) -> usize {
        self.tables.values().map(|t| t.rows.len()).sum()
    }

    /// 보호 경로나 비밀값으로 멈춘 실행이 있는지다.
    pub fn guarded(&self) -> bool {
        let runs = &self.tables["runs"];
        let cause = runs.columns.iter().position(|c| c == "cause");
        let guard = |cell: &Cell| matches!(cell, Cell::Text(t) if GUARDS.contains(&t.as_str()));
        cause.is_some_and(|i| runs.rows.iter().any(|row| guard(&row[i])))
    }
}

fn how(table: &str, column: &str) -> Option<How> {
    let mut listed = NORMALIZED.iter();
    let found = listed.find(|(t, c, _)| (*t, *c) == (table, column));
    found.map(|(_, _, how)| *how)
}

fn normal(
    how: How,
    side: Side,
    cell: &Cell,
    commit: impl Fn(&str) -> Result<String, String>,
) -> Result<Cell, String> {
    let marked = |text: &str| Ok(Cell::Text(format!("<{text}>")));
    match (how, cell) {
        (How::Time, Cell::Int(at)) if *at != 0 => marked("시각"),
        (How::Commit, Cell::Text(sha)) if !sha.is_empty() => commit(sha).map(Cell::Text),
        (How::Version, Cell::Text(version)) => {
            let commit = built_from(side, version);
            commit.map_or_else(|| marked("버전이 아님"), |v| Ok(Cell::Text(v.into())))
        }
        (_, cell) => Ok(cell.clone()),
    }
}

/// 넣은 페이지와 뺀 페이지 가운데 어느 쪽을 먼저 적는지는 Go에서 돌릴 때마다 다르다(맵을 도는 순서).
/// 실행마다 넣은 것을 앞에 두고, `id`는 자리를 따라 다시 붙인다. 같은 쪽 안의 순서는 그대로 견준다.
fn used_first(table: &mut Table) {
    let column = |name| table.columns.iter().position(|c| c == name);
    let (Some(id), Some(run), Some(dropped)) = (column("id"), column("run_id"), column("dropped"))
    else {
        return; // 열이 다른 표는 `compare`가 알린다
    };
    let ids: Vec<Cell> = table.rows.iter().map(|row| row[id].clone()).collect();
    let number = |cell: &Cell| match cell {
        Cell::Int(n) => *n,
        _ => i64::MAX,
    };
    table
        .rows
        .sort_by_key(|row| (number(&row[run]), number(&row[dropped])));
    for (row, n) in table.rows.iter_mut().zip(ids) {
        row[id] = n;
    }
}

/// `factory_version`에 적힌 커밋이다. 그 구현이 적는 꼴이 아니면 없다.
/// 작업 트리가 더러웠는지는 두 바이너리를 빌드한 때마다 달라 뗀다.
pub fn built_from(side: Side, version: &str) -> Option<&str> {
    let version = match side {
        Side::Go => version,
        Side::Rust => version.strip_prefix("rs-")?,
    };
    let commit = version.trim_end_matches("-dirty");
    (!commit.is_empty() && !commit.starts_with("rs-")).then_some(commit)
}

/// 시작이 끝보다 늦은 줄이 있으면 오류다. 시각은 지운 뒤에 견주므로 여기서 본다.
fn in_order(name: &str, table: &Table) -> Result<(), String> {
    let column = |name| table.columns.iter().position(|c| c == name);
    let (Some(start), Some(end)) = (column("started_at"), column("ended_at")) else {
        return Ok(());
    };
    for (row, n) in table.rows.iter().zip(1..) {
        if let (Cell::Int(start), Cell::Int(end)) = (&row[start], &row[end]) {
            // 0은 적히지 않은 때라 `NORMALIZED`가 가른다
            if start > end && *end != 0 {
                return Err(format!("{name} {n}번째 줄의 시작이 끝보다 늦음"));
            }
        }
    }
    Ok(())
}

/// 두 저널에서 다른 자리다. 줄 수가 다르면 그 표는 줄 수만 알린다.
pub fn compare(case: &str, go: &Dump, rust: &Dump) -> Vec<Difference> {
    assert_eq!((go.side, rust.side), (Side::Go, Side::Rust));
    let mut out = Vec::new();
    let guarded = go.guarded() || rust.guarded();
    let mut add = |place: String, go: String, rust: String, fixed| {
        let case = case.to_string();
        out.push(Difference {
            case,
            place,
            go,
            rust,
            fixed: fixed || guarded,
        });
    };
    for name in TABLES {
        let (a, b) = (&go.tables[name], &rust.tables[name]);
        if a.columns != b.columns {
            let (a, b) = (a.columns.join(", "), b.columns.join(", "));
            add(format!("{name}의 열"), a, b, true);
            continue;
        }
        if a.rows.len() != b.rows.len() {
            let lines = |t: &Table| format!("{}줄", t.rows.len());
            add(name.to_string(), lines(a), lines(b), name == "runs");
            continue;
        }
        for ((x, y), n) in a.rows.iter().zip(&b.rows).zip(1..) {
            for ((column, x), y) in a.columns.iter().zip(x).zip(y) {
                if x != y {
                    let fixed = FIXED.contains(&column.as_str());
                    add(format!("{name}.{column}[{n}]"), shown(x), shown(y), fixed);
                }
            }
        }
    }
    out
}

fn shown(cell: &Cell) -> String {
    match cell {
        Cell::Null => "NULL".into(),
        Cell::Int(n) => n.to_string(),
        Cell::Real(v) => format!("실수 {v}"),
        Cell::Text(text) => text.clone(),
        Cell::Blob(raw) => format!("바이트 {raw:?}"),
    }
}

/// 저널의 사본이 든 폴더. 버리면 지운다.
struct Copied(PathBuf);

impl Copied {
    fn of(path: &Path) -> Result<Copied, String> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = format!("parity-journal-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(dir);
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        fs::create_dir_all(&dir).map_err(failed)?;
        let copied = Copied(dir);
        // 닫히지 않은 저널이면 마지막 기록이 옆 파일에 있다
        for more in ["", "-wal"] {
            let mut from = path.as_os_str().to_os_string();
            from.push(more);
            let from = PathBuf::from(from);
            if more.is_empty() || from.exists() {
                let to = copied.0.join(format!("journal.db{more}"));
                fs::copy(&from, to).map_err(failed)?;
            }
        }
        Ok(copied)
    }
}

impl Drop for Copied {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0); // 임시 폴더라 남아도 견주기에 영향이 없다
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("parity-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }

        /// 표마다 한 줄이 든 저널을 만들고 `sql`을 더 돌린다.
        fn journal(&self, name: &str, sql: &str) -> PathBuf {
            let path = self.0.join(name);
            let _ = fs::remove_file(&path); // 앞 사례가 만든 것
            let conn = Connection::open(&path).unwrap();
            let schema = include_str!("../../../testdata/journal/go-schema.sql");
            conn.execute_batch(schema).unwrap();
            conn.execute_batch(ROWS).unwrap();
            conn.execute_batch(sql).unwrap();
            path
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const ROWS: &str = "
INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome, pushed_sha, factory_version)
  VALUES (1, 'R-1', '제목', 10, 20, 'published', 'aaa', 'c0');
INSERT INTO steps (id, run_id, attempt, name, ok, detail, started_at, ended_at)
  VALUES (1, 1, 1, 'agent', 1, '', 10, 20);
INSERT INTO context_pages (id, run_id, page, started_at) VALUES (1, 1, 'a.md', 10);
INSERT INTO findings (id, run_id, attempt, step, text, created_at) VALUES (1, 1, 1, 'review', 'x', 10);
INSERT INTO checks VALUES ('점검', 'T-1', 10);
INSERT INTO shadow_merges (run_id, risk, would_merge, created_at) VALUES (1, 'low', 1, 10);
";

    fn read(path: &Path, side: Side) -> Result<Dump, String> {
        Dump::read(path, side, |sha| Ok(format!("트리 {sha}")))
    }

    const RUST: &str = "UPDATE runs SET factory_version = 'rs-c0-dirty';";

    /// 표의 열마다 값 하나를 바꾼 저널을 주면 그 자리가 다르다고 답한다. 견주지 않는 열이 생기면 여기서 드러난다.
    #[test]
    fn comparison_notices_every_column() {
        let dir = Temp::new("columns");
        let go = read(&dir.journal("go.db", ""), Side::Go).unwrap();
        let same = read(&dir.journal("same.db", RUST), Side::Rust).unwrap();
        assert_eq!(compare("가", &go, &same), []);
        assert_eq!(go.rows(), TABLES.len());

        let mut seen = 0;
        for table in TABLES {
            for (i, column) in go.tables[table].columns.iter().enumerate() {
                // 시각은 없는 것(0)과 있는 것만 가르므로 0으로 바꾼다. 없던 시각은 생기게 한다
                let new = match (how(table, column), &go.tables[table].rows[0][i]) {
                    (Some(How::Time), Cell::Text(_)) => "0".to_string(),
                    (_, Cell::Null | Cell::Int(_)) => "777".into(),
                    _ => "'바뀐 값'".into(),
                };
                let set = format!(
                    "PRAGMA foreign_keys = OFF; {RUST} UPDATE {table} SET {column} = {new};"
                );
                let changed = read(&dir.journal("rust.db", &set), Side::Rust);
                let changed = changed.unwrap_or_else(|e| panic!("{table}.{column}: {e}"));
                let found = compare("가", &go, &changed);
                let places: Vec<&str> = found.iter().map(|d| d.place.as_str()).collect();
                assert_eq!(places, [format!("{table}.{column}[1]")]);
                assert_eq!(
                    found[0].fixed,
                    ["outcome", "cause"].contains(&column.as_str())
                );
                seen += 1;
            }
            let less = format!("PRAGMA foreign_keys = OFF; {RUST} DELETE FROM {table};");
            let less = read(&dir.journal("rust.db", &less), Side::Rust).unwrap();
            let found = compare("가", &go, &less);
            assert_eq!((found[0].place.as_str(), found.len()), (table, 1));
        }
        assert!(seen > 50, "열 {seen}개만 봤음");
        for (table, column, how) in NORMALIZED {
            // 있고 없음만 보는 방법을 시각이 아닌 열에 쓰면 값이 달라도 지나간다
            assert_eq!(
                *how == How::Time,
                column.ends_with("_at"),
                "{table}.{column}"
            );
            let columns = &go.tables[table].columns;
            assert!(
                columns.iter().any(|c| c == column),
                "없는 열 {table}.{column}"
            );
        }
    }

    #[test]
    fn a_guarded_run_has_no_allowed_columns() {
        let dir = Temp::new("guarded");
        for cause in GUARDS {
            let set = format!("UPDATE runs SET cause = '{cause}';");
            let go = read(&dir.journal("go.db", &set), Side::Go).unwrap();
            let set = format!("{set} {RUST} UPDATE runs SET detail = '다른 글';");
            let rust = read(&dir.journal("rust.db", &set), Side::Rust).unwrap();
            let found = compare("가", &go, &rust);
            assert!(found.len() == 1 && found[0].fixed, "{found:?}");
        }
    }

    /// 넣은 것과 뺀 것의 앞뒤만 지우고, 같은 쪽 안의 순서와 빠진 표시는 견준다.
    #[test]
    fn page_order_is_kept_within_a_side() {
        let dir = Temp::new("pages");
        let pages = |rows: &[(&str, i64)]| {
            let add = |(page, dropped): &(&str, i64)| {
                format!("INSERT INTO context_pages (run_id, page, dropped, started_at) VALUES (1, '{page}', {dropped}, 10);")
            };
            rows.iter().map(add).collect::<String>()
        };
        let go = pages(&[("뺌 1", 1), ("뺌 2", 1), ("b", 0), ("c", 0)]);
        let go = read(&dir.journal("go.db", &go), Side::Go).unwrap();
        for (rows, differs) in [
            ([("b", 0), ("c", 0), ("뺌 1", 1), ("뺌 2", 1)], 0),
            ([("c", 0), ("b", 0), ("뺌 1", 1), ("뺌 2", 1)], 2),
            ([("b", 0), ("c", 0), ("뺌 1", 0), ("뺌 2", 1)], 1),
        ] {
            let sql = format!("{RUST} {}", pages(&rows));
            let rust = read(&dir.journal("rust.db", &sql), Side::Rust).unwrap();
            let found = compare("가", &go, &rust);
            assert_eq!(found.len(), differs, "{rows:?}: {found:?}");
        }
    }

    #[test]
    fn a_record_that_ends_before_it_starts_is_refused() {
        let dir = Temp::new("order");
        let path = dir.journal("late.db", "UPDATE steps SET started_at = 21;");
        let why = read(&path, Side::Go).unwrap_err();
        assert!(why.contains("steps 1번째 줄"), "{why}");
    }

    #[test]
    fn the_version_tells_the_implementations_apart() {
        let dir = Temp::new("version");
        let go = read(&dir.journal("go.db", ""), Side::Go).unwrap();
        for version in ["c0", "rs-c1", "rs-", "rs-rs-c0", ""] {
            let set = format!("UPDATE runs SET factory_version = '{version}';");
            let rust = read(&dir.journal("rust.db", &set), Side::Rust).unwrap();
            assert_eq!(compare("가", &go, &rust).len(), 1, "{version}");
        }
    }
}
