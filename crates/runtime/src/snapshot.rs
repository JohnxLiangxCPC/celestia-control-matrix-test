//! Immutable per-request snapshots. Callers must authenticate the transport peer.
use gateway_contracts::registry::{Acknowledgement, Draft, Envelope, Node, Revision};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

#[derive(Default)]
pub struct Inventory {
    pub secrets: BTreeSet<String>,
    pub rates: BTreeSet<(String, String, String)>,
    pub backends: BTreeSet<String>,
    pub nodes: BTreeMap<String, Node>,
}

pub fn digest(revision: &Revision) -> String {
    let bytes = serde_json::to_vec(revision).expect("revision has only string map keys");
    format!("{:x}", Sha256::digest(bytes))
}

pub fn validate(draft: &Draft, inventory: &Inventory) -> Result<(), &'static str> {
    if draft.nodes.is_empty() {
        return Err("no target nodes");
    }
    for (name, provider) in &draft.providers {
        if name.is_empty()
            || !provider.secret_ref.starts_with("vault://")
            || !inventory.secrets.contains(&provider.secret_ref)
        {
            return Err("invalid provider reference");
        }
    }
    for (alias, targets) in &draft.routes {
        if alias.is_empty() || targets.is_empty() {
            return Err("empty route");
        }
        for t in targets {
            if t.weight == 0
                || !draft.providers.contains_key(&t.provider)
                || !inventory.rates.contains(&(
                    t.provider.clone(),
                    t.model.clone(),
                    t.rate_id.clone(),
                ))
            {
                return Err("invalid target or price");
            }
        }
    }
    let mut checked = BTreeSet::new();
    for start in draft.fallbacks.keys() {
        let mut current = start;
        let mut path = BTreeSet::new();
        loop {
            if !draft.routes.contains_key(current) {
                return Err("missing fallback route");
            }
            if checked.contains(current) {
                break;
            }
            if !path.insert(current) {
                return Err("fallback cycle");
            }
            let Some(next) = draft.fallbacks.get(current) else {
                break;
            };
            current = next;
        }
        checked.extend(path);
    }
    for bindings in [&draft.tools, &draft.agents] {
        let mut names = BTreeSet::new();
        for binding in bindings {
            if binding.name.is_empty()
                || !names.insert(&binding.name)
                || !inventory.backends.contains(&binding.backend)
            {
                return Err("duplicate name or missing backend");
            }
        }
    }
    let mut principals = BTreeSet::new();
    for policy in &draft.policies {
        if !principals.insert(&policy.principal) || policy.principal.is_empty() {
            return Err("invalid principal");
        }
        for grant in &policy.allow {
            if policy.deny.contains(grant) {
                return Err("conflicting policy");
            }
            let exists = match grant.split_once(':') {
                Some(("model", name)) => draft.routes.contains_key(name),
                Some(("tool", name)) => draft.tools.iter().any(|t| t.name == name),
                Some(("agent", name)) => draft.agents.iter().any(|a| a.name == name),
                _ => false,
            };
            if !exists {
                return Err("missing permission target");
            }
        }
    }
    for id in &draft.nodes {
        let node = inventory.nodes.get(id).ok_or("unknown node")?;
        if &node.id != id || node.scope != draft.scope {
            return Err("wrong scope");
        }
        if draft
            .providers
            .values()
            .any(|p| !node.adapters.contains(&p.adapter))
            || draft
                .tools
                .iter()
                .chain(&draft.agents)
                .any(|b| !node.bindings.contains(&b.version))
        {
            return Err("incompatible node");
        }
    }
    Ok(())
}

pub struct Installed {
    pub node: Node,
    pub source: String,
    active: RwLock<Option<Arc<Envelope>>>,
}

impl Installed {
    pub fn new(node: Node, source: String) -> Self {
        Self {
            node,
            source,
            active: RwLock::new(None),
        }
    }

    pub fn read(&self, now: u64) -> Option<Arc<Envelope>> {
        self.active
            .read()
            .ok()?
            .as_ref()
            .filter(|e| e.revision.expires_at > now)
            .cloned()
    }

    pub fn apply(
        &self,
        source: &str,
        envelope: Envelope,
        inventory: &Inventory,
        now: u64,
    ) -> Acknowledgement {
        let mut ack = Acknowledgement {
            node_id: self.node.id.clone(),
            revision: envelope.revision.revision,
            digest: envelope.digest.clone(),
            accepted: false,
            reason: None,
        };
        match self.install(source, envelope, inventory, now) {
            Ok(()) => ack.accepted = true,
            Err(reason) => ack.reason = Some(reason.into()),
        }
        ack
    }

    fn install(
        &self,
        source: &str,
        envelope: Envelope,
        inventory: &Inventory,
        now: u64,
    ) -> Result<(), &'static str> {
        let rev = &envelope.revision;
        if source != self.source
            || !rev.payload.nodes.contains(&self.node.id)
            || inventory.nodes.get(&self.node.id) != Some(&self.node)
        {
            return Err("untrusted source or target");
        }
        if rev.expires_at <= now || rev.revision == 0 || digest(rev) != envelope.digest {
            return Err("expired or corrupt snapshot");
        }
        validate(&rev.payload, inventory)?;
        let mut slot = self
            .active
            .write()
            .map_err(|_| "snapshot lock unavailable")?;
        if let Some(old) = slot.as_ref()
            && (old.revision.revision > rev.revision
                || (old.revision.revision == rev.revision && old.digest != envelope.digest))
        {
            return Err("stale or conflicting revision");
        }
        *slot = Some(Arc::new(envelope));
        Ok(())
    }
}
