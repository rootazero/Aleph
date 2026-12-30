//! Pure spot simulation. Only the next timestamp group can settle pending orders.
use aleph_protocol::workbench::trade::*;
use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TradeError {
    #[error("invalid market data or order")]
    Invalid,
    #[error("insufficient unfrozen balance")]
    Insufficient,
    #[error("simulation arithmetic overflow")]
    Overflow,
    #[error("waiting for market data")]
    Waiting,
}
use TradeError::*;

pub enum TradeCommand {
    Place {
        symbol: String,
        quantity: Units,
        kind: OrderKind,
    },
    Cancel(u64),
    Advance,
    Play,
    Pause,
}
#[derive(Debug, PartialEq, Eq)]
pub struct TradeDelta {
    pub cursor: u64,
    pub changed_orders: Vec<u64>,
}

pub fn import_bars(bytes: &[u8]) -> Result<Vec<Bar>, TradeError> {
    let mut lines = super::formats::import_text(bytes)
        .map_err(|_| Invalid)?
        .lines();
    if lines.next() != Some("symbol,timestamp,open,high,low,close,volume") {
        return Err(Invalid);
    }
    let mut bars = Vec::new();
    let mut previous = HashMap::new();
    for line in lines {
        let mut fields = line.split(',');
        let symbol = fields.next().ok_or(Invalid)?;
        let time = fields.next().ok_or(Invalid)?;
        if symbol.trim().is_empty()
            || symbol.trim() != symbol
            || symbol.contains('"')
            || symbol.chars().any(char::is_control)
            || !time.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Invalid);
        }
        let timestamp = time.parse::<u64>().map_err(|_| Invalid)?;
        if previous
            .insert(symbol, timestamp)
            .is_some_and(|t| t >= timestamp)
        {
            return Err(Invalid);
        }
        let mut number = || {
            fields
                .next()
                .ok_or(Invalid)?
                .parse::<Units>()
                .map_err(|_| Invalid)
        };
        let bar = Bar {
            symbol: symbol.into(),
            timestamp,
            open: number()?,
            high: number()?,
            low: number()?,
            close: number()?,
            volume: number()?,
        };
        if fields.next().is_some()
            || bar.low.units() == 0
            || bar.low > bar.open.min(bar.close)
            || bar.high < bar.open.max(bar.close)
        {
            return Err(Invalid);
        }
        bars.push(bar);
    }
    if bars.is_empty() {
        return Err(Invalid);
    }
    bars.sort_by_key(|bar| bar.timestamp);
    Ok(bars)
}

// Determine exhaustion before removing future bars from the client projection.
pub(crate) fn waiting_for_data(sim: &Simulation) -> bool {
    sim.cursor >= sim.bars.len() as u64
}

pub fn simulation(
    source: &str,
    bytes: &[u8],
    initial_cash: Amount,
) -> Result<Simulation, TradeError> {
    if source.trim().is_empty() {
        return Err(Invalid);
    }
    let bars = import_bars(bytes)?;
    let cursor = bars.partition_point(|b| b.timestamp == bars[0].timestamp) as u64;
    let positions = bars
        .iter()
        .map(|b| (b.symbol.clone(), Balance::default()))
        .collect();
    Ok(Simulation {
        source: source.into(),
        bars,
        cursor,
        playing: false,
        initial_cash,
        cash: Balance {
            total: initial_cash,
            frozen: Amount::default(),
        },
        positions,
        orders: vec![],
        fills: vec![],
    })
}

pub(super) fn product(price: Units, quantity: Units) -> Result<Amount, TradeError> {
    price
        .units()
        .checked_mul(quantity.units())
        .and_then(Amount::from_units)
        .ok_or(Overflow)
}
fn add<const N: u32>(a: Fixed<N>, b: Fixed<N>) -> Result<Fixed<N>, TradeError> {
    a.units()
        .checked_add(b.units())
        .and_then(Fixed::from_units)
        .ok_or(Overflow)
}
pub(super) fn subtract<const N: u32>(a: Fixed<N>, b: Fixed<N>) -> Result<Fixed<N>, TradeError> {
    a.units()
        .checked_sub(b.units())
        .and_then(Fixed::from_units)
        .ok_or(Insufficient)
}
fn reserve<const N: u32>(balance: &mut Balance<N>, amount: Fixed<N>) -> Result<(), TradeError> {
    if amount > subtract(balance.total, balance.frozen)? {
        return Err(Insufficient);
    }
    balance.frozen = add(balance.frozen, amount)?;
    Ok(())
}

