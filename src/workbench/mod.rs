//! Core-owned workbench documents. Callers supply the current authorized scope.
pub mod application;
pub mod catalog;
mod catalog_access;
pub mod composition;
pub(crate) mod formats;
mod formula;
mod office;
pub(crate) mod playback;
mod store;
#[cfg(test)]
mod tests;
pub mod trade;

use aleph_protocol::workbench::{ExportReceipt, OfficeFormat, Receipt, Revision};
pub(crate) use catalog_access::CatalogAccess;
use std::collections::HashSet;
pub(crate) use store::application::{ApplicationChange, ApplicationView, SummaryQuery};
pub use store::Store;
pub(crate) use store::{answer, evidence, SourceAccess};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Action {
    Read,
    Create,
    Edit,
    Copy,
}

pub struct Access {
    pub(crate) subject: String,
    pub(crate) session: String,
    pub(crate) project: Option<String>,
    pub(crate) actions: HashSet<Action>,
}

#[derive(Debug, serde::Serialize)]
#[serde(transparent)]
pub struct Written {
    pub(crate) receipt: Receipt,
    #[serde(skip)]
    pub(crate) catalog_version: Option<u32>,
}

#[derive(Debug)]
pub enum Commit {
    Written(Written),
    Replay(Receipt),
}

