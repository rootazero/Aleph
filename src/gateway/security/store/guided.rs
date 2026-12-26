//! Durable consent facts. No host, transport or callback runs inside these transactions.
use super::{current_timestamp_ms, shell_operators, tokens, SecurityStore};
use crate::approval::guided::{coordinator::*, AuthorizationView, Resource};
use aleph_desktop::shell_auth::NativeStatus;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use uuid::Uuid;

#[cfg(test)]
pub(crate) mod tests;
pub(crate) struct Actor {
    user: String,
    device: String,
    token: String,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Verification {
    pub id: Uuid,
    pub session: String,
    pub revision: u64,
    pub target: [u8; 32],
    pub generation: u64,
}

impl Actor {
    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn desktop(store: &SecurityStore) -> Result<Self, GrantError> {
        if crate::gateway::caller_identity::current_local_desktop_owner().as_deref()
            != Some(super::OWNER_USER_ID)
        {
            return Err(GrantError::Unauthorized);
        }
        Ok(Self {
            user: store.guided_principal("", "")?,
            device: String::new(),
            token: String::new(),
        })
    }

    /// IDs come from the authenticated connection, never from card parameters.
    pub(crate) fn from_connection(
        store: &SecurityStore,
        token: &str,
        device: &str,
    ) -> Result<Self, GrantError> {
        if token.is_empty() || device.is_empty() {
            return Err(GrantError::Unauthorized);
        }
        Ok(Self {
            user: store.guided_principal(token, device)?,
            token: token.into(),
            device: device.into(),
        })
    }
}

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS guided_intents(
 id TEXT PRIMARY KEY, tenant TEXT NOT NULL, root TEXT NOT NULL, step TEXT NOT NULL,
 requester TEXT NOT NULL, operator TEXT NOT NULL, refusal BLOB NOT NULL, scope BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS guided_attempts(
 id TEXT PRIMARY KEY, intent TEXT NOT NULL REFERENCES guided_intents(id), live TEXT NOT NULL,
 revision INTEGER NOT NULL DEFAULT 0, binding_generation INTEGER NOT NULL,
 provider_generation INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL,
 phase TEXT NOT NULL DEFAULT 'NotSubmitted', status TEXT NOT NULL DEFAULT 'AwaitingConsent'
);
CREATE UNIQUE INDEX IF NOT EXISTS guided_active_attempt ON guided_attempts(intent)
 WHERE phase IN ('NotSubmitted','SubmissionRecorded');
CREATE TABLE IF NOT EXISTS guided_refusals(
 refusal BLOB PRIMARY KEY, intent TEXT NOT NULL REFERENCES guided_intents(id), refused_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS guided_delegations(
 id TEXT PRIMARY KEY, issuer TEXT NOT NULL, device TEXT NOT NULL, token_id TEXT NOT NULL,
 scope BLOB NOT NULL, remaining INTEGER NOT NULL CHECK(remaining BETWEEN 0 AND 10),
 expires_at_ms INTEGER NOT NULL, revoked_at_ms INTEGER
);
CREATE TABLE IF NOT EXISTS guided_decisions(
 attempt TEXT NOT NULL REFERENCES guided_attempts(id), principal TEXT NOT NULL,
 device TEXT NOT NULL, token_id TEXT NOT NULL, choice TEXT NOT NULL,
 delegation TEXT REFERENCES guided_delegations(id), PRIMARY KEY(attempt,principal)
);
CREATE TABLE IF NOT EXISTS guided_events(
 attempt TEXT NOT NULL REFERENCES guided_attempts(id), revision INTEGER NOT NULL,
 kind TEXT NOT NULL, created_at_ms INTEGER NOT NULL, delivered_at_ms INTEGER,
 PRIMARY KEY(attempt,revision)
);
"#;

pub(super) const INTENT_CONTEXT_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS guided_intent_context(
 intent TEXT PRIMARY KEY REFERENCES guided_intents(id), session TEXT NOT NULL, call TEXT NOT NULL,
 original_card TEXT UNIQUE REFERENCES guided_attempts(id)
);
"#;

fn principal(db: &Connection, token: &str, device: &str) -> Result<String, GrantError> {
    // Empty provenance is reserved for the authenticated private Desktop transport.
    if token.is_empty() && device.is_empty() {
        return db
            .query_row(
                "SELECT user_id FROM users WHERE user_id=?1 AND status='active' AND role='admin'",
                [super::OWNER_USER_ID],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(GrantError::Unauthorized);
    }
    tokens::active_device_principal_on(db, token, device)?
        .map(|v| v.0)
        .ok_or(GrantError::Unauthorized)
}

fn authenticate(db: &Connection, actor: &Actor) -> Result<(), GrantError> {
    if principal(db, &actor.token, &actor.device)? != actor.user {
        return Err(GrantError::Unauthorized);
    }
    Ok(())
}

fn role(f: &Facts<'_>, user: &str) -> Result<(), GrantError> {
    if user != f.intent.key.requester && user != f.intent.operator {
        return Err(GrantError::Unauthorized);
    }
    Ok(())
}

fn check_binding(db: &Connection, f: &Facts<'_>) -> Result<(), GrantError> {
    let key = &f.intent.key;
    check_device_choice(
        db,
        &key.root,
        &key.requester,
        &key.resource,
        current_timestamp_ms(),
    )?;
    shell_operators::check_guided_binding(
        db,
        &f.key,
        f.binding_generation,
        &f.intent.operator,
        f.account,
    )
    .map_err(|_| GrantError::Stale)
}

fn check(db: &Connection, f: &Facts<'_>) -> Result<(), GrantError> {
    check_binding(db, f)?;
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM guided_refusals WHERE refusal=?1)",
        [f.refusal],
        |r| r.get(0),
    )? {
        return Err(GrantError::Refused);
    }
    Ok(())
}

fn ensure_not_in_flight(db: &Connection, f: &Facts<'_>) -> Result<(), GrantError> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM guided_intents i JOIN guided_attempts a ON a.intent=i.id
       WHERE i.refusal=?1 AND (a.phase='SubmissionRecorded' OR a.status='Unknown'))",
        [f.refusal],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(GrantError::Stale);
    }
    Ok(())
}

