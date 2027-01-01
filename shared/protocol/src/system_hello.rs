//! system.hello protocol handshake DTOs
//!
//! Pure type definitions shared between `aleph-server` and the NSH desktop client.
//! No I/O or runtime dependencies.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Protocol version for the system.hello handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: u32,
    pub minor: u32,
}

/// Client identification block sent by the NSH desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHello {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub ui_runtime: String,
}

/// Server identification block returned by aleph-server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHello {
    pub name: String,
    pub version: String,
}

/// Connection limits returned by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloLimits {
    pub max_message_bytes: u64,
    pub max_inflight_requests: u32,
}

/// Optional capabilities negotiated during the system.hello handshake.
///
/// Unknown variant strings from future server versions are preserved on
/// deserialization so they do not break older clients that only understand a
/// subset of features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Feature {
    /// Event replay from a stored stream offset.
    EventReplay,
    /// Point-in-time capability snapshots.
    Snapshot,
    /// Binary framing over the WebSocket channel.
    BinaryChannel,
    /// Live server push of admitted event notifications (id-less frames) on a
    /// v1 endpoint. No replay: a gap is recovered by refetching a snapshot.
    LiveEvents,
    /// V1 presentation-only chat tool events, in addition to `live_events`.
    ChatTranscript,
    /// Accept larger message bodies in correlated Desktop IPC history replies.
    DesktopLongHistory,
    /// Caller-private workspace tray operations.
    WorkspaceTray,
    WorkspaceV1,
    /// The Panel can decode the sheet workspace descriptor in a snapshot.
    WorkspaceSheetV1,
    WorkspaceDesignV1,
    WorkspaceDesignReviewV1,
    WorkspaceDocumentV1,
    WorkspaceCatalogV1,
    WorkspaceCatalogV2,
    WorkspaceAppsV1,
    WorkspaceSelectionV2,
    WorkspaceSelectionV3,
    WorkspaceSelectionV4,
    WorkspaceTradeV1,
    /// Simulation reads encode bar and fill timestamps as decimal u64 strings.
    WorkspaceTradeTimeV1,
    /// An unrecognized feature string from a newer version.
    Unknown(String),
}

impl Serialize for Feature {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Feature::EventReplay => s.serialize_str("event_replay"),
            Feature::Snapshot => s.serialize_str("snapshot"),
            Feature::BinaryChannel => s.serialize_str("binary_channel"),
            Feature::LiveEvents => s.serialize_str("live_events"),
            Feature::ChatTranscript => s.serialize_str("chat_transcript"),
            Feature::DesktopLongHistory => s.serialize_str("desktop_long_history"),
            Feature::WorkspaceV1 => s.serialize_str("workspace_v1"),
            Feature::WorkspaceSheetV1 => s.serialize_str("workspace_sheet_v1"),
            Feature::WorkspaceDesignV1 => s.serialize_str("workspace_design_v1"),
            Feature::WorkspaceDesignReviewV1 => s.serialize_str("workspace_design_review_v1"),
            Feature::WorkspaceDocumentV1 => s.serialize_str("workspace_document_v1"),
            Feature::WorkspaceCatalogV1 => s.serialize_str("workspace_catalog_v1"),
            Feature::WorkspaceCatalogV2 => s.serialize_str("workspace_catalog_v2"),
            Feature::WorkspaceAppsV1 => s.serialize_str("workspace_apps_v1"),
            Feature::WorkspaceSelectionV2 => s.serialize_str("workspace_selection_v2"),
            Feature::WorkspaceSelectionV3 => s.serialize_str("workspace_selection_v3"),
            Feature::WorkspaceSelectionV4 => s.serialize_str("workspace_selection_v4"),
            Feature::WorkspaceTradeV1 => s.serialize_str("workspace_trade_v1"),
            Feature::WorkspaceTradeTimeV1 => s.serialize_str("workspace_trade_time_v1"),
            Feature::WorkspaceTray => s.serialize_str("workspace_tray"),
            Feature::Unknown(name) => s.serialize_str(name),
        }
    }
}

