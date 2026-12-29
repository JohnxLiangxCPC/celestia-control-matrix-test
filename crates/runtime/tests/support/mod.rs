//! Offline service doubles. A scripted delay advances virtual time without sleeping.
use gateway_contracts::*;
use gateway_runtime::ports::*;
use std::{cell::Cell, collections::VecDeque, rc::Rc, sync::Arc};

#[derive(Clone, Default)]
pub struct ManualClock(Rc<Cell<u64>>);
impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}
impl ManualClock {
    pub fn advance(&self, delta: u64) {
        self.0.set(self.now_ms().checked_add(delta).unwrap());
    }
}

#[derive(Default)]
pub struct Ids(pub u64);
impl IdSource for Ids {
    fn next_id(&mut self) -> String {
        self.0 += 1;
        format!("test-{}", self.0)
    }
}

pub enum Step {
    Pass,
    Delay(u64),
    Disconnect,
    MissingField,
    LostAck,
    PartialAck(usize),
}

#[derive(Default)]
pub struct Script {
    pub calls: usize,
    pub steps: VecDeque<Step>,
    pub clock: ManualClock,
}
impl Script {
    pub fn reset(&mut self) {
        self.calls = 0;
    }
    pub fn begin(&mut self) -> Result<Step> {
        self.calls += 1;
        let step = self.steps.pop_front().unwrap_or(Step::Pass);
        match step {
            Step::Delay(ms) => self.clock.advance(ms),
            Step::Disconnect => return Err(error(ErrorCode::Unavailable)),
            Step::MissingField => return Err(error(ErrorCode::InvalidContent)),
            _ => (),
        }
        Ok(step)
    }
}

fn error(code: ErrorCode) -> GatewayError {
    GatewayError {
        retryable: matches!(code, ErrorCode::Timeout | ErrorCode::Unavailable),
        code,
        message: "mock failure".into(),
        request_id: "test".into(),
    }
}

pub struct Mock<T> {
    pub script: Script,
    pub data: T,
}
impl<T> Mock<T> {
    pub fn new(data: T) -> Self {
        Self {
            script: Script::default(),
            data,
        }
    }
}

impl SnapshotSource for Mock<PolicySnapshot> {
    fn fetch(&mut self, scope: &Scope, known: u64) -> Result<Option<Arc<PolicySnapshot>>> {
        self.script.begin()?;
        let snapshot = &self.data;
        if &snapshot.scope != scope {
            return Err(error(ErrorCode::Forbidden));
        }
        if snapshot.revision < known {
            return Err(error(ErrorCode::VersionMismatch));
        }
        if snapshot.expires_at <= self.script.clock.now_ms() / 1000 {
            return Err(error(ErrorCode::Unavailable));
        }
        Ok((snapshot.revision > known).then(|| Arc::new(snapshot.clone())))
    }
}

pub struct Grant {
    pub credential: String,
    pub action: String,
    pub resource: String,
    pub context: ExecutionContext,
}
impl Authorizer for Mock<Grant> {
    fn authorize(&mut self, key: &str, action: &str, resource: &str) -> Result<ExecutionContext> {
        self.script.begin()?;
        let grant = &self.data;
        if key != grant.credential {
            return Err(error(ErrorCode::Unauthorized));
        }
        if action != grant.action || resource != grant.resource {
            return Err(error(ErrorCode::Forbidden));
        }
        Ok(grant.context.clone())
    }
}

#[derive(Default)]
pub struct Holds {
    pub ids: Ids,
    pub rows: Vec<(Attempt, Reservation)>,
    pub dispatched: Vec<String>,
    pub released: Vec<String>,
}
impl QuotaClient for Mock<Holds> {
    fn reserve(&mut self, a: Attempt) -> Result<Reservation> {
        self.script.begin()?;
        if let Some((prior, res)) = self
            .data
            .rows
            .iter()
            .find(|(p, _)| p.scope == a.scope && p.attempt_id == a.attempt_id)
        {
            if prior != &a || self.data.released.contains(&res.reservation_id) {
                return Err(error(ErrorCode::Conflict));
            }
            return Ok(res.clone());
        }
        let res = Reservation {
            schema_version: V1,
            scope: a.scope.clone(),
            reservation_id: self.data.ids.next_id(),
            request_id: a.request_id.clone(),
            attempt_id: a.attempt_id.clone(),
            pricing_revision: a.pricing_revision,
            currency: a.currency.clone(),
            estimate: a.estimate.clone(),
        };
        self.data.rows.push((a, res.clone()));
        Ok(res)
    }
    fn release_undispatched(&mut self, scope: &Scope, id: &str) -> Result<()> {
        self.script.begin()?;
        let (_, r) = self
            .data
            .rows
            .iter()
            .find(|(a, _)| &a.scope == scope && a.attempt_id == id)
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if self.data.dispatched.contains(&r.reservation_id) {
            return Err(error(ErrorCode::Conflict));
        }
        if !self.data.released.contains(&r.reservation_id) {
            self.data.released.push(r.reservation_id.clone());
        }
        Ok(())
    }
}

