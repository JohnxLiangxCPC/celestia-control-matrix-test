//! Offline verification for locally prepared migration drafts. No database or network.
use gateway_mcp::catalog::{Catalog, Effect, Tool, VERSION};
use gateway_runtime::{
    ports::{
        Scope,
        registry::{Draft, Node},
    },
    snapshot::{Inventory, validate},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeSet, io::Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    draft: Draft,
    inventory: Local,
    reads: Vec<Operation>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    scope: Scope,
    secrets: BTreeSet<String>,
    rates: BTreeSet<(String, String, String)>,
    backends: BTreeSet<String>,
    nodes: Vec<Supported>,
    destinations: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Supported {
    id: String,
    adapters: BTreeSet<String>,
    bindings: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    server: String,
    operation: String,
    destination: String,
    method: String,
    path: String,
    parameters: Value,
    input: Value,
}

pub fn check() -> Result<(), &'static str> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(4_194_305)
        .read_to_end(&mut raw)
        .map_err(|_| "input unavailable")?;
    if raw.len() > 4_194_304 {
        return Err("draft too large");
    }
    let Check {
        draft,
        inventory,
        reads,
    } = serde_json::from_slice(&raw).map_err(|_| "invalid draft shape")?;
    if draft.scope != inventory.scope {
        return Err("wrong scope");
    }
    let mut nodes = std::collections::BTreeMap::new();
    for n in inventory.nodes {
        let node = Node {
            id: n.id.clone(),
            scope: draft.scope.clone(),
            adapters: n.adapters,
            bindings: n.bindings,
        };
        if nodes.insert(n.id, node).is_some() {
            return Err("duplicate node");
        }
    }
    let inventory_data = Inventory {
        nodes,
        backends: inventory.backends,
        rates: inventory.rates,
        secrets: inventory.secrets,
    };
    validate(&draft, &inventory_data)?;
    let mut tools = Vec::new();
    for read in reads {
        let name = format!("{}__{}", read.server, read.operation);
        if read.method != "GET"
            || !read.path.starts_with('/')
            || !read.parameters.is_array()
            || !draft
                .tools
                .iter()
                .any(|b| b.name == name && b.backend == read.server && b.version == VERSION)
        {
            return Err("unbound operation");
        }
        tools.push(Tool {
            server: read.server,
            operation: read.operation,
            version: VERSION.into(),
            destination: read.destination,
            effect: Effect::Read,
            input: read.input,
        });
    }
    Catalog::build(draft.scope, 0, &inventory.destinations, tools)?;
    Ok(())
}
