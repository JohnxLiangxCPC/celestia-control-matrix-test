//! Drafts are local edits. Only the versioned envelope may be installed by a node.
use crate::{Policy, Scope, V1};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub adapter: String,
    pub secret_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: String,
    pub model: String,
    pub rate_id: String,
    pub priority: u16,
    pub weight: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub name: String,
    pub backend: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub scope: Scope,
    pub providers: BTreeMap<String, Provider>,
    pub routes: BTreeMap<String, Vec<Target>>,
    pub fallbacks: BTreeMap<String, String>,
    pub tools: Vec<Binding>,
    pub agents: Vec<Binding>,
    pub policies: Vec<Policy>,
    pub nodes: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub scope: Scope,
    pub adapters: BTreeSet<String>,
    pub bindings: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub schema_version: V1,
    pub revision: u64,
    pub expires_at: u64,
    pub payload: Draft,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub revision: Revision,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acknowledgement {
    pub node_id: String,
    pub revision: u64,
    pub digest: String,
    pub accepted: bool,
    pub reason: Option<String>,
}
