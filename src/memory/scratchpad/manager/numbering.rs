//! Persistent display identities. Source order is still the tool's index space.
use super::{
    extract_section, plan_item, AlephError, PlanItem, ScratchpadSnapshot, OBJECTIVE_HEADER,
    PLAN_HEADER,
};
use std::{collections::HashSet, num::NonZeroU32};

const PREFIX: &str = "<!-- aleph-plan-v1 ";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Numbers {
    last: u32,
    numbers: Vec<NonZeroU32>,
}

fn invalid() -> AlephError {
    AlephError::tool("Invalid scratchpad plan numbering. Repair the plan metadata before editing.")
}

pub(super) fn decode(content: &str) -> Result<(ScratchpadSnapshot, u32), AlephError> {
    let objective = extract_section(content, OBJECTIVE_HEADER)
        .map(str::trim)
        .filter(|o| !o.is_empty() && *o != "[No active task]")
        .map(str::to_string);
    let mut items = Vec::new();
    let mut marker = None;
    for line in extract_section(content, PLAN_HEADER)
        .unwrap_or_default()
        .lines()
    {
        if let Some((text, status)) = plan_item(line) {
            items.push(PlanItem {
                number: None,
                text: text.to_string(),
                status,
            });
        } else if line.trim_start().starts_with("<!-- aleph-plan-")
            && marker.replace(line.trim()).is_some()
        {
            return Err(invalid());
        }
    }
    let mut snapshot = ScratchpadSnapshot { objective, items };
    let Some(line) = marker else {
        let last = u32::try_from(snapshot.items.len()).map_err(|_| invalid())?;
        for (item, index) in snapshot.items.iter_mut().zip(1..=last) {
            item.number = NonZeroU32::new(index);
        }
        return Ok((snapshot, last));
    };
    let json = line
        .strip_prefix(PREFIX)
        .and_then(|s| s.strip_suffix(" -->"))
        .ok_or_else(invalid)?;
    let Numbers { last, numbers } = serde_json::from_str(json).map_err(|_| invalid())?;
    if numbers.len() != snapshot.items.len() {
        return Err(invalid());
    }
    let mut seen = HashSet::with_capacity(numbers.len());
    for (item, number) in snapshot.items.iter_mut().zip(numbers) {
        if number.get() > last || !seen.insert(number) {
            return Err(invalid());
        }
        item.number = Some(number);
    }
    Ok((snapshot, last))
}

/// Insert only the comment so hand-written Markdown and checkbox positions survive.
pub(super) fn persist_legacy(content: &mut String) -> Result<(), AlephError> {
    let Some((start, end)) = super::section_span(content, PLAN_HEADER) else {
        return Ok(());
    };
    if content[start..end]
        .lines()
        .any(|line| line.trim_start().starts_with(PREFIX))
    {
        return Ok(());
    }
    let (snapshot, last) = decode(content)?;
    if !snapshot.items.is_empty() {
        // Legacy checked ellipses are real rows. Preserve the source text and
        // persist its positional identities without validating it as new input.
        let header = encode(Numbers {
            last,
            numbers: (1..=last).filter_map(NonZeroU32::new).collect(),
        })?;
        content.insert_str(start, &format!("{header}\n"));
    }
    Ok(())
}

pub(super) fn header(mut last: u32, items: &[PlanItem]) -> Result<String, AlephError> {
    let mut numbers = Vec::with_capacity(items.len());
    for item in items {
        let text = item.text.trim();
        if text.is_empty() || text == "..." || text.contains(['\r', '\n']) {
            return Err(AlephError::tool(
                "Each plan item must be a non-empty, single line other than '...'.",
            ));
        }
        let number = match item.number {
            Some(number) => number,
            None => {
                last = last
                    .checked_add(1)
                    .ok_or_else(|| AlephError::tool("Plan number limit reached"))?;
                NonZeroU32::new(last).ok_or_else(invalid)?
            }
        };
        numbers.push(number);
    }
    encode(Numbers { last, numbers })
}

fn encode(numbers: Numbers) -> Result<String, AlephError> {
    let json = serde_json::to_string(&numbers).map_err(|_| invalid())?;
    Ok(format!("{PREFIX}{json} -->"))
}
