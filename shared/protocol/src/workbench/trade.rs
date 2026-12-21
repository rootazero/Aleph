//! Simulation snapshots only. User commands and matching belong to Core.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, str::FromStr};

/// Unsigned decimal on the wire, backed by nonnegative checked i128 units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fixed<const N: u32>(i128);

impl<const N: u32> Fixed<N> {
    pub fn from_units(units: i128) -> Option<Self> {
        (units >= 0).then_some(Self(units))
    }
    pub fn units(self) -> i128 {
        self.0
    }
}
impl<const N: u32> FromStr for Fixed<N> {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = match text.split_once('.') {
            Some((_, "")) => return Err("missing fractional digits"),
            Some(parts) => parts,
            None => (text, ""),
        };
        if whole.is_empty()
            || fraction.len() > N as usize
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err("invalid decimal or precision");
        }
        let mut units = 0i128;
        for b in whole.bytes().chain(fraction.bytes()) {
            units = units
                .checked_mul(10)
                .and_then(|n| n.checked_add(i128::from(b - b'0')))
                .ok_or("decimal overflow")?;
        }
        units
            .checked_mul(
                10i128
                    .checked_pow(N - fraction.len() as u32)
                    .ok_or("invalid scale")?,
            )
            .map(Self)
            .ok_or("decimal overflow")
    }
}
impl<const N: u32> Serialize for Fixed<N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let scale = 10i128
            .checked_pow(N)
            .ok_or_else(|| serde::ser::Error::custom("invalid scale"))?;
        let value = format!(
            "{}.{:0width$}",
            self.0 / scale,
            self.0 % scale,
            width = N as usize
        );
        s.serialize_str(value.trim_end_matches('0').trim_end_matches('.'))
    }
}
impl<'de, const N: u32> Deserialize<'de> for Fixed<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

pub type Amount = Fixed<16>;
pub type Units = Fixed<8>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bar {
    pub symbol: String,
    pub timestamp: u64,
    pub open: Units,
    pub high: Units,
    pub low: Units,
    pub close: Units,
    pub volume: Units,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OrderKind {
    LimitBuy { limit: Units },
    MarketBuy { budget: Amount },
    LimitSell { limit: Units },
    MarketSell,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    Pending,
    Cancelled,
    Rejected,
    Filled,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Order {
    pub id: u64,
    pub symbol: String,
    pub quantity: Units,
    pub kind: OrderKind,
    pub status: OrderStatus,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub order_id: u64,
    pub timestamp: u64,
    pub price: Units,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balance<const N: u32> {
    pub total: Fixed<N>,
    pub frozen: Fixed<N>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Simulation {
    pub source: String,
    pub bars: Vec<Bar>,
    /// Number of visible bars, always at a timestamp boundary.
    pub cursor: u64,
    pub playing: bool,
    pub initial_cash: Amount,
    pub cash: Balance<16>,
    pub positions: BTreeMap<String, Balance<8>>,
    pub orders: Vec<Order>,
    pub fills: Vec<Fill>,
}