use OrderKind::*;
fn buy_reserve(order: &Order) -> Result<Option<Amount>, TradeError> {
    match order.kind {
        LimitBuy { limit } => Ok(Some(product(limit, order.quantity)?)),
        MarketBuy { budget } => Ok(Some(budget)),
        LimitSell { .. } | MarketSell => Ok(None),
    }
}
fn release(
    order: &Order,
    cash: &mut Balance<16>,
    position: &mut Balance<8>,
) -> Result<(), TradeError> {
    if let Some(amount) = buy_reserve(order)? {
        cash.frozen = subtract(cash.frozen, amount)?;
    } else {
        position.frozen = subtract(position.frozen, order.quantity)?;
    }
    Ok(())
}
fn execution_price(kind: OrderKind, bar: &Bar) -> Option<Units> {
    match kind {
        MarketBuy { .. } | MarketSell => Some(bar.open),
        LimitBuy { limit } => (bar.low <= limit).then_some(bar.open.min(limit)),
        LimitSell { limit } => (bar.high >= limit).then_some(bar.open.max(limit)),
    }
}

pub trait SimulationLedger {
    fn apply(&mut self, command: TradeCommand) -> Result<TradeDelta, TradeError>;
}
impl SimulationLedger for Simulation {
    fn apply(&mut self, command: TradeCommand) -> Result<TradeDelta, TradeError> {
        let mut changed_orders = Vec::new();
        match command {
            TradeCommand::Place {
                symbol,
                quantity,
                kind,
            } => {
                if quantity.units() == 0
                    || match kind {
                        LimitBuy { limit } | LimitSell { limit } => limit.units() == 0,
                        MarketBuy { budget } => budget.units() == 0,
                        MarketSell => false,
                    }
                {
                    return Err(Invalid);
                }
                let position = self.positions.get_mut(&symbol).ok_or(Invalid)?;
                let id = (self.orders.len() as u64).checked_add(1).ok_or(Overflow)?;
                let order = Order {
                    id,
                    symbol,
                    quantity,
                    kind,
                    status: OrderStatus::Pending,
                };
                if let Some(amount) = buy_reserve(&order)? {
                    reserve(&mut self.cash, amount)?;
                } else {
                    reserve(position, quantity)?;
                }
                self.orders.push(order);
                changed_orders.push(id);
            }
            TradeCommand::Cancel(id) => {
                let order = self
                    .orders
                    .iter_mut()
                    .find(|o| o.id == id && o.status == OrderStatus::Pending)
                    .ok_or(Invalid)?;
                release(
                    order,
                    &mut self.cash,
                    self.positions.get_mut(&order.symbol).ok_or(Invalid)?,
                )?;
                order.status = OrderStatus::Cancelled;
                changed_orders.push(id);
            }
            TradeCommand::Advance => changed_orders = advance(self)?,
            TradeCommand::Play => {
                if waiting_for_data(self) {
                    return Err(Waiting);
                }
                self.playing = true;
            }
            TradeCommand::Pause => self.playing = false,
        }
        Ok(TradeDelta {
            cursor: self.cursor,
            changed_orders,
        })
    }
}

fn advance(sim: &mut Simulation) -> Result<Vec<u64>, TradeError> {
    let remaining = sim
        .bars
        .get(usize::try_from(sim.cursor).map_err(|_| Invalid)?..)
        .ok_or(Invalid)?;
    let timestamp = remaining.first().ok_or(Waiting)?.timestamp;
    let group = &remaining[..remaining.partition_point(|b| b.timestamp == timestamp)];
    let bars: HashMap<_, _> = group.iter().map(|b| (b.symbol.as_str(), b)).collect();
    // Stage only touched balances and outcomes. A later overflow discards the entire timestamp.
    let mut cash = sim.cash;
    let mut positions = BTreeMap::new();
    let mut outcomes = Vec::new();
    let mut fills = Vec::new();
    for (index, order) in sim.orders.iter().enumerate() {
        if order.status != OrderStatus::Pending {
            continue;
        }
        let Some(bar) = bars.get(order.symbol.as_str()) else {
            continue;
        };
        let Some(price) = execution_price(order.kind, bar) else {
            continue;
        };
        let cost = product(price, order.quantity)?;
        let position = positions
            .entry(order.symbol.clone())
            .or_insert(*sim.positions.get(&order.symbol).ok_or(Invalid)?);
        release(order, &mut cash, position)?;
        match order.kind {
            MarketBuy { budget } if cost > budget => {
                outcomes.push((index, OrderStatus::Rejected));
                continue;
            }
            LimitBuy { .. } | MarketBuy { .. } => {
                cash.total = subtract(cash.total, cost)?;
                position.total = add(position.total, order.quantity)?;
            }
            LimitSell { .. } | MarketSell => {
                position.total = subtract(position.total, order.quantity)?;
                cash.total = add(cash.total, cost)?;
            }
        }
        fills.push(Fill {
            order_id: order.id,
            timestamp,
            price,
        });
        outcomes.push((index, OrderStatus::Filled));
    }
    sim.cursor += group.len() as u64;
    if sim.cursor == sim.bars.len() as u64 {
        sim.playing = false;
    }
    sim.cash = cash;
    sim.positions.extend(positions);
    sim.fills.extend(fills);
    let mut changed = Vec::new();
    for (index, status) in outcomes {
        sim.orders[index].status = status;
        changed.push(sim.orders[index].id);
    }
    Ok(changed)
}