fn pending(
    db: &Connection,
    f: &Facts<'_>,
    id: &str,
    revision: Revision,
    now: i64,
) -> Result<i64, GrantError> {
    check_binding(db, f)?;
    db.query_row("SELECT a.expires_at_ms FROM guided_attempts a JOIN guided_intents i ON i.id=a.intent
        WHERE a.id=?1 AND a.revision=?2 AND a.live=?3 AND a.binding_generation=?4 AND a.provider_generation=?5
          AND a.phase='NotSubmitted' AND a.expires_at_ms>?6 AND i.id=?7 AND i.scope=?8 AND i.refusal=?9
          AND (NOT EXISTS(SELECT 1 FROM guided_refusals WHERE refusal=i.refusal)
               OR EXISTS(SELECT 1 FROM guided_intent_context WHERE intent=i.id AND original_card IS NOT NULL))",
        params![id, revision, f.live.to_string(), f.binding_generation, f.provider_generation,
                now, f.intent.id, f.scope, f.refusal], |r| r.get(0),
    ).optional()?.ok_or(GrantError::Stale)
}

// No installation exists yet. Changing the selected host or package version cannot reset cancellation.
fn check_device_choice(
    db: &Connection,
    root: &str,
    requester: &str,
    resource: &Resource,
    now: i64,
) -> Result<(), GrantError> {
    let resource = serde_json::to_vec(resource).map_err(|_| GrantError::Storage)?;
    let cancelled = db.query_row(
        "SELECT cancelled FROM guided_device_choices WHERE root=?1 AND requester=?2 AND resource=?3
            AND (cancelled=1 OR expires_at_ms>?4)",
        params![root, requester, resource, now], |r| r.get::<_, bool>(0),
    ).optional()?;
    match cancelled {
        Some(true) => Err(GrantError::Refused),
        Some(false) => Err(GrantError::Stale),
        None => Ok(()),
    }
}

fn cleanup(db: &Connection, now: i64) -> Result<(), GrantError> {
    db.execute(
        "DELETE FROM guided_device_choices WHERE cancelled=0 AND expires_at_ms<=?1",
        [now],
    )?;
    db.execute(
        "UPDATE guided_attempts SET phase='Observed',status='Unavailable',revision=revision+1
                WHERE phase='NotSubmitted' AND expires_at_ms<=?1",
        [now],
    )?;
    db.execute("UPDATE guided_delegations SET revoked_at_ms=?1 WHERE expires_at_ms<=?1 AND revoked_at_ms IS NULL",[now])?;
    Ok(())
}

