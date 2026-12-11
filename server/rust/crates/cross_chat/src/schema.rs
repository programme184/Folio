//! Additive legacy schema migrations. Do not backfill delegation attestations.
use crate::{Context, Error, Result};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
pub(crate) fn initialize(db: &Connection, ctx: &Context<'_>) -> Result<()> {
    for statement in include_str!("schema.sql")
        .split(';')
        .filter(|s| !s.trim().is_empty())
    {
        db.execute(statement, [])?;
    }
    let migrations: Vec<(String, String, String)> =
        serde_json::from_str(include_str!("migrations.json"))?;
    for (table, column, definition) in migrations {
        if !matches!(
            table.as_str(),
            "cross_chat_envelopes" | "cross_chat_exchanges" | "cross_chat_exchange_legs"
        ) {
            return Err(Error::State("Unrecognized schema table"));
        }
        let columns = db
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        if !columns.contains(&column) {
            db.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
            if table == "cross_chat_exchanges" && column == "live_response_requested" {
                db.execute(
                    "UPDATE cross_chat_exchanges SET live_response_requested=live_response_lease",
                    [],
                )?;
            }
            if table == "cross_chat_exchange_legs" && column == "source_owner_run_id" {
                db.execute("UPDATE cross_chat_exchange_legs SET source_owner_run_id=source_run_id WHERE source_owner_run_id=''",[])?;
            }
        }
    }
    db.execute("UPDATE cross_chat_envelopes SET status='failed',error='legacy raw @chat delivery retired during route-hint migration',lifecycle_status='',updated_at=? WHERE kind='instruction' AND authorization_kind='explicit_prompt' AND substr(idempotency_key,1,7)='direct:' AND status IN ('waiting_admission','ready','submitting','queued')",[ctx.now])?;
    db.execute(
        "DELETE FROM cross_chat_route_rate_events WHERE accepted_at_epoch < ?",
        params![ctx.epoch - 3600.0],
    )?;
    agentsdock_mailbox::Mailbox::new(db).initialize()?;
    Ok(())
}
