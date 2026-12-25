//! `projects_dir` 아래의 프로젝트와 설정에 적은 폴더.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub journal: PathBuf,
}

/// 저널이 있는 프로젝트를 이름순으로 찾는다. `ontology -C`와 같은 규칙이고 `factory.yaml`은 읽지 않는다.
/// 폴더는 도는 중에 생기므로 쓸 때마다 다시 부른다. 이름이 UTF-8이 아닌 폴더는 설정에 적을 수 없어 뺀다.
pub fn find(projects_dir: &Path) -> io::Result<Vec<Project>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(projects_dir)? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        let journal = journal_path(projects_dir, &name);
        if journal.is_file() {
            out.push(Project { name, journal });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn journal_path(projects_dir: &Path, name: &str) -> PathBuf {
    projects_dir.join(name).join(".factory").join("journal.db")
}

/// 설정에 적은 폴더와 파일이 있는지 본다. 저널은 아직 없어도 된다.
pub fn require_paths(cfg: &Config) -> Result<(), ConfigError> {
    let need = |key, path: PathBuf, ok: fn(&Path) -> bool| {
        if ok(&path) {
            Ok(())
        } else {
            Err(ConfigError::NotFound { key, path })
        }
    };
    need("projects_dir", cfg.projects_dir.clone(), Path::is_dir)?;
    need("schema", cfg.schema.clone(), Path::is_file)?;
    need("wiki", cfg.wiki.clone(), Path::is_dir)?;
    need("home", cfg.projects_dir.join(&cfg.home), Path::is_dir)?;
    for name in cfg.checkouts.keys() {
        need("checkouts", cfg.projects_dir.join(name), Path::is_dir)?;
    }
    Ok(())
}