impl<'de> Deserialize<'de> for Feature {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "event_replay" => Feature::EventReplay,
            "snapshot" => Feature::Snapshot,
            "binary_channel" => Feature::BinaryChannel,
            "live_events" => Feature::LiveEvents,
            "chat_transcript" => Feature::ChatTranscript,
            "desktop_long_history" => Feature::DesktopLongHistory,
            "workspace_v1" => Feature::WorkspaceV1,
            "workspace_sheet_v1" => Feature::WorkspaceSheetV1,
            "workspace_design_v1" => Feature::WorkspaceDesignV1,
            "workspace_design_review_v1" => Feature::WorkspaceDesignReviewV1,
            "workspace_document_v1" => Feature::WorkspaceDocumentV1,
            "workspace_catalog_v1" => Feature::WorkspaceCatalogV1,
            "workspace_catalog_v2" => Feature::WorkspaceCatalogV2,
            "workspace_apps_v1" => Feature::WorkspaceAppsV1,
            "workspace_selection_v2" => Feature::WorkspaceSelectionV2,
            "workspace_selection_v3" => Feature::WorkspaceSelectionV3,
            "workspace_selection_v4" => Feature::WorkspaceSelectionV4,
            "workspace_trade_v1" => Feature::WorkspaceTradeV1,
            "workspace_trade_time_v1" => Feature::WorkspaceTradeTimeV1,
            "workspace_tray" => Feature::WorkspaceTray,
            _ => Feature::Unknown(s),
        })
    }
}

impl Feature {
    /// Returns true if this is a known (non-unknown) feature variant.
    pub fn is_known(&self) -> bool {
        matches!(
            self,
            Feature::EventReplay
                | Feature::Snapshot
                | Feature::BinaryChannel
                | Feature::LiveEvents
                | Feature::ChatTranscript
                | Feature::DesktopLongHistory
                | Feature::WorkspaceTray
                | Feature::WorkspaceV1
                | Feature::WorkspaceSheetV1
                | Feature::WorkspaceDesignV1
                | Feature::WorkspaceDesignReviewV1
                | Feature::WorkspaceDocumentV1
                | Feature::WorkspaceCatalogV1
                | Feature::WorkspaceCatalogV2
                | Feature::WorkspaceAppsV1
                | Feature::WorkspaceSelectionV2
                | Feature::WorkspaceSelectionV3
                | Feature::WorkspaceSelectionV4
                | Feature::WorkspaceTradeV1
                | Feature::WorkspaceTradeTimeV1
        )
    }
}

/// Parameters sent by the client in a system.hello request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol: ProtocolVersion,
    pub client: ClientHello,
    pub features: Vec<Feature>,
}

/// Result returned by the server for a successful system.hello exchange.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol: ProtocolVersion,
    pub server: ServerHello,
    pub connection_id: String,
    pub features: Vec<Feature>,
    pub limits: HelloLimits,
    /// Opaque, stable per-user value for client-side storage keys (Panel
    /// layout). It is not an identity: clients must not derive authority
    /// from it. Absent on legacy `/ws` and when the Gateway has no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Desktop IPC startup snapshot. Omitted for configured and remote clients.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_ai_required: bool,
}

/// Select the latest version both peers support within the same major.
pub fn negotiate_version(
    client: &ProtocolVersion,
    server: &ProtocolVersion,
) -> Option<ProtocolVersion> {
    (client.major == server.major).then(|| ProtocolVersion {
        major: server.major,
        minor: client.minor.min(server.minor),
    })
}

/// Recheck the full summary grant before projecting an application.
pub fn admits_workspace_apps(features: &[Feature]) -> bool {
    use Feature::*;
    [
        WorkspaceAppsV1,
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
    ]
    .iter()
    .all(|feature| features.contains(feature))
}

/// Check the full grant again when admitting a design review operation.
pub fn admits_design_review(features: &[Feature]) -> bool {
    use Feature::*;
    [
        WorkspaceDesignReviewV1,
        WorkspaceV1,
        WorkspaceDesignV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
    ]
    .iter()
    .all(|feature| features.contains(feature))
}

/// A v3 grant only covers the sources negotiated by this connection.
pub fn admits_selection_v3(
    features: &[Feature],
    component: &crate::workbench::selection::Component,
) -> bool {
    use crate::workbench::selection::Component;
    use Feature::*;
    [
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
        WorkspaceSelectionV3,
    ]
    .iter()
    .all(|feature| features.contains(feature))
        && match component {
            Component::Paragraph => features.contains(&WorkspaceDocumentV1),
            Component::Chart => {
                features.contains(&WorkspaceTradeV1) && features.contains(&WorkspaceTradeTimeV1)
            }
            _ => false,
        }
}

