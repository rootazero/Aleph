mod attempt;
mod capture;
mod control;
pub(crate) use control::{get_with_selection, rpc};
pub use state::Contribution;
pub(crate) mod egress;
mod evidence;
mod experiment;
mod report;
pub(crate) mod runtime;
pub(crate) mod selection;
pub(crate) use runtime::{contribute, queue_query};
mod state;
mod store;

fn path() -> Result<std::path::PathBuf, String> {
    crate::utils::paths::get_data_dir()
        .map(|p| p.join("research.sqlite"))
        .map_err(|e| e.to_string())
}

pub(crate) fn is_private_session(session: &str) -> bool {
    path()
        .and_then(|file| {
            if !file.try_exists().map_err(|e| e.to_string())? {
                return Ok(false);
            }
            store::Store::open(&file)?.private(session)
        })
        .unwrap_or(true)
}

pub(crate) fn purge(session: &str) -> Result<(), String> {
    let file = path()?;
    if file.try_exists().map_err(|e| e.to_string())? {
        store::Store::open(&file)?.purge(session)?;
    }
    Ok(())
}
