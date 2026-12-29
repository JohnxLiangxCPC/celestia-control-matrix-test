//! Stateless JSON-RPC messages after HTTP authentication and namespace resolution.
use crate::catalog::{Catalog, Tool, VERSION};
use gateway_contracts::ExecutionContext;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub struct Access<'a> {
    pub context: &'a ExecutionContext,
    pub tools: &'a BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Version,
    Invalid,
    Denied,
    Conflict,
    Unknown,
    Unavailable,
}

pub struct Request<'a> {
    pub method: &'a str,
    pub name: Option<&'a str>,
    pub message: &'a Value,
}

impl Request<'_> {
    pub fn validate(&self) -> Result<(), Error> {
        let msg = self.message;
        let params = &msg["params"];
        let meta = &params["_meta"];
        if msg["jsonrpc"] != "2.0"
            || !(msg["id"].is_string() || msg["id"].is_i64())
            || msg["method"] != self.method
            || !meta["io.modelcontextprotocol/clientCapabilities"].is_object()
        {
            return Err(Error::Invalid);
        }
        if meta["io.modelcontextprotocol/protocolVersion"] != VERSION {
            return Err(Error::Version);
        }
        match self.method {
            "tools/call" if self.name.is_some() && self.name == params["name"].as_str() => Ok(()),
            "tools/list" | "server/discover" if self.name.is_none() => Ok(()),
            _ => Err(Error::Invalid),
        }
    }

    pub fn reply(&self, result: Value) -> Value {
        json!({"jsonrpc":"2.0","id":self.message["id"],"result":result})
    }
}

impl Catalog {
    pub(crate) fn check(&self, access: &Access<'_>) -> Result<(), Error> {
        if access.context.scope != self.scope
            || access.context.policy_revision != self.revision
            || access.context.principal_id.is_empty()
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub fn query(&self, access: &Access<'_>, req: &Request<'_>) -> Result<Value, Error> {
        req.validate()?;
        self.check(access)?;
        let result = match req.method {
            "server/discover" => {
                json!({"supportedVersions":[VERSION],"capabilities":{"tools":{}},"cacheScope":"private","ttlMs":0,"resultType":"complete"})
            }
            "tools/list" => {
                if req.message["params"].get("cursor").is_some() {
                    return Err(Error::Invalid);
                }
                let tools: Vec<_> = self
                    .tools
                    .iter()
                    .filter(|(name, _)| access.tools.contains(*name))
                    .map(|(name, Tool { input, .. })| json!({"name":name,"inputSchema":input}))
                    .collect();
                json!({"tools":tools,"cacheScope":"private","ttlMs":0,"resultType":"complete"})
            }
            _ => return Err(Error::Invalid),
        };
        Ok(req.reply(result))
    }
}
