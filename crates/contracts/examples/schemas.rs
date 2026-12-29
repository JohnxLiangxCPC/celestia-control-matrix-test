//! Run with cargo run -p gateway-contracts --example schemas to refresh the wire contracts.
use gateway_contracts::*;
use schemars::schema_for;
use std::{fs, path::Path};

fn main() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/schemas");
    macro_rules! write_schema {
        ($ty:ty) => {
            fs::write(
                root.join(concat!(stringify!($ty), ".json")),
                format!("{}\n", serde_json::to_string_pretty(&schema_for!($ty))?),
            )?;
        };
    }
    write_schema!(ExecutionContext);
    write_schema!(PolicySnapshot);
    write_schema!(Reservation);
    write_schema!(UsageEvent);
    write_schema!(ToolOperation);
    write_schema!(TaskProjection);
    write_schema!(GatewayError);
    Ok(())
}