impl Commit {
    pub(crate) fn receipt(self) -> Receipt {
        match self {
            Self::Written(written) => written.receipt,
            Self::Replay(r) => r,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkbenchError {
    #[error("workbench unavailable: {0}")]
    Unavailable(String),
    #[error("workbench authority busy")]
    AuthorityBusy,
    #[error("workbench access denied")]
    Denied,
    #[error("invalid workbench request")]
    Invalid,
    #[error("workbench document not found")]
    NotFound,
    #[error("request ID already used with different content")]
    RequestMismatch,
    #[error("revision conflict at {current:?}")]
    Conflict { current: Revision },
    #[error("workbench revision exhausted")]
    Overflow,
    #[error("{0}")]
    Trade(#[from] trade::TradeError),
    #[error("workbench size limit exceeded")]
    TooLarge,
    #[error("workbench database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("workbench encoding error: {0}")]
    Encoding(#[from] serde_json::Error),
}

use aleph_protocol::workbench::{application::AppBundle, Document, Edit, ResourceKey};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    List {
        session: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_catalog: bool,
    },
    Get {
        key: ResourceKey,
    },
    Create {
        document: Document,
        request_id: String,
    },
    Import {
        key: ResourceKey,
        artifact_id: String,
        request_id: String,
        format: OfficeFormat,
    },
    Export {
        key: ResourceKey,
        revision: Revision,
        request_id: String,
        format: OfficeFormat,
    },
    Apply {
        edit: Edit,
    },
    PublishApplication {
        #[serde(
            deserialize_with = "aleph_protocol::workbench::application::deserialize_application_key"
        )]
        #[schemars(schema_with = "aleph_protocol::workbench::application::application_key_schema")]
        key: ResourceKey,
        base_revision: Revision,
        request_id: String,
        bundle: AppBundle,
    },
    Receipt {
        key: ResourceKey,
        request_id: String,
    },
}

impl Command {
    pub(crate) fn session(&self) -> &str {
        match self {
            Self::List { session, .. } => session,
            Self::Import { key, .. }
            | Self::Export { key, .. }
            | Self::PublishApplication { key, .. }
            | Self::Get { key }
            | Self::Receipt { key, .. } => &key.session,
            Self::Create { document, .. } => &document.key.session,
            Self::Apply { edit } => &edit.key.session,
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Keys(Vec<ResourceKey>),
    Document(Document),
    Receipt(Option<Receipt>),
    Written(Written),
    Exported(ExportReceipt),
}
impl Reply {
    pub(crate) fn changed(&self) -> Option<&Written> {
        if let Self::Written(r) = self {
            Some(r)
        } else {
            None
        }
    }
}
// Only the editor and preview accept this representation. The distinct kind
// prevents a reader that expects ordinary rows from displaying a partial grid.
pub(crate) fn group_legacy_rows(document: &mut serde_json::Value) {
    use aleph_client::local_ipc::MAX_JSON_CONTAINER_ITEMS;
    let body = &mut document["body"];
    if body["kind"] != "sheet"
        || !body["rows"]
            .as_array()
            .is_some_and(|rows| rows.len() > MAX_JSON_CONTAINER_ITEMS)
    {
        return;
    }
    let fields = body.as_object_mut().unwrap();
    let rows = fields.remove("rows").unwrap();
    let groups = rows
        .as_array()
        .unwrap()
        .chunks(MAX_JSON_CONTAINER_ITEMS)
        .collect::<Vec<_>>();
    fields.insert("row_groups".into(), serde_json::json!(groups));
    fields.insert("kind".into(), "grouped_sheet".into());
}

pub(crate) struct DocumentCall<'a, F> {
    pub(crate) store: &'a mut Store,
    pub(crate) instance: Option<&'a str>,
    pub(crate) current: F,
}

impl<G, F: Fn() -> Result<G, WorkbenchError>> DocumentCall<'_, F> {
    pub(crate) fn execute(self, access: Access, command: Command) -> Result<Reply, WorkbenchError> {
        let Self {
            store,
            current,
            instance,
        } = self;
        store.retry_deletion(&access.session, instance)?;
        let commit = match command {
            Command::PublishApplication { .. } => return Err(WorkbenchError::Denied),
            Command::List { session, .. } if session == access.session => {
                let _authority = current()?;
                return store.list(&access).map(Reply::Keys);
            }
            Command::List { .. } => return Err(WorkbenchError::Denied),
            Command::Get { key } => {
                let _authority = current()?;
                return store.get(&access, &key).map(Reply::Document);
            }
            Command::Receipt { key, request_id } => {
                let _authority = current()?;
                return store
                    .receipt(&access, &key, &request_id)
                    .map(Reply::Receipt);
            }
            Command::Create {
                document,
                request_id,
            } => store.create_commit_checked(&access, document, &request_id, current)?,
            Command::Import {
                key,
                artifact_id,
                request_id,
                format,
            } => {
                let artifacts =
                    crate::artifacts::ArtifactStore::shared().ok_or(WorkbenchError::Denied)?;
                let (record, bytes) = {
                    access.authorize(Action::Create, &key)?;
                    access.authorize(Action::Read, &key)?;
                    store.check_source(
                        &access.session,
                        instance.ok_or(WorkbenchError::Denied)?,
                        &artifact_id,
                    )?;
                    drop(current()?);
                    tokio::runtime::Handle::current()
                        .block_on(artifacts.read_with_limit(
                            &access.session,
                            &artifact_id,
                            8 * 1024 * 1024,
                        ))
                        .map_err(|e| match e {
                            crate::artifacts::ArtifactError::TooLarge { .. } => {
                                WorkbenchError::TooLarge
                            }
                            _ => WorkbenchError::Denied,
                        })?
                };
                if record.session_key != access.session || record.id != artifact_id {
                    return Err(WorkbenchError::Denied);
                }
                let body = formats::import_office(format, &bytes)?;
                store.import(
                    &access,
                    Document {
                        key,
                        body,
                        revision: Revision(0),
                    },
                    &request_id,
                    artifact_id,
                    current,
                )?
            }
            Command::Export {
                key,
                revision,
                request_id,
                format,
            } => {
                let artifacts =
                    crate::artifacts::ArtifactStore::shared().ok_or(WorkbenchError::Denied)?;
                let pin = || {
                    let guard = current()?;
                    let member = access
                        .project
                        .as_ref()
                        .map(|project| {
                            crate::projects::roster::try_pin_member(project, &access.subject)
                                .ok_or(WorkbenchError::Denied)
                        })
                        .transpose()?;
                    Ok((guard, member))
                };
                return store
                    .export(
                        &access,
                        ExportReceipt {
                            key,
                            revision,
                            request_id,
                            format,
                            artifact_id: String::new(),
                        },
                        &pin,
                        |receipt, bytes, digest| {
                            tokio::runtime::Handle::current().block_on(
                                crate::builtin_tools::artifact_publish::publish_office(
                                    artifacts,
                                    receipt,
                                    bytes,
                                    digest,
                                    || pin().ok(),
                                ),
                            )
                        },
                    )
                    .map(Reply::Exported);
            }
            Command::Apply { edit } => store.apply_commit_checked(&access, edit, current)?,
        };
        Ok(match commit {
            Commit::Written(r) => Reply::Written(r),
            Commit::Replay(r) => Reply::Receipt(Some(r)),
        })
    }
}
