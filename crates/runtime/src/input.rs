//! Content checks run locally. Only a bounded rule code may cross the control boundary.
use crate::ports::Scope;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Credential,
    Email,
    Mobile,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    org_id: String,
    project_id: String,
    #[serde(default)]
    email: bool,
    #[serde(default)]
    mobile: bool,
}
#[derive(Debug)]
pub struct InvalidPolicy;

pub fn inspect(scope: &Scope, input: &Value) -> Result<Option<Rule>, InvalidPolicy> {
    static RULES: OnceLock<Option<Vec<Policy>>> = OnceLock::new();
    let rules = RULES
        .get_or_init(|| {
            let Some(path) = std::env::var_os("CELESTIA_INPUT_RULES") else {
                return Some(vec![]);
            };
            let raw = std::fs::read(path).ok()?;
            let config: Vec<Policy> = serde_json::from_slice(&raw).ok()?;
            let mut seen = std::collections::BTreeSet::new();
            for p in &config {
                if p.org_id.is_empty()
                    || p.project_id.is_empty()
                    || !seen.insert((&p.org_id, &p.project_id))
                {
                    return None;
                }
            }
            Some(config)
        })
        .as_ref()
        .ok_or(InvalidPolicy)?;
    Ok(screen(rules, scope, input))
}
fn screen(rules: &[Policy], scope: &Scope, input: &Value) -> Option<Rule> {
    let policy = rules
        .iter()
        .find(|r| r.org_id == scope.org_id && r.project_id == scope.project_id);
    visit(input, policy, 0)
}

fn visit(v: &Value, policy: Option<&Policy>, nested: u8) -> Option<Rule> {
    match v {
        Value::Array(items) => items.iter().find_map(|v| visit(v, policy, nested)),
        Value::Object(fields) => fields.iter().find_map(|(name, value)| {
            detect(name, policy).or_else(|| visit(value, policy, nested))
        }),
        Value::String(raw) => detect(raw, policy).or_else(|| {
            if nested < 2 && raw.trim_start().starts_with(['{', '[']) {
                serde_json::from_str::<Value>(raw)
                    .ok()
                    .and_then(|v| visit(&v, policy, nested + 1))
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn detect(raw: &str, policy: Option<&Policy>) -> Option<Rule> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("-----begin ") && lower.contains("private key-----") {
        return Some(Rule::Credential);
    }
    for (marker, min) in [
        ("sk-", 20),
        ("ghp_", 30),
        ("github_pat_", 30),
        ("bearer ", 20),
        ("ct.", 160),
    ] {
        for (pos, _) in lower.match_indices(marker) {
            if pos > 0 && raw.as_bytes()[pos - 1].is_ascii_alphanumeric() {
                continue;
            }
            let key = &raw[pos + marker.len()..];
            let len = key
                .bytes()
                .take_while(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/')
                })
                .take(min)
                .count();
            if len == min
                && (marker != "ct." || key.bytes().take(160).filter(|b| *b == b'.').count() >= 3)
            {
                return Some(Rule::Credential);
            }
        }
    }
    let policy = policy?;
    for word in raw.split(|c: char| !c.is_ascii_alphanumeric() && !"+._@-".contains(c)) {
        let word = word.trim_matches('.');
        if policy.email
            && let Some((local, host)) = word.split_once('@')
            && !local.is_empty()
            && host.contains('.')
            && host
                .split('.')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return Some(Rule::Email);
        }
        if policy.mobile {
            let digits = word.replace('-', "");
            if let Some(rest) = digits
                .strip_prefix("09")
                .or_else(|| digits.strip_prefix("+8869"))
                && rest.len() == 8
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                return Some(Rule::Mobile);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn scope_and_false_positives() {
        let policies = vec![Policy {
            org_id: "a".into(),
            project_id: "x".into(),
            email: true,
            mobile: true,
        }];
        let mut scope = Scope {
            org_id: "a".into(),
            project_id: "x".into(),
        };
        for (text, expected) in [
            ("mail user@example.invalid", Some(Rule::Email)),
            ("tel 0912-345-678", Some(Rule::Mobile)),
            ("sk-example @review #09", None),
        ] {
            assert_eq!(
                screen(
                    &policies,
                    &scope,
                    &json!({"arguments":json!({"text":text}).to_string()})
                ),
                expected
            );
        }
        scope.project_id = "y".into();
        assert_eq!(
            screen(&policies, &scope, &json!("user@example.invalid")),
            None
        );
        assert_eq!(
            screen(&policies, &scope, &json!(format!("sk-{}", "x".repeat(26)))),
            Some(Rule::Credential)
        );
    }
}
