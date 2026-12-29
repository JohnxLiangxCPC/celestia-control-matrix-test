//! Task-local opaque credentials. Only the trusted gateway owns this grant table.
use gateway_contracts::{ExecutionContext, TaskId};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

pub struct Delegations {
    root: ExecutionContext,
    allow: BTreeSet<String>,
    expires_at: u64,
    remaining: u32,
    grants: HashMap<Uuid, Grant>,
}

struct Grant {
    audience: String,
    allow: BTreeSet<String>,
    chain: Vec<String>,
    expires_at: u64,
}

#[derive(Debug, PartialEq)]
pub enum Denial {
    Expired,
    Limit,
    Scope,
    Cycle,
    Unknown,
}

impl Delegations {
    pub fn new(
        root: ExecutionContext,
        allow: BTreeSet<String>,
        expires_at: u64,
        max_calls: u32,
    ) -> Self {
        Self {
            root,
            allow,
            expires_at,
            remaining: max_calls,
            grants: HashMap::new(),
        }
    }

    pub fn issue(
        &mut self,
        parent: Option<Uuid>,
        agent: &str,
        audience: &str,
        requested: BTreeSet<String>,
        now: u64,
    ) -> Result<Uuid, Denial> {
        let (allowed, mut chain, expires) = match parent {
            Some(token) => {
                let prior = self.grants.get(&token).ok_or(Denial::Unknown)?;
                (&prior.allow, prior.chain.clone(), prior.expires_at)
            }
            None => (&self.allow, vec![], self.expires_at),
        };
        if self.root.task_id.is_none()
            || agent.is_empty()
            || audience.is_empty()
            || requested.is_empty()
            || !requested.is_subset(allowed)
        {
            return Err(Denial::Scope);
        }
        if expires <= now {
            return Err(Denial::Expired);
        }
        if self.root.delegation_depth as usize + chain.len() >= 3 {
            return Err(Denial::Limit);
        }
        if chain.iter().any(|ancestor| ancestor == agent)
            || self.root.agent_id.as_deref() == Some(agent)
        {
            return Err(Denial::Cycle);
        }
        chain.push(agent.into());
        let id = Uuid::new_v4();
        self.grants.insert(
            id,
            Grant {
                audience: audience.into(),
                allow: requested,
                chain,
                expires_at: expires.min(now.saturating_add(60)),
            },
        );
        Ok(id)
    }

    pub fn verify(
        &mut self,
        credential: Uuid,
        task: &TaskId,
        audience: &str,
        permission: &str,
        now: u64,
    ) -> Result<ExecutionContext, Denial> {
        let grant = self.grants.get(&credential).ok_or(Denial::Unknown)?;
        if now >= grant.expires_at {
            return Err(Denial::Expired);
        }
        if self.root.task_id.as_ref() != Some(task)
            || audience != grant.audience
            || !grant.allow.contains(permission)
        {
            return Err(Denial::Scope);
        }
        self.remaining = self.remaining.checked_sub(1).ok_or(Denial::Limit)?;
        let mut context = self.root.clone();
        context.agent_id = grant.chain.last().cloned();
        context.delegation_depth += grant.chain.len() as u8;
        context.request_id = Uuid::new_v4().to_string();
        Ok(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_can_only_shrink_and_calls_share_one_limit() {
        let mut ctx: ExecutionContext = serde_json::from_str(include_str!(
            "../../../spec/fixtures/contracts/ExecutionContext.json"
        ))
        .unwrap();
        ctx.agent_id = None;
        ctx.delegation_depth = 0;
        let task = ctx.task_id.clone().unwrap();
        let mut grants = Delegations::new(
            ctx.clone(),
            ["read".into(), "summarize".into()].into(),
            150,
            1,
        );
        let parent = grants
            .issue(None, "review", "tools", ["read".into()].into(), 100)
            .unwrap();
        assert_eq!(
            grants.issue(
                Some(parent),
                "child",
                "tools",
                ["summarize".into()].into(),
                101
            ),
            Err(Denial::Scope)
        );
        let child = grants
            .issue(Some(parent), "child", "tools", ["read".into()].into(), 101)
            .unwrap();
        let third = grants
            .issue(Some(child), "third", "tools", ["read".into()].into(), 102)
            .unwrap();
        assert_eq!(
            grants.issue(Some(third), "fourth", "tools", ["read".into()].into(), 102),
            Err(Denial::Limit)
        );
        let narrowed = grants.verify(child, &task, "tools", "read", 102).unwrap();
        assert_eq!(narrowed.trace_id, ctx.trace_id);
        assert_eq!(narrowed.delegation_depth, 2);
        assert_eq!(
            grants.verify(parent, &task, "tools", "read", 103),
            Err(Denial::Limit)
        );
    }
}
