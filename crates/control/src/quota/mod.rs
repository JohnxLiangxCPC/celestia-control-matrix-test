//! Exact fixed-point amounts interoperable with PostgreSQL NUMERIC(30,12).
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

const SCALE: i128 = 1_000_000_000_000;
const LIMIT: i128 = 10_i128.pow(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Amount(i128);

impl Amount {
    pub const ZERO: Self = Self(0);
    pub fn checked_add(self, other: Self) -> Option<Self> {
        let atoms = self.0.checked_add(other.0)?;
        (atoms.unsigned_abs() < LIMIT as u128).then_some(Self(atoms))
    }
    pub fn checked_mul(self, count: u64) -> Option<Self> {
        let atoms = self.0.checked_mul(i128::from(count))?;
        (atoms.unsigned_abs() < LIMIT as u128).then_some(Self(atoms))
    }
}

impl FromStr for Amount {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let value = raw.strip_prefix('-').unwrap_or(raw);
        let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
        if whole.is_empty()
            || whole.len() > 18
            || fraction.len() > 12
            || value.ends_with('.')
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|c| c.is_ascii_digit())
        {
            return Err("invalid decimal");
        }
        let atoms = whole.parse::<i128>().map_err(|_| "invalid integer")? * SCALE
            + format!("{fraction:0<12}")
                .parse::<i128>()
                .map_err(|_| "invalid fraction")?;
        Ok(Self(if raw.starts_with('-') { -atoms } else { atoms }))
    }
}
impl TryFrom<String> for Amount {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}
impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let amount = self.0.abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(f, "{sign}{}.{:012}", amount / SCALE, amount % SCALE)
    }
}
impl From<Amount> for String {
    fn from(value: Amount) -> Self {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_strings_round_trip_without_rounding() {
        for literal in [
            "0.000000000001",
            "-0.010000000000",
            "999999999999999999.999999999999",
        ] {
            let amount = literal.parse::<Amount>().unwrap();
            assert_eq!(amount.to_string(), literal);
            assert_eq!(serde_json::to_value(amount).unwrap(), literal);
        }
        for bad in ["1.0000000000001", "1e2", "1.", "NaN", "1000000000000000000"] {
            assert!(bad.parse::<Amount>().is_err());
        }
        assert!(serde_json::from_str::<Amount>("1.2").is_err());
        assert_eq!(
            "0.000002"
                .parse::<Amount>()
                .unwrap()
                .checked_mul(1000)
                .unwrap()
                .to_string(),
            "0.002000000000"
        );
    }
}

pub mod reserve;
pub mod settle;

use crate::store::Tenant;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Database(sqlx::Error),
    Missing,
    Conflict,
    Exhausted,
    RateLimited,
    Invalid,
}
impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
type ResultDb<T> = Result<T, Error>;
type Tx = Transaction<'static, Postgres>;

#[derive(Clone)]
pub struct Ledger {
    pub pool: PgPool,
    pub tenant: Tenant,
}

async fn lock_windows(tx: &mut Tx, windows: &[Uuid]) -> ResultDb<()> {
    let rows = sqlx::query(
        "SELECT window_id FROM celestia.budget_windows
        WHERE window_id=ANY($1) ORDER BY rank,window_id FOR UPDATE",
    )
    .bind(windows)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != windows.len() {
        return Err(Error::Missing);
    }
    Ok(())
}
