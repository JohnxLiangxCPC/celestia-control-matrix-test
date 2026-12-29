//! Operator-reviewed mapping. Advertisements never add a destination.
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct Registration {
    pub id: String,
    pub version: String,
    pub skills: BTreeSet<String>,
    pub backend: String,
    pub credential_ref: String,
    pub public_url: String,
}

impl Registration {
    pub fn verify(&self, card: &Value) -> bool {
        !self.skills.is_empty()
            && self.backend.starts_with("https://")
            && self.credential_ref.starts_with("vault://")
            && self.public_url.starts_with("https://")
            && self.public_url != self.backend
            && card["version"] == self.version
            && card["supportedInterfaces"]
                .as_array()
                .is_some_and(|entries| {
                    entries.iter().any(|i| {
                        i["protocolBinding"] == "JSONRPC"
                            && i["protocolVersion"] == "1.0"
                            && i["url"] == self.backend
                    })
                })
            && card["skills"].as_array().is_some_and(|items| {
                self.skills
                    .iter()
                    .all(|id| items.iter().any(|s| s["id"] == *id))
            })
    }

    pub fn public_card(&self, authorized: &BTreeSet<String>) -> Option<Value> {
        if !authorized.contains(&self.id) {
            return None;
        }
        let skills: Vec<_> = self
            .skills
            .iter()
            .map(|id| json!({"id":id,"name":id,"description":id,"tags":[id]}))
            .collect();
        Some(json!({
            "name":self.id,"description":self.id,"version":self.version,
            "supportedInterfaces":[{"url":self.public_url,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}],
            "capabilities":{},"defaultInputModes":["text/plain"],"defaultOutputModes":["text/plain"],
            "skills":skills
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_discovery_excludes_upstream_and_secret_fields() {
        let entry = Registration {
            id: "review".into(),
            version: "1".into(),
            skills: ["pr".into()].into(),
            backend: "https://private.invalid".into(),
            credential_ref: "vault://private".into(),
            public_url: "https://gateway.invalid/a2a/review".into(),
        };
        let mut card = json!({"version":"1","skills":[{"id":"pr"}],"supportedInterfaces":[{"url":"https://private.invalid","protocolBinding":"JSONRPC","protocolVersion":"1.0"}]});
        assert!(entry.verify(&card));
        card["supportedInterfaces"][0]["url"] = json!("https://new.invalid");
        assert!(!entry.verify(&card));
        assert!(entry.public_card(&Default::default()).is_none());
        let public = entry.public_card(&["review".into()].into()).unwrap();
        assert!(!public.to_string().contains("private"));
    }
}
