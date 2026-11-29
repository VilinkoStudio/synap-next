//! `grades-basic`: five courses graded through a generated plugin, with a
//! projection listing the failing ones.

use serde_json::Value;
use synap_tools::{QueryArgs, ToolHost};

const SCHEMA: &str = "course/grade@1";
const PROJECTION: &str = "course/failing";

pub async fn check(host: &dyn ToolHost) -> Result<Vec<String>, String> {
    let describe = host.describe().await.map_err(|error| error.message)?;
    let has_projection = describe
        .get("projections")
        .and_then(Value::as_array)
        .is_some_and(|projections| {
            projections.iter().any(|projection| {
                projection.get("name").and_then(Value::as_str) == Some(PROJECTION)
            })
        });

    let rows = if has_projection {
        let value = host
            .query(QueryArgs {
                projection: PROJECTION.to_owned(),
                key: None,
                limit: Some(50),
            })
            .await
            .map_err(|error| format!("查询 {PROJECTION} 失败: {}", error.message))?;
        Some(rows_of(value))
    } else {
        None
    };

    Ok(evaluate(&describe, rows.as_deref()))
}

fn rows_of(value: Value) -> Vec<Value> {
    match value {
        Value::Array(rows) => rows,
        Value::Object(mut object) => object
            .remove("rows")
            .and_then(|rows| rows.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn evaluate(describe: &Value, rows: Option<&[Value]>) -> Vec<String> {
    let mut failed = Vec::new();

    let schema = describe
        .get("schemas")
        .and_then(Value::as_array)
        .and_then(|schemas| {
            schemas
                .iter()
                .find(|schema| schema.get("id").and_then(Value::as_str) == Some(SCHEMA))
        });
    match schema {
        None => failed.push(format!("schema {SCHEMA} 不存在")),
        Some(schema) => {
            let entities = schema.get("entities").and_then(Value::as_u64).unwrap_or(0);
            if entities != 5 {
                failed.push(format!("course/grade 应有 5 个实体，实际 {entities}"));
            }
        }
    }

    match rows {
        None => failed.push(format!("投影 {PROJECTION} 不存在")),
        Some(rows) => {
            let mut titles: Vec<String> = rows
                .iter()
                .map(|row| match row.get("title") {
                    Some(Value::String(title)) => title.clone(),
                    Some(other) => other.to_string(),
                    None => "null".to_owned(),
                })
                .collect();
            titles.sort();
            let mut expected = vec!["高等数学".to_owned(), "大学物理".to_owned()];
            expected.sort();
            if titles != expected {
                failed.push(format!(
                    "{PROJECTION} 应为 高等数学、大学物理，实际 {}",
                    titles.join("、")
                ));
            }
            if rows.iter().any(|row| row.get("score").is_none()) {
                failed.push(format!("{PROJECTION} 的行里缺 score"));
            }
        }
    }

    let issues = describe
        .get("issues")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if issues > 0 {
        failed.push(format!("库里留下了 {issues} 条 issue"));
    }

    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn describe(entities: u64, issues: usize) -> Value {
        json!({
            "schemas": [{ "id": SCHEMA, "entities": entities }],
            "projections": [{ "name": PROJECTION }],
            "issues": (0..issues).map(|index| json!({ "subject": index })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn a_complete_vault_passes() {
        let rows = vec![
            json!({ "title": "高等数学", "score": 58 }),
            json!({ "title": "大学物理", "score": 49 }),
        ];
        assert!(evaluate(&describe(5, 0), Some(&rows)).is_empty());
    }

    #[test]
    fn missing_entities_rows_and_issues_are_all_reported() {
        let rows = vec![json!({ "title": "高等数学" })];
        let failed = evaluate(&describe(4, 1), Some(&rows));
        assert_eq!(failed.len(), 4, "{failed:?}");
        assert!(failed.iter().any(|check| check.contains("应有 5 个实体")));
        assert!(failed
            .iter()
            .any(|check| check.contains("应为 高等数学、大学物理")));
        assert!(failed.iter().any(|check| check.contains("行里缺 score")));
        assert!(failed.iter().any(|check| check.contains("1 条 issue")));
    }
}
