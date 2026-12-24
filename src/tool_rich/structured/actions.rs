use super::{CELL_BYTES, ROWS, Structured, Value, bounded};

pub(super) fn read(name: &str, details: &Value) -> Option<Structured> {
    let mut rows = Vec::new();
    if name == "bash" || name == "powershell" {
        let commands = details["toolCommands"].as_array()?;
        for cmd in commands.iter().take(64) {
            if cmd["mode"] == "execute"
                && let Some(name) = cmd["tool"].as_str()
            {
                append(&mut rows, name, &cmd["inner"], cmd["exitCode"] == 0);
                if rows.len() > ROWS {
                    break;
                }
            }
        }
    } else if matches!(name, "debug" | "ast_edit") {
        append(&mut rows, name, details, true);
    }
    if rows.is_empty() {
        return None;
    }
    let clipped = rows.len() > ROWS;
    rows.truncate(ROWS);
    Some(Structured::Table {
        headings: vec!["Operation".into(), "Result".into(), "Details".into()],
        rows,
        clipped,
    })
}

fn append(rows: &mut Vec<Vec<String>>, name: &str, data: &Value, ok: bool) {
    let field = |v: &Value| bounded(v, CELL_BYTES);
    match name {
        "debug" if data["snapshot"].is_object() => {
            let snap = &data["snapshot"];
            let mut location = field(&snap["source"]["path"]);
            if let Some(line) = snap["line"].as_u64()
                && !location.is_empty()
            {
                location.push_str(&format!(":{line}"));
                if let Some(column) = snap["column"].as_u64() {
                    location.push_str(&format!(":{column}"));
                }
            }
            let status = if ok && data["success"] != false {
                field(&snap["status"])
            } else {
                "Failed".into()
            };
            rows.push(vec![
                format!("Debug · {}", field(&data["action"])),
                status,
                location,
            ]);
            if snap["frameName"].is_string() || snap["stopReason"].is_string() {
                rows.push(vec![
                    field(&snap["adapter"]),
                    field(&snap["stopReason"]),
                    field(&snap["frameName"]),
                ]);
            }
        }
        "ast_edit" if data["totalReplacements"].is_u64() => {
            let state = if !ok {
                "Failed"
            } else if data["totalReplacements"] == 0 {
                "No matches"
            } else if data["applied"] == true {
                "Applied"
            } else {
                "Proposed"
            };
            let count = data["totalReplacements"].as_u64().unwrap();
            let files = data["filesTouched"].as_u64().unwrap_or_default();
            rows.push(vec![
                "AST edit".into(),
                state.into(),
                format!("{count} replacements · {files} files"),
            ]);
        }
        "resolve" | "reject" if data["sourceToolName"] == "ast_edit" => {
            let state = match data["action"].as_str() {
                _ if !ok => "Failed",
                Some("discard") => "Discarded",
                Some("apply") if data["sourceResultDetails"]["applied"] == true => "Applied",
                _ => return,
            };
            rows.push(vec![
                field(&data["label"]),
                state.into(),
                field(&data["reason"]),
            ]);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_dispatches_distinguish_staged_failed_and_discarded_changes() {
        let details = json!({"toolCommands":[
            {"mode":"execute","tool":"ast_edit","exitCode":0,"inner":{"totalReplacements":3,"filesTouched":2,"applied":false}},
            {"mode":"execute","tool":"resolve","exitCode":1,"inner":{"action":"apply","sourceToolName":"ast_edit","sourceResultDetails":{"applied":true}}},
            {"mode":"execute","tool":"reject","exitCode":0,"inner":{"action":"discard","sourceToolName":"ast_edit"}},
            {"mode":"execute","tool":"debug","exitCode":0,"inner":{"action":"pause","snapshot":{"status":"stopped","source":{"path":"src/main.rs"},"line":8,"column":4}}}
        ]});
        let Some(Structured::Table { rows, .. }) = read("bash", &details) else {
            panic!()
        };
        assert_eq!(rows[0][1], "Proposed");
        assert_eq!(rows[1][1], "Failed");
        assert_eq!(rows[2][1], "Discarded");
        assert_eq!(rows[3][2], "src/main.rs:8:4");
    }
}