/// Wire support only. Research access must be checked separately by the gateway.
pub fn admits_selection_v4(features: &[Feature]) -> bool {
    use Feature::*;
    [
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
        WorkspaceSelectionV4,
    ]
    .iter()
    .all(|feature| features.contains(feature))
}

/// Select distinct implemented features in the client's preference order.
pub fn negotiate_features(requested: &[Feature], implemented: &[Feature]) -> Vec<Feature> {
    let mut negotiated = Vec::new();
    for feature in requested {
        if feature.is_known() && implemented.contains(feature) && !negotiated.contains(feature) {
            negotiated.push(feature.clone());
        }
    }
    if !negotiated.contains(&Feature::LiveEvents) {
        negotiated.retain(|feature| *feature != Feature::ChatTranscript);
    }
    if !negotiated.contains(&Feature::WorkspaceCatalogV1) {
        negotiated.retain(|feature| *feature != Feature::WorkspaceCatalogV2);
    }
    if !negotiated.contains(&Feature::WorkspaceV1)
        || !negotiated.contains(&Feature::WorkspaceCatalogV2)
        || !negotiated.contains(&Feature::ChatTranscript)
    {
        negotiated.retain(|feature| *feature != Feature::WorkspaceSelectionV2);
    }
    use crate::workbench::selection::Component;
    if !admits_selection_v3(&negotiated, &Component::Paragraph)
        && !admits_selection_v3(&negotiated, &Component::Chart)
    {
        negotiated.retain(|feature| *feature != Feature::WorkspaceSelectionV3);
    }
    if !admits_selection_v4(&negotiated) {
        negotiated.retain(|feature| *feature != Feature::WorkspaceSelectionV4);
    }
    if !admits_workspace_apps(&negotiated) {
        negotiated.retain(|feature| *feature != Feature::WorkspaceAppsV1);
    }
    if !admits_design_review(&negotiated) {
        negotiated.retain(|feature| *feature != Feature::WorkspaceDesignReviewV1);
    }
    negotiated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_apps_require_the_complete_grant_on_both_peers() {
        use Feature::*;
        let apps: Feature = serde_json::from_str(r#""workspace_apps_v1""#).unwrap();
        assert_eq!(apps, WorkspaceAppsV1);
        assert_eq!(
            serde_json::to_string(&apps).unwrap(),
            r#""workspace_apps_v1""#
        );
        let all = [
            apps,
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
        ];
        let subsets: Vec<Vec<_>> = (0..1 << all.len())
            .map(|mask| {
                all.iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .map(|(_, feature)| feature.clone())
                    .collect()
            })
            .collect();
        for client in &subsets {
            assert_eq!(admits_workspace_apps(client), client == &all);
            for server in &subsets {
                let grant = negotiate_features(client, server);
                let expected = client == &all && server == &all;
                assert_eq!(grant.contains(&WorkspaceAppsV1), expected);
                assert_eq!(admits_workspace_apps(&grant), expected);
            }
        }
        let mut legacy = all.clone();
        legacy[0] = Unknown("workspace_apps_v1".into());
        assert!(!admits_workspace_apps(&legacy));
        for grant in [
            negotiate_features(&legacy, &all),
            negotiate_features(&all, &legacy),
        ] {
            assert_eq!(grant, all[1..]);
        }
    }

    #[test]
    fn design_review_requires_both_peers_to_support_every_dependency() {
        use Feature::*;
        let review: Feature = serde_json::from_str(r#""workspace_design_review_v1""#).unwrap();
        assert!(review.is_known());
        assert_eq!(
            serde_json::to_string(&review).unwrap(),
            r#""workspace_design_review_v1""#
        );
        let all = [
            review.clone(),
            WorkspaceV1,
            WorkspaceDesignV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
        ];
        let subsets: Vec<Vec<_>> = (0..1 << all.len())
            .map(|mask| {
                all.iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .map(|(_, feature)| feature.clone())
                    .collect()
            })
            .collect();
        for requested in &subsets {
            assert_eq!(admits_design_review(requested), requested == &all);
            for implemented in &subsets {
                let granted = negotiate_features(requested, implemented);
                assert_eq!(
                    granted.contains(&review),
                    requested == &all && implemented == &all
                );
            }
        }
        let mut repeated = all.to_vec();
        repeated.extend([Unknown("workspace_design_review_v2".into()), review]);
        assert_eq!(negotiate_features(&repeated, &repeated), all);
    }

    #[test]
    fn workspace_selection_v3_requires_history_and_one_complete_source() {
        use Feature::*;
        let v3: Feature = serde_json::from_str(r#""workspace_selection_v3""#).unwrap();
        for source in [
            vec![WorkspaceDocumentV1],
            vec![WorkspaceTradeV1, WorkspaceTradeTimeV1],
        ] {
            let mut all = vec![
                WorkspaceV1,
                WorkspaceCatalogV1,
                WorkspaceCatalogV2,
                LiveEvents,
                ChatTranscript,
                v3.clone(),
            ];
            all.extend(source);
            assert_eq!(negotiate_features(&all, &all), all);
            for i in 0..all.len() {
                let mut missing = all.clone();
                missing.remove(i);
                assert!(!negotiate_features(&missing, &all).contains(&v3));
                assert!(!negotiate_features(&all, &missing).contains(&v3));
            }
            all.extend([
                WorkspaceDocumentV1,
                WorkspaceTradeV1,
                WorkspaceTradeTimeV1,
                v3.clone(),
            ]);
            assert_eq!(
                negotiate_features(&all, &all)
                    .iter()
                    .filter(|f| **f == v3)
                    .count(),
                1
            );
        }
        assert_eq!(
            serde_json::to_string(&v3).unwrap(),
            r#""workspace_selection_v3""#
        );
    }

    #[test]
    fn workspace_selection_v3_does_not_share_grants_between_sources() {
        use crate::workbench::selection::Component;
        use Feature::*;
        for mask in 0..8 {
            let mut features = vec![
                WorkspaceV1,
                WorkspaceCatalogV1,
                WorkspaceCatalogV2,
                LiveEvents,
                ChatTranscript,
                WorkspaceSelectionV3,
            ];
            for (bit, feature) in [
                (1, WorkspaceDocumentV1),
                (2, WorkspaceTradeV1),
                (4, WorkspaceTradeTimeV1),
            ] {
                if mask & bit != 0 {
                    features.push(feature);
                }
            }
            let granted = negotiate_features(&features, &features);
            assert_eq!(negotiate_features(&granted, &features), granted);
            assert_eq!(
                admits_selection_v3(&granted, &Component::Paragraph),
                mask & 1 != 0
            );
            assert_eq!(
                admits_selection_v3(&granted, &Component::Chart),
                mask & 6 == 6
            );
            assert!(!admits_selection_v3(&granted, &Component::Grid));
            assert!(!admits_selection_v3(&granted, &Component::Diff));
        }
    }

    #[test]
    fn workspace_selection_v2_requires_explicit_support_and_history() {
        use Feature::*;
        let lines: Feature = serde_json::from_str(r#""workspace_selection_v2""#).unwrap();
        let all = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            lines.clone(),
        ];
        assert_eq!(negotiate_features(&all, &all), all);
        for i in 0..all.len() {
            let mut missing = all.to_vec();
            missing.remove(i);
            assert!(!negotiate_features(&missing, &all).contains(&lines));
            assert!(!negotiate_features(&all, &missing).contains(&lines));
        }
        assert_eq!(
            serde_json::to_string(&lines).unwrap(),
            r#""workspace_selection_v2""#
        );
    }

    #[test]
    fn version_uses_lower_minor_and_rejects_major_mismatch() {
        let v1_0 = ProtocolVersion { major: 1, minor: 0 };
        let v1_3 = ProtocolVersion { major: 1, minor: 3 };
        let v1_max = ProtocolVersion {
            major: 1,
            minor: u32::MAX,
        };
        let v2_0 = ProtocolVersion { major: 2, minor: 0 };
        assert_eq!(negotiate_version(&v1_0, &v1_3), Some(v1_0.clone()));
        assert_eq!(negotiate_version(&v1_max, &v1_0), Some(v1_0.clone()));
        assert_eq!(negotiate_version(&v2_0, &v1_0), None);
    }

    #[test]
    fn catalog_v2_requires_negotiated_v1_and_preserves_unknown_names() {
        use Feature::{WorkspaceCatalogV1 as V1, WorkspaceCatalogV2 as V2};
        let wire = r#"["workspace_catalog_v2","workspace_catalog_v3","workspace_catalog_v1"]"#;
        let features: Vec<Feature> = serde_json::from_str(wire).unwrap();
        assert_eq!(
            features,
            [V2, Feature::Unknown("workspace_catalog_v3".into()), V1]
        );
        assert_eq!(serde_json::to_string(&features).unwrap(), wire);
        assert_eq!(negotiate_features(&features, &features), [V2, V1]);
        assert_eq!(negotiate_features(&features, &[V1]), [V1]);
        assert!(negotiate_features(&features, &[V2]).is_empty());
        assert!(negotiate_features(&[V2], &features).is_empty());
    }

    #[test]
    fn features_are_an_ordered_unique_intersection() {
        let requested = [
            Feature::Unknown("future".to_string()),
            Feature::BinaryChannel,
            Feature::Snapshot,
            Feature::BinaryChannel,
            Feature::EventReplay,
        ];
        let implemented = [
            Feature::Snapshot,
            Feature::BinaryChannel,
            Feature::Unknown("future".to_string()),
        ];
        assert_eq!(
            negotiate_features(&requested, &implemented),
            [Feature::BinaryChannel, Feature::Snapshot]
        );
        assert!(negotiate_features(&requested, &[]).is_empty());
    }

    #[test]
    fn transcript_negotiation_requires_live_events() {
        let implemented = [Feature::ChatTranscript, Feature::LiveEvents];
        assert!(negotiate_features(&[Feature::ChatTranscript], &implemented).is_empty());
        assert_eq!(negotiate_features(&implemented, &implemented), implemented);
    }

    #[test]
    fn hello_params_round_trip() {
        let params = HelloParams {
            protocol: ProtocolVersion { major: 1, minor: 0 },
            client: ClientHello {
                name: "aleph-nsh-desktop".to_string(),
                version: "0.1.0".to_string(),
                platform: "macos".to_string(),
                ui_runtime: "nsh".to_string(),
            },
            features: vec![
                Feature::EventReplay,
                Feature::Snapshot,
                Feature::Unknown("future".to_string()),
            ],
        };
        let json = serde_json::to_value(&params).unwrap();
        assert_eq!(
            json["features"],
            serde_json::json!(["event_replay", "snapshot", "future"])
        );
        let back: HelloParams = serde_json::from_value(json).unwrap();
        assert_eq!(back.protocol.major, 1);
        assert_eq!(back.client.name, "aleph-nsh-desktop");
        assert_eq!(back.features, params.features);
    }

    #[test]
    fn hello_result_round_trip() {
        let result = HelloResult {
            protocol: ProtocolVersion { major: 1, minor: 0 },
            server: ServerHello {
                name: "aleph-server".to_string(),
                version: "26.9.1".to_string(),
            },
            connection_id: "conn-001".to_string(),
            features: vec![Feature::EventReplay],
            limits: HelloLimits {
                max_message_bytes: 8_388_608,
                max_inflight_requests: 128,
            },
            first_ai_required: true,
            subject: Some("0123456789abcdef0123456789abcdef".to_string()),
        };
        let json = serde_json::to_value(&result).unwrap();
        let back: HelloResult = serde_json::from_value(json).unwrap();
        assert_eq!(back.server.name, "aleph-server");
        assert_eq!(back.connection_id, "conn-001");
        assert_eq!(back.subject, result.subject);
        assert!(back.first_ai_required);
    }

    #[test]
    fn hello_result_without_subject_round_trips_for_old_clients() {
        let wire = serde_json::json!({
            "protocol": {"major": 1, "minor": 0},
            "server": {"name": "aleph-server", "version": "26.9.1"},
            "connection_id": "conn-001",
            "features": [],
            "limits": {"max_message_bytes": 1, "max_inflight_requests": 1},
        });
        let back: HelloResult = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(back.subject, None);
        assert!(!back.first_ai_required);
        assert_eq!(serde_json::to_value(&back).unwrap(), wire);
    }

    #[test]
    fn selection_v4_requires_explicit_bilateral_support_and_history() {
        use Feature::*;
        let v4: Feature = serde_json::from_str(r#""workspace_selection_v4""#).unwrap();
        assert_eq!(v4, WorkspaceSelectionV4);
        assert!(v4.is_known());
        assert_eq!(
            serde_json::to_string(&v4).unwrap(),
            r#""workspace_selection_v4""#
        );
        let full = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            v4.clone(),
        ];
        assert_eq!(negotiate_features(&full, &full), full);
        for missing in &full {
            let partial: Vec<_> = full.iter().filter(|f| *f != missing).cloned().collect();
            assert!(!admits_selection_v4(&partial));
            assert!(!negotiate_features(&partial, &full).contains(&v4));
            assert!(!negotiate_features(&full, &partial).contains(&v4));
        }
    }
}