impl SecurityStore {
    pub(crate) fn guided_tx<T>(
        &self,
        work: impl FnOnce(&Connection, i64) -> Result<T, GrantError>,
    ) -> Result<T, GrantError> {
        let mut db = self.conn.lock().map_err(|_| GrantError::Storage)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The degraded in-memory fallback must never issue or consume grants.
        if tx.path().is_none_or(str::is_empty) {
            return Err(GrantError::Storage);
        }
        let result = work(&tx, current_timestamp_ms())?;
        tx.commit()?;
        Ok(result)
    }
    pub(crate) fn begin_device_choice(
        &self,
        id: Uuid,
        root: &str,
        requester: &str,
        resource: &Resource,
        session: &str,
        impact: &str,
        until: i64,
    ) -> Result<(), GrantError> {
        self.guided_tx(|db, now| {
            if root.is_empty() || session.is_empty() || requester.is_empty() || until <= now {
                return Err(GrantError::Stale);
            }
            check_device_choice(db, root, requester, resource, now)?;
            let encoded = serde_json::to_vec(resource).map_err(|_| GrantError::Storage)?;
            db.execute(
                "INSERT INTO guided_device_choices(id,root,requester,resource,session,impact,expires_at_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(root,requester,resource) DO UPDATE SET
                id=excluded.id,session=excluded.session,impact=excluded.impact,expires_at_ms=excluded.expires_at_ms",
                params![id.to_string(), root, requester, encoded, session, impact, until],
            )?;
            Ok(())
        })
    }