impl UsageSink for Mock<Vec<UsageEvent>> {
    fn submit(&mut self, events: &[UsageEvent]) -> Result<Vec<(String, Ack)>> {
        let step = self.script.begin()?;
        let mut acks = Vec::new();
        for e in events {
            let status = match self
                .data
                .iter()
                .find(|p| p.scope == e.scope && p.event_id == e.event_id)
            {
                Some(p) if p == e => Ack::Duplicate,
                Some(_) => Ack::Rejected,
                None => {
                    self.data.push(e.clone());
                    Ack::Accepted
                }
            };
            acks.push((e.event_id.clone(), status));
        }
        match step {
            Step::LostAck => return Err(error(ErrorCode::Timeout)),
            Step::PartialAck(n) => acks.truncate(n),
            _ => (),
        }
        Ok(acks)
    }
}

impl OperationStore for Mock<Vec<ToolOperation>> {
    fn register(
        &mut self,
        scope: &Scope,
        id: &str,
        tool: &str,
        digest: &str,
    ) -> Result<Registration> {
        self.script.begin()?;
        if let Some(op) = self
            .data
            .iter()
            .find(|o| &o.scope == scope && o.operation_id == id)
        {
            if op.tool != tool || op.input_digest != digest {
                return Err(error(ErrorCode::Conflict));
            }
            return Ok(Registration::Existing(op.outcome.clone()));
        }
        self.data.push(ToolOperation {
            schema_version: V1,
            scope: scope.clone(),
            operation_id: id.into(),
            tool: tool.into(),
            input_digest: digest.into(),
            version: 1,
            outcome: OperationOutcome::Registered,
        });
        Ok(Registration::Registered)
    }
    fn update(&mut self, mut op: ToolOperation, expected: u64) -> Result<ToolOperation> {
        self.script.begin()?;
        let old = self
            .data
            .iter_mut()
            .find(|o| o.scope == op.scope && o.operation_id == op.operation_id)
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if old.version != expected
            || old.input_digest != op.input_digest
            || old.tool != op.tool
            || !matches!(
                old.outcome,
                OperationOutcome::Registered | OperationOutcome::Dispatched
            )
            || op.outcome == OperationOutcome::Registered
        {
            return Err(error(ErrorCode::Conflict));
        }
        op.version = expected + 1;
        *old = op.clone();
        Ok(op)
    }
}

impl TaskStore for Mock<Vec<TaskProjection>> {
    fn get(&mut self, scope: &Scope, id: &TaskId) -> Result<TaskProjection> {
        self.script.begin()?;
        self.data
            .iter()
            .find(|t| &t.scope == scope && &t.task_id == id)
            .cloned()
            .ok_or_else(|| error(ErrorCode::NotFound))
    }
    fn save(&mut self, mut task: TaskProjection, expected: u64) -> Result<TaskProjection> {
        self.script.begin()?;
        if let Some(old) = self
            .data
            .iter_mut()
            .find(|t| t.scope == task.scope && t.task_id == task.task_id)
        {
            if old.version != expected
                || matches!(
                    old.state,
                    TaskState::Completed | TaskState::Failed | TaskState::Canceled
                )
            {
                return Err(error(ErrorCode::Conflict));
            }
            task.version = expected + 1;
            *old = task.clone();
        } else if expected == 0 {
            task.version = 1;
            self.data.push(task.clone());
        } else {
            return Err(error(ErrorCode::Conflict));
        }
        Ok(task)
    }
}

/// In-memory transport. There is deliberately no network fallback.
#[derive(Default)]
pub struct Replay {
    routes: std::collections::BTreeMap<String, VecDeque<serde_json::Value>>,
    pub script: Script,
}
impl Replay {
    pub fn enqueue(&mut self, route: &str, payload: serde_json::Value) {
        self.routes
            .entry(route.into())
            .or_default()
            .push_back(payload);
    }

    pub fn request(&mut self, route: &str, timeout_ms: u64) -> Result<serde_json::Value> {
        let route = self
            .routes
            .get_mut(route)
            .ok_or_else(|| error(ErrorCode::Forbidden))?;
        let start = self.script.clock.now_ms();
        self.script.begin()?;
        let response = route
            .pop_front()
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if self.script.clock.now_ms() - start >= timeout_ms {
            return Err(error(ErrorCode::Timeout));
        }
        Ok(response)
    }
}
