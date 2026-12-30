//! Static validation is shared by persistence and composition checks.
use super::{catalog::validate_structure, trade, WorkbenchError};
use aleph_protocol::workbench::catalog::{can_present_catalog, EmbedRole, SourceKind, Surface};
use aleph_protocol::workbench::trade::{Amount, Simulation, Units};

pub fn supports_catalog(version: u32) -> bool {
    can_present_catalog(version, true, true)
}

pub fn validate_composition(surface: &Surface) -> Result<(), WorkbenchError> {
    validate_structure(surface)
}

pub(super) fn source_kind(role: EmbedRole) -> SourceKind {
    use EmbedRole::*;
    match role {
        Grid | Trend => SourceKind::Sheet,
        PriceChart | RiskTable => SourceKind::Simulation,
        Paragraph => SourceKind::Document,
        Diagnostic | Diff | Verification => SourceKind::Evidence,
        Design => SourceKind::DesignDraft,
    }
}

pub struct RiskWindow {
    pub symbol: String,
    pub start: u64,
    pub end: u64,
    pub quantity: Units,
}

pub struct RiskResult {
    pub count: usize,
    /// Simulated loss from the first close to the lowest low, excluding fees.
    pub downside: Amount,
}

pub fn risk_window(sim: &Simulation, query: &RiskWindow) -> Result<RiskResult, WorkbenchError> {
    use WorkbenchError::Invalid;
    if query.quantity.units() == 0 || query.start > query.end {
        return Err(Invalid);
    }
    let visible = sim
        .bars
        .get(..usize::try_from(sim.cursor).map_err(|_| Invalid)?)
        .ok_or(Invalid)?;
    let mut bars = visible.iter().filter(|bar| {
        bar.symbol == query.symbol && (query.start..=query.end).contains(&bar.timestamp)
    });
    let first = bars.next().ok_or(Invalid)?;
    let (count, low) = bars.fold((1, first.low), |(n, low), bar| (n + 1, low.min(bar.low)));
    let loss = trade::subtract(first.close, low).map_err(|_| Invalid)?;
    let downside = trade::product(loss, query.quantity).map_err(|_| Invalid)?;
    Ok(RiskResult { count, downside })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::trade::simulation;

    #[test]
    fn composition_risk_hides_future() {
        let bars = b"symbol,timestamp,open,high,low,close,volume\n\
            A,10,10,11,9,10,5\n\
            B,10,1,2,1,1,5\n\
            A,20,10,10,8,9,5\n\
            A,30,8,8,1,2,5";
        let mut sim = simulation("local", bars, "100".parse().unwrap()).unwrap();
        sim.cursor = 3;
        let before = serde_json::to_value(&sim).unwrap();
        let mut q = RiskWindow {
            symbol: "A".into(),
            start: 10,
            end: 30,
            quantity: "3".parse().unwrap(),
        };
        let result = risk_window(&sim, &q).unwrap();
        assert_eq!(result.count, 2);
        assert_eq!(result.downside, "6".parse::<Amount>().unwrap());
        q.quantity = "2".parse().unwrap();
        assert_eq!(
            risk_window(&sim, &q).unwrap().downside,
            "4".parse::<Amount>().unwrap()
        );
        q.quantity = "0.00000001".parse().unwrap();
        q.start = 20;
        q.end = 20;
        assert_eq!(
            risk_window(&sim, &q).unwrap().downside,
            "0.00000001".parse::<Amount>().unwrap()
        );
        for (start, end) in [(11, 19), (21, 30), (20, 10)] {
            q.start = start;
            q.end = end;
            assert!(risk_window(&sim, &q).is_err());
        }
        q.start = 10;
        q.end = 20;
        for quantity in [Units::default(), Units::from_units(i128::MAX).unwrap()] {
            q.quantity = quantity;
            assert!(risk_window(&sim, &q).is_err());
        }
        assert_eq!(before, serde_json::to_value(&sim).unwrap());
    }
}