    pub(crate) fn close_device_choice(&self, id: Uuid) -> Result<(), GrantError> {
        self.guided_tx(|db, _| {
            db.execute(
                "DELETE FROM guided_device_choices WHERE id=?1 AND cancelled=0",
                [id.to_string()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn cancel_device_choice(&self, id: Uuid, actor: &Actor) -> Result<(), GrantError> {
        self.guided_tx(|db, now| {
            authenticate(db, actor)?;
            let updated = db.execute(
                "UPDATE guided_device_choices SET cancelled=1
                 WHERE id=?1 AND requester=?2 AND cancelled=0 AND expires_at_ms>?3",
                params![id.to_string(), actor.user, now],
            )?;
            if updated != 1 {
                return Err(GrantError::Stale);
            }
            Ok(())
        })
    }

    pub(crate) fn device_choice_cancelled(&self, id: Uuid) -> Result<bool, GrantError> {
        self.guided_tx(|db, _| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM guided_device_choices WHERE id=?1 AND cancelled=1)",
                [id.to_string()],
                |r| r.get(0),
            )?)
        })
    }

    pub(crate) fn cancelled_device_choices(
        &self,
        actor: &Actor,
        id: Option<Uuid>,
    ) -> Result<Vec<(String, String, String)>, GrantError> {
        self.guided_tx(|db, _| {
            authenticate(db, actor)?;
            let mut query = db.prepare(
                "SELECT id, session, impact FROM guided_device_choices
                 WHERE requester=?1 AND cancelled=1 AND (?2 IS NULL OR id=?2)",
            )?;
            let cards = query.query_map(params![actor.user, id.map(|v| v.to_string())], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            Ok(cards.collect::<Result<_, _>>()?)
        })
    }

    pub(crate) fn reapply_device_choice(
        &self,
        id: Uuid,
        actor: &Actor,
        session: &str,
    ) -> Result<(), GrantError> {
        self.guided_tx(|db, _| {
            authenticate(db, actor)?;
            let removed = db.execute(
                "DELETE FROM guided_device_choices
                 WHERE id=?1 AND requester=?2 AND session=?3 AND cancelled=1",
                params![id.to_string(), actor.user, session],
            )?;
            if removed != 1 {
                return Err(GrantError::Stale);
            }
            Ok(())
        })
    }

    pub(crate) fn cleanup_guided(&self) -> Result<(), GrantError> {
        self.guided_tx(cleanup)
    }
    fn guided_principal(&self, token: &str, device: &str) -> Result<String, GrantError> {
        self.guided_tx(|db, _| principal(db, token, device))
    }
    pub(crate) fn guided_verifications(
        &self,
        actor: &Actor,
    ) -> Result<Vec<Verification>, GrantError> {
        self.guided_tx(|db,_|{
            authenticate(db,actor)?;
            let mut query=db.prepare("SELECT a.id,c.session,a.revision,n.target,a.binding_generation FROM guided_attempts a
                JOIN guided_native n ON n.attempt=a.id JOIN guided_intents i ON i.id=a.intent
                JOIN guided_intent_context c ON c.intent=i.id
                WHERE i.requester=?1 AND a.phase='SubmissionRecorded' AND a.status='Unknown'
                AND a.cancelled=0 AND a.refused=0 AND NOT EXISTS(SELECT 1 FROM guided_refusals r
                    WHERE r.refusal=i.refusal AND (c.original_card IS NULL OR r.intent=i.id))
                ORDER BY a.rowid DESC")?;
            let mut rows=query.query([actor.user()])?;
            let mut views=Vec::new();
            while let Some(row)=rows.next()? {
                views.push(Verification{id:row.get::<_,String>(0)?.parse().map_err(|_|GrantError::Storage)?,session:row.get(1)?,revision:row.get(2)?,target:row.get(3)?,generation:row.get(4)?});
            }
            Ok(views)
        })
    }
    pub(crate) fn list_guided(&self, actor: &Actor) -> Result<Vec<serde_json::Value>, GrantError> {
        self.guided_tx(|db,now| {
            authenticate(db,actor)?;
            let mut stmt=db.prepare("SELECT id,remaining,expires_at_ms,hex(scope),hex(installation),impact FROM guided_delegations LEFT JOIN guided_delegation_details ON grant_id=id WHERE issuer=?1 AND revoked_at_ms IS NULL AND remaining>0 AND expires_at_ms>?2 ORDER BY expires_at_ms,id")?;
            let rows=stmt.query_map(params![actor.user,now],|r|Ok(serde_json::json!({"id":r.get::<_,String>(0)?,"remaining":r.get::<_,u8>(1)?,"expires_at_ms":r.get::<_,i64>(2)?,"scope":r.get::<_,String>(3)?,"device":r.get::<_,String>(4)?,"impact":r.get::<_,Option<String>>(5)?})))?;
            Ok(rows.collect::<Result<Vec<_>,_>>()?)
        })
    }

    pub(crate) fn guided_audit(&self, actor: &Actor) -> Result<Vec<serde_json::Value>, GrantError> {
        self.guided_tx(|db, now| {
            authenticate(db, actor)?;
            let mut query = db.prepare("SELECT id, hex(installation), impact, issued_at_ms,
                initial_uses-remaining, CASE WHEN revoked_at_ms < expires_at_ms THEN revoked_at_ms END, expires_at_ms,
                CASE WHEN revoked_at_ms < expires_at_ms THEN 'revoked'
                     WHEN remaining=0 THEN 'consumed' WHEN expires_at_ms<=?2 THEN 'expired'
                     ELSE 'active' END
                FROM guided_delegations JOIN guided_delegation_details ON grant_id=id
                WHERE issuer=?1 ORDER BY issued_at_ms DESC,id LIMIT 100")?;
            let rows = query.query_map(params![actor.user,now], |r| Ok(serde_json::json!({
                "id":r.get::<_,String>(0)?,"device":r.get::<_,String>(1)?,"impact":r.get::<_,String>(2)?,
                "issued_at_ms":r.get::<_,i64>(3)?,"used":r.get::<_,u8>(4)?,"revoked_at_ms":r.get::<_,Option<i64>>(5)?,
                "expires_at_ms":r.get::<_,i64>(6)?,"state":r.get::<_,String>(7)?
            })))?;
            Ok(rows.collect::<Result<Vec<_>,_>>()?)
        })
    }

    pub(crate) fn guided_view(
        &self,
        f: &Facts<'_>,
        actor: &Actor,
        id: Uuid,
    ) -> Result<AuthorizationView, GrantError> {
        self.guided_tx(|db,now|{
            authenticate(db,actor)?;
            role(f,actor.user())?;
            let id=id.to_string();
            let (revision,answered)=db.query_row("SELECT revision,EXISTS(SELECT 1 FROM guided_decisions WHERE attempt=?1 AND principal=?2) FROM guided_attempts WHERE id=?1",params![id,actor.user],|r|Ok((r.get(0)?,r.get::<_,bool>(1)?)))?;
            let until=pending(db,f,&id,revision,now)?;
            Ok(AuthorizationView{id,revision,status:NativeStatus::AwaitingConsent,device:f.key.installation,ingress:f.intent.ingress,impact:f.impact.clone(),remaining_ms:(until-now) as u64,can_decide:!answered})
        })
    }

    pub(crate) fn issue_guided(
        &self,
        f: &Facts<'_>,
        actor: &Actor,
        limits: Delegation,
        card: Option<(Uuid, Revision)>,
    ) -> Result<Uuid, GrantError> {
        self.guided_tx(|db, now| {
            check(db, f)?;
            authenticate(db, actor)?;
            role(f, &actor.user)?;
            if let Some((id,revision))=card {
                pending(db,f,&id.to_string(),revision,now)?;
                db.execute("UPDATE guided_attempts SET revision=revision+1 WHERE id=?1",[id.to_string()])?;
            }
            let id = Uuid::new_v4();
            db.execute(
                "INSERT INTO guided_delegations(id,issuer,device,token_id,scope,remaining,expires_at_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![id.to_string(), actor.user, actor.device, actor.token, f.scope,
                        limits.uses, now + limits.ttl.as_millis() as i64],
            )?;
            db.execute("INSERT INTO guided_delegation_details VALUES(?1,?2,?3,?4,?5)",
                params![id.to_string(), f.key.installation, f.impact, now, limits.uses])?;
            Ok(id)
        })
    }

    pub(crate) fn revoke_guided(&self, actor: &Actor, id: Uuid) -> Result<(), GrantError> {
        self.guided_tx(|db, now| {
            authenticate(db, actor)?;
            let changed = db.execute(
                "UPDATE guided_delegations SET revoked_at_ms=?1
                 WHERE issuer=?2 AND id=?3 AND revoked_at_ms IS NULL",
                params![now, actor.user, id.to_string()],
            )?;
            if changed != 1 {
                return Err(GrantError::Unauthorized);
            }
            Ok(())
        })
    }

    pub(crate) fn begin_guided(
        &self,
        f: &Facts<'_>,
        deadline: Option<i64>,
        delegations: &[Uuid],
        reapply: Option<(AttemptId, &str, &Actor)>,
        interrupted: Option<(AttemptId, [u8; 32])>,
    ) -> Result<(AttemptId, String), GrantError> {
        self.guided_tx(|db, now| {
            let i = f.intent;
            let (card, intent_id) = if let Some((card, original, actor)) = reapply {
                authenticate(db, actor)?;
                check_binding(db, f)?;
                if actor.user != i.key.requester || !delegations.is_empty() || !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM guided_attempts a JOIN guided_intents i ON a.intent=i.id
                     JOIN guided_decisions d ON d.attempt=a.id JOIN guided_refusals r ON r.refusal=i.refusal
                     LEFT JOIN guided_intent_context c ON c.intent=i.id
                     WHERE a.id=?1 AND i.id=?2 AND i.refusal=?3 AND i.scope=?4 AND i.step=?5
                       AND (c.intent IS NULL OR c.session=?6)
                       AND a.phase='Observed' AND a.status='Denied' AND d.choice='Refused'
                       AND r.intent=i.id AND c.original_card IS NULL)",
                    params![card.to_string(), original, f.refusal, f.scope, i.step, i.session], |r| r.get::<_,bool>(0))? {
                    return Err(GrantError::Unauthorized);
                }
                let card = card.to_string();
                let existing = db.query_row(
                    "SELECT intent FROM guided_intent_context WHERE original_card=?1",
                    [&card], |r| r.get::<_, String>(0),
                ).optional()?;
                (Some(card), existing.unwrap_or_else(|| i.id.clone()))
            } else {
                // Only the interrupted attempt's own intent can retain its reapplication link.
                let card = if let Some((previous, _)) = interrupted {
                    db.query_row(
                        "SELECT c.original_card FROM guided_attempts a JOIN guided_intent_context c ON c.intent=a.intent
                         JOIN guided_attempts original ON original.id=c.original_card
                         JOIN guided_refusals r ON r.intent=original.intent
                         WHERE a.id=?1 AND a.intent=?2 AND r.refusal=?3 AND original.refused=1",
                        params![previous.to_string(), i.id, f.refusal], |r| r.get::<_, String>(0),
                    ).optional()?
                } else {
                    None
                };
                if card.is_some() {
                    check_binding(db, f)?;
                } else {
                    check(db, f)?;
                }
                (card, i.id.clone())
            };
            ensure_not_in_flight(db,f)?;
            // A fresh provider may replace an interrupted attempt only if the
            // old scope matches every other fact and no choice is carried over.
            if let Some((previous,prior_scope))=interrupted {
                if reapply.is_some() || !delegations.is_empty() || db.execute("UPDATE guided_intents SET scope=?1 WHERE id=?2 AND scope=?3 AND EXISTS(
                    SELECT 1 FROM guided_attempts a JOIN guided_events e ON a.id=e.attempt AND a.revision=e.revision
                    WHERE a.intent=?2 AND a.id=?4 AND e.kind='Interrupted' AND a.cancelled=0 AND a.refused=0 AND NOT EXISTS(SELECT 1 FROM guided_attempts b WHERE b.intent=?2 AND b.rowid>a.rowid))",params![f.scope,intent_id,prior_scope,previous.to_string()])?!=1 {return Err(GrantError::Stale);}
            }
            let until = deadline.unwrap_or(i64::MAX).min(now + 180_000);
            if until <= now { return Err(GrantError::Stale); }
            let id = Uuid::new_v4();
            let inserted = db.execute(
                "INSERT INTO guided_intents(id,tenant,root,step,requester,operator,refusal,scope)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(id) DO NOTHING",
                params![intent_id, i.tenant, i.key.root, i.step, i.key.requester, i.operator, f.refusal, f.scope],
            )?;
            if inserted == 1 {
                db.execute("INSERT INTO guided_intent_context(intent,session,call,original_card) VALUES(?1,?2,?3,?4)",
                    params![intent_id, i.session, i.call, card])?;
            } else if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM guided_intents i JOIN guided_intent_context c ON c.intent=i.id
                 WHERE i.id=?1 AND i.tenant=?2 AND i.root=?3 AND i.step=?4 AND i.requester=?5 AND i.operator=?6
                   AND i.refusal=?7 AND i.scope=?8 AND c.session=?9 AND c.call=?10 AND c.original_card IS ?12
                   AND NOT EXISTS(SELECT 1 FROM guided_attempts a WHERE a.intent=i.id AND
                     (a.phase!='Observed' OR a.status!='Unavailable' OR a.expires_at_ms>?11 OR
                      EXISTS(SELECT 1 FROM guided_events e WHERE e.attempt=a.id AND e.kind='SubmissionRecorded'))))",
                params![intent_id, i.tenant, i.key.root, i.step, i.key.requester, i.operator,
                        f.refusal, f.scope, i.session, i.call, now, card],
                |r| r.get::<_,bool>(0))? {
                return Err(GrantError::Stale);
            }
            db.execute(
                "INSERT INTO guided_attempts(id,intent,live,binding_generation,provider_generation,expires_at_ms)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![id.to_string(), intent_id, f.live.to_string(), f.binding_generation,
                        f.provider_generation, until],
            )?;
            db.execute("INSERT INTO guided_native VALUES(?1,?2)",params![id.to_string(),i.target_digest])?;
            for d in delegations {
                let inserted = db.execute(
                    "INSERT INTO guided_decisions(attempt,principal,device,token_id,choice,delegation)
                     SELECT ?1,issuer,device,token_id,'Delegated',id FROM guided_delegations
                     WHERE id=?2 AND scope=?3 AND issuer IN (?4,?5)
                       AND revoked_at_ms IS NULL AND remaining>0 AND expires_at_ms>?6",
                    params![id.to_string(), d.to_string(), f.scope, i.key.requester, i.operator, now],
                )?;
                if inserted != 1 { return Err(GrantError::Unauthorized); }
            }
            Ok((id, intent_id))
        })
    }

    pub(crate) fn decide_guided(
        &self,
        f: &Facts<'_>,
        id: AttemptId,
        revision: Revision,
        actor: &Actor,
        choice: Choice,
    ) -> Result<AuthorizationView, GrantError> {
        self.guided_tx(|db, now| {
            let id = id.to_string();
            let until = pending(db, f, &id, revision, now)?;
            authenticate(db, actor)?;
            role(f, &actor.user)?;
            if choice == Choice::Cancel {
                db.execute("UPDATE guided_attempts SET phase='Observed',status='Denied',cancelled=1,
                    revision=revision+1 WHERE id=?1", [&id])?;
                db.execute("INSERT INTO guided_events(attempt,revision,kind,created_at_ms)
                    VALUES(?1,?2,'Observation',?3)", params![id,revision+1,now])?;
                return Ok(AuthorizationView { id,revision:revision+1,status:NativeStatus::Denied,
                    device:f.key.installation, ingress:f.intent.ingress, impact:f.impact.clone(),
                    remaining_ms:0, can_decide:false });
            }
            let refused = choice == Choice::Refuse;
            if !refused && db.query_row("SELECT EXISTS(SELECT 1 FROM guided_decisions WHERE attempt=?1 AND principal=?2 AND choice='Approved')",params![id,actor.user],|r|r.get::<_,bool>(0))? {return Err(GrantError::Stale);}
            db.execute(
                "INSERT INTO guided_decisions(attempt,principal,device,token_id,choice)
                 VALUES(?1,?2,?3,?4,?5) ON CONFLICT(attempt,principal) DO UPDATE SET
                 device=excluded.device,token_id=excluded.token_id,choice=excluded.choice,delegation=NULL",
                params![id, actor.user, actor.device, actor.token, if refused {"Refused"} else {"Approved"}],
            )?;
            if refused {
                db.execute("INSERT INTO guided_refusals VALUES(?1,?2,?3) ON CONFLICT(refusal) DO NOTHING", params![f.refusal, f.intent.id, now])?;
                db.execute(
                    "UPDATE guided_attempts SET phase='Observed',status='Denied',refused=1,revision=revision+1
                     WHERE phase='NotSubmitted' AND intent IN
                     (SELECT id FROM guided_intents WHERE refusal=?1)",
                    [f.refusal],
                )?;
                db.execute("INSERT INTO guided_events(attempt,revision,kind,created_at_ms) VALUES(?1,?2,'Observation',?3)",params![id,revision+1,now])?;
            } else {
                db.execute("UPDATE guided_attempts SET revision=revision+1 WHERE id=?1", [&id])?;
            }
            Ok(AuthorizationView {
                id, revision: revision + 1,
                status: if refused { NativeStatus::Denied } else { NativeStatus::AwaitingConsent },
                device: f.key.installation, ingress: f.intent.ingress, impact: f.impact.clone(),
                remaining_ms: (until - now) as u64, can_decide: false,
            })
        })
    }

    pub(crate) fn guided_ready(
        &self,
        f: &Facts<'_>,
        id: Uuid,
        apply: bool,
    ) -> Result<bool, GrantError> {
        self.guided_tx(|db,now| {
            let id=id.to_string();
            let revision=db.query_row("SELECT revision FROM guided_attempts WHERE id=?1",[&id],|r|r.get(0))?;
            pending(db,f,&id,revision,now)?;
            let i=f.intent;
            if apply && delegable(&i.key.resource,i.policy) && i.refused_key.is_none() {
                for user in [&i.key.requester,&i.operator] {
                    db.execute("INSERT OR IGNORE INTO guided_decisions(attempt,principal,device,token_id,choice,delegation)
                        SELECT ?1,issuer,device,token_id,'Delegated',id FROM guided_delegations
                        WHERE issuer=?2 AND scope=?3 AND revoked_at_ms IS NULL AND remaining>0 AND expires_at_ms>?4
                        AND NOT EXISTS(SELECT 1 FROM guided_refusals WHERE refusal=?5) ORDER BY expires_at_ms,id LIMIT 1",params![id,user,f.scope,now,f.refusal])?;
                }
            }
            Ok(db.query_row("SELECT count(*) FROM guided_decisions WHERE attempt=?1 AND principal IN (?2,?3) AND choice IN ('Approved','Delegated')",params![id,i.key.requester,i.operator],|r| r.get::<_,usize>(0))? == if i.key.requester==i.operator {1}else{2})
        })
    }

    pub(crate) fn record_approved_outcome(
        &self,
        f: &Facts<'_>,
        id: Uuid,
        account: &tokens::ShellAccountGuard<'_>,
        outcome: ApprovedOutcome,
    ) -> Result<(), GrantError> {
        account.commit_guided(self, &f.intent.key.requester, |db| {
            let id = id.to_string();
            let revision = db.query_row(
                "SELECT revision FROM guided_attempts WHERE id=?1",
                [&id],
                |r| r.get(0),
            )?;
            pending(db, f, &id, revision, current_timestamp_ms())?;
            ensure_not_in_flight(db, f)?;
            let requester = &f.intent.key.requester;
            let operator = &f.intent.operator;
            let has_decisions = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM guided_decisions WHERE attempt=?1)",
                [&id],
                |r| r.get::<_, bool>(0),
            )?;
            // Read-only install inventory grants no authority. Keep validating any existing decisions.
            let inventory = outcome == ApprovedOutcome::VerifiedPreflight
                && matches!(f.intent.key.resource, Resource::Install(_));
            if has_decisions || (requester != operator && !inventory) {
                validate_decision(db, &id, requester, &f.scope, outcome)?;
                if requester != operator {
                    validate_decision(db, &id, operator, &f.scope, outcome)?;
                }
            }
            match outcome {
                ApprovedOutcome::Submission => record_submission(db, &id, revision),
                ApprovedOutcome::VerifiedPreflight => {
                    let now = current_timestamp_ms();
                    if db.execute(
                        "UPDATE guided_attempts SET phase='Observed',status='Verified',revision=revision+1
                         WHERE id=?1 AND revision=?2 AND phase='NotSubmitted' AND expires_at_ms>?3
                         AND refused=0 AND cancelled=0",
                        params![id, revision, now],
                    )? != 1 {
                        return Err(GrantError::Stale);
                    }
                    db.execute(
                        "INSERT INTO guided_events(attempt,revision,kind,created_at_ms)
                         VALUES(?1,?2,'Resume',?3)", params![id, revision + 1, now],
                    )?;
                    Ok(())
                }
            }
        })
    }

    #[cfg(test)]
    pub(crate) fn claim_guided(
        &self,
        f: &Facts<'_>,
        id: AttemptId,
        revision: Revision,
        account: &tokens::ShellAccountGuard<'_>,
    ) -> Result<(), GrantError> {
        account.commit_guided(self, &f.intent.key.requester, |db| {
            let now = current_timestamp_ms();
            let id = id.to_string();
            pending(db, f, &id, revision, now)?;
            ensure_not_in_flight(db, f)?;
            let requester = &f.intent.key.requester;
            let operator = &f.intent.operator;
            validate_decision(db, &id, requester, &f.scope, ApprovedOutcome::Submission)?;
            if operator != requester {
                validate_decision(db, &id, operator, &f.scope, ApprovedOutcome::Submission)?;
            }
            record_submission(db, &id, revision)
        })
    }

    // The legacy live path already owns both one-shot approvals. Recording it
    // cannot issue a grant or satisfy a pending guided card.
    #[cfg(test)]
    pub(crate) fn record_native_submission(
        &self,
        f: &Facts<'_>,
        id: AttemptId,
        account: &tokens::ShellAccountGuard<'_>,
    ) -> Result<(), GrantError> {
        account.commit_guided(self, &f.intent.key.requester, |db| {
            let id = id.to_string();
            pending(db, f, &id, 0, current_timestamp_ms())?;
            ensure_not_in_flight(db, f)?;
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM guided_decisions WHERE attempt=?1)",
                [&id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(GrantError::Stale);
            }
            record_submission(db, &id, 0)
        })
    }
}

