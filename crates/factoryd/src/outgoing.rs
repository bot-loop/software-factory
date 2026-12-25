//! 데몬 밖으로 나가는 JSON의 입구. MCP 결과와 훅 응답은 [`Outgoing`]으로만 만든다.

use redact::Redactor;
use serde_json::{Map, Value};

/// 가린 JSON. 필드가 비공개라 [`Outgoing::new`]를 거치지 않고는 만들 수 없다.
///
/// 순서는 가리기, 자르기, 직렬화다. 자른 뒤에 가리면 앞부분만 남은 비밀값을 찾지 못하고,
/// 직렬화한 뒤에 가리면 이스케이프된 값을 놓친다.
#[derive(Debug, Clone, PartialEq)]
pub struct Outgoing(Value);

impl Outgoing {
    /// 문자열과 객체 키를 모두 가린다.
    pub fn new(redactor: &Redactor, value: Value) -> Outgoing {
        Outgoing(mask(redactor, value))
    }

    /// 객체의 `key`를 `max_chars`자까지로 줄이고 줄였는지를 `truncated`에 적는다.
    /// 글은 줄, 목록은 원소 경계에서 자른다. 첫 줄부터 넘으면 글자에서 자른다. 목록의 길이는 JSON으로 적은 길이다.
    pub fn cut(mut self, key: &str, max_chars: usize) -> Outgoing {
        if let Value::Object(map) = &mut self.0 {
            let cut = match map.get_mut(key) {
                Some(Value::String(s)) => cut_text(s, max_chars),
                Some(Value::Array(items)) => cut_list(items, max_chars),
                _ => false,
            };
            map.insert("truncated".to_string(), Value::Bool(cut));
        }
        self
    }

    pub fn into_value(self) -> Value {
        self.0
    }
}

fn mask(redactor: &Redactor, value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(redactor.text(&s)),
        Value::Array(items) => items.into_iter().map(|v| mask(redactor, v)).collect(),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, v) in map {
                let mut key = redactor.text(&key);
                // 가리면 같아지는 키가 서로를 지우지 않게 한다
                while out.contains_key(&key) {
                    key.push('*');
                }
                out.insert(key, mask(redactor, v));
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn cut_text(s: &mut String, max_chars: usize) -> bool {
    let Some((end, _)) = s.char_indices().nth(max_chars) else {
        return false;
    };
    let line_end = s[..end].rfind('\n').map(|at| at + 1);
    s.truncate(line_end.unwrap_or(end));
    true
}

fn cut_list(items: &mut Vec<Value>, max_chars: usize) -> bool {
    let mut used = 0;
    let keep = items
        .iter()
        .take_while(|v| {
            used += v.to_string().chars().count();
            used <= max_chars
        })
        .count();
    let cut = keep < items.len();
    items.truncate(keep);
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SECRET: &str = "planted-\"secret\"-value";

    fn redactor() -> Redactor {
        Redactor::new([SECRET])
    }

    #[test]
    fn masks_strings_and_keys_at_any_depth() {
        let out = Outgoing::new(
            &redactor(),
            json!({"a": [{"b": format!("x {SECRET} y")}], SECRET: 1, "n": 7}),
        )
        .into_value();
        assert_eq!(out, json!({"a": [{"b": "x *** y"}], "***": 1, "n": 7}));
    }

    #[test]
    fn masked_keys_do_not_replace_each_other() {
        let out = Outgoing::new(&redactor(), json!({SECRET: 1, "***": 2})).into_value();
        assert_eq!(out.as_object().unwrap().len(), 2, "{out}");
    }

    /// 값이 자르는 자리에 걸쳐도 앞부분이 남지 않는다.
    #[test]
    fn masks_before_cutting() {
        for max in 1..SECRET.len() + 4 {
            let text = json!({"output": format!("ab {SECRET}")});
            let list = json!({"output": [format!("ab {SECRET}")]});
            for value in [text, list] {
                let out = Outgoing::new(&redactor(), value)
                    .cut("output", max)
                    .into_value()
                    .to_string();
                assert!(!out.contains("pl"), "{max}: {out}");
            }
        }
    }

    #[test]
    fn cuts_at_lines_and_items() {
        let cut = |v: Value, max| {
            Outgoing::new(&redactor(), json!({ "output": v }))
                .cut("output", max)
                .into_value()
        };
        let text = "가나\n다라\n마바\n";
        assert_eq!(
            cut(json!(text), 9),
            json!({"output": text, "truncated": false})
        );
        assert_eq!(
            cut(json!(text), 8),
            json!({"output": "가나\n다라\n", "truncated": true})
        );
        assert_eq!(
            cut(json!("가나다"), 2),
            json!({"output": "가나", "truncated": true})
        );
        assert_eq!(
            cut(json!([11, 22, 33]), 6),
            json!({"output": [11, 22, 33], "truncated": false})
        );
        assert_eq!(
            cut(json!([11, 22, 33]), 5),
            json!({"output": [11, 22], "truncated": true})
        );
    }
}
