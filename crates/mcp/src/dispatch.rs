use crate::{
    catalog::{Catalog, Effect, Tool},
    transport::{Access, Error, Request},
};
use gateway_contracts::{ErrorCode, OperationOutcome};
use gateway_runtime::ports::{OperationJournal, Registration};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

impl Catalog {
    /// Access must come from the current authentication decision for this request.
    pub async fn invoke<J, F, Fut>(
        &self,
        access: &Access<'_>,
        req: &Request<'_>,
        id: &str,
        journal: &J,
        call: F,
    ) -> Result<Value, Error>
    where
        J: OperationJournal,
        F: FnOnce(&Tool, &Value) -> Fut,
        Fut: Future<Output = Result<String, Error>>,
    {
        req.validate()?;
        self.check(access)?;
        let name = req.name.ok_or(Error::Invalid)?;
        let tool = self.get(name).ok_or(Error::Denied)?;
        if !access.tools.contains(name) || tool.effect == Effect::ApprovalRequired {
            return Err(Error::Denied);
        }
        let arguments = &req.message["params"]["arguments"];
        if !tool.accepts(arguments) {
            return Err(Error::Invalid);
        }
        let effect = match tool.effect {
            Effect::Read => "read",
            Effect::Write => "write",
            Effect::ApprovalRequired => return Err(Error::Denied),
        };
        let digest = format!(
            "{:x}",
            Sha256::digest(
                json!([self.revision, tool.version, tool.destination, arguments]).to_string()
            )
        );
        let claim = journal
            .claim(access.context, id, name, &digest, effect)
            .await
            .map_err(|e| {
                if e.code == ErrorCode::Conflict {
                    Error::Conflict
                } else {
                    Error::Unavailable
                }
            })?;
        match claim {
            Registration::Existing(OperationOutcome::Unknown | OperationOutcome::Dispatched) => {
                return Err(Error::Unknown);
            }
            Registration::Existing(_) => return Err(Error::Conflict),
            Registration::Registered => (),
        }
        let result = call(tool, arguments).await;
        let outcome = match result {
            Ok(_) => OperationOutcome::Succeeded,
            Err(_) if tool.effect == Effect::Write => OperationOutcome::Unknown,
            Err(_) => OperationOutcome::Failed,
        };
        journal
            .finish(access.context, id, outcome.clone())
            .await
            .map_err(|_| Error::Unknown)?;
        if outcome == OperationOutcome::Unknown {
            return Err(Error::Unknown);
        }
        Ok(req.reply(json!({"resultType":"complete","content":[{"type":"text","text":result?}]})))
    }
}