fn record_submission(db: &Connection, id: &str, revision: Revision) -> Result<(), GrantError> {
    let now = current_timestamp_ms();
    let changed = db.execute(
                "UPDATE guided_attempts SET phase='SubmissionRecorded',status='Verifying',revision=revision+1
                 WHERE id=?1 AND revision=?2 AND phase='NotSubmitted' AND expires_at_ms>?3",
                params![id, revision, current_timestamp_ms()],
            )?;
    if changed != 1 {
        return Err(GrantError::Stale);
    }
    db.execute(
        "INSERT INTO guided_events(attempt,revision,kind,created_at_ms)
                 VALUES(?1,?2,'SubmissionRecorded',?3)",
        params![id, revision + 1, now],
    )?;
    Ok(())
}

fn validate_decision(
    db: &Connection,
    id: &str,
    user: &str,
    scope: &[u8; 32],
    outcome: ApprovedOutcome,
) -> Result<(), GrantError> {
    let (device, token, delegation): (String, String, Option<String>) = db.query_row(
        "SELECT device,token_id,delegation FROM guided_decisions WHERE attempt=?1 AND principal=?2
         AND ((choice='Approved' AND delegation IS NULL) OR (choice='Delegated' AND delegation IS NOT NULL))",
        params![id, user], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?.ok_or(GrantError::Unauthorized)?;
    if principal(db, &token, &device)? != user {
        return Err(GrantError::Unauthorized);
    }
    if let Some(d) = delegation {
        let valid: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM guided_delegations
             WHERE id=?1 AND issuer=?2 AND device=?3 AND token_id=?4 AND scope=?5
               AND revoked_at_ms IS NULL AND remaining>0 AND expires_at_ms>?6)",
            params![d, user, device, token, scope, current_timestamp_ms()],
            |row| row.get(0),
        )?;
        if !valid
            || (outcome == ApprovedOutcome::Submission
                && db.execute(
                    "UPDATE guided_delegations SET remaining=remaining-1 WHERE id=?1",
                    [d],
                )? != 1)
        {
            return Err(GrantError::Unauthorized);
        }
    }
    Ok(())
}

impl SecurityStore {
    pub(crate) fn guided_binding_current(
        &self,
        key: &super::BindingKey,
        generation: u64,
        operator: &str,
        account: &str,
    ) -> bool {
        self.guided_tx(|db, _| {
            shell_operators::check_guided_binding(db, key, generation, operator, account)
                .map_err(|_| GrantError::Stale)
        })
        .is_ok()
    }
}
