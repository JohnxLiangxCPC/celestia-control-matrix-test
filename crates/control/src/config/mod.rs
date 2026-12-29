pub mod publish;

use gateway_contracts::{
    V1,
    registry::{Draft, Envelope, Revision},
};
use gateway_runtime::snapshot::{Inventory, digest, validate};

pub fn compile(
    draft: Draft,
    inventory: &Inventory,
    revision: u64,
    now: u64,
) -> Result<Envelope, &'static str> {
    validate(&draft, inventory)?;
    if revision == 0 || revision > i64::MAX as u64 {
        return Err("invalid revision");
    }
    let revision = Revision {
        schema_version: V1,
        revision,
        expires_at: now.checked_add(900).ok_or("expiration overflow")?,
        payload: draft,
    };
    Ok(Envelope {
        digest: digest(&revision),
        revision,
    })
}
