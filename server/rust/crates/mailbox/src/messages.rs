//! Message registration, passive listings, exclusions and read-event outbox.
use crate::{
    Error, Mailbox, Result,
    model::{self, MAX_PAGE_BYTES},
    sql::{self, COLUMNS, JOIN, VALID},
};
use rusqlite::{params, params_from_iter, types::Value as SqlValue};
use serde_json::{Value, json};
impl Mailbox<'_> {
    pub fn store_message(
        &self,
        message_id: &str,
        now: &str,
        in_reply_to: Option<&str>,
    ) -> Result<Value> {
        self.transaction()?;
        model::identifier(message_id)?;
        let record = sql::one(
            self.connection,
            "SELECT * FROM cross_chat_envelopes WHERE id=?",
            [message_id],
        )?
        .ok_or(Error::Conflict(
            "Envelope is not an unlaunched mailbox message",
        ))?;
        if record["status"] != "stored"
            || record["delivery_mode"] != "mailbox"
            || record["kind"] != "instruction"
            || record["authorization_kind"] != "configured_route"
            || !record["authorization_pair_id"]
                .as_str()
                .is_some_and(model::valid_pair)
            || record["source_session_id"] == record["target_session_id"]
            || record["target_run_id"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            return Err(Error::Conflict(
                "Envelope is not an unlaunched mailbox message",
            ));
        }
        let parent = record["reply_to_message_id"].as_str();
        if in_reply_to.is_some() && in_reply_to != parent {
            return Err(Error::Conflict(
                "Reply relationship does not match the stored envelope",
            ));
        }
        if let Some(parent) = parent.filter(|s| !s.is_empty()) {
            let prior = sql::one(
                self.connection,
                "SELECT * FROM cross_chat_envelopes WHERE id=?",
                [parent],
            )?;
            let mail = sql::one(
                self.connection,
                "SELECT excluded_at FROM chat_mailbox_messages WHERE message_id=?",
                [parent],
            )?;
            if prior.as_ref().is_none_or(|p| {
                p["source_session_id"] != record["target_session_id"]
                    || p["target_session_id"] != record["source_session_id"]
                    || p["authorization_pair_id"] != record["authorization_pair_id"]
                    || matches!(p["status"].as_str(), Some("failed" | "cancelled"))
            }) || mail.is_some_and(|m| !m["excluded_at"].is_null())
            {
                return Err(Error::Conflict(
                    "Reply must reference an available exact peer message",
                ));
            }
        }
        self.connection.execute("INSERT OR IGNORE INTO chat_mailbox_messages (message_id,source_session_id,target_session_id,pair_id,stored_at,in_reply_to_message_id) VALUES(?,?,?,?,?,?)",
            params![message_id, record["source_session_id"].as_str(),record["target_session_id"].as_str(),record["authorization_pair_id"].as_str(),now,parent])?;
        let row = sql::one(
            self.connection,
            &format!("SELECT {COLUMNS} FROM {JOIN} WHERE m.message_id=?"),
            [message_id],
        )?
        .ok_or(Error::Conflict("Stored mailbox identity changed"))?;
        if row["source_session_id"] != record["source_session_id"]
            || row["target_session_id"] != record["target_session_id"]
            || row["pair_id"] != record["authorization_pair_id"]
            || row["in_reply_to_message_id"] != record["reply_to_message_id"]
        {
            return Err(Error::Conflict("Stored mailbox identity changed"));
        }
        let message = model::message(&row)?;
        model::validate_message_response_size(&message, now)?;
        Ok(message)
    }
    pub fn list_senders(
        &self,
        target: &str,
        pairs: &[String],
        after: &str,
        limit: i64,
        unread: bool,
    ) -> Result<Value> {
        let (mut clause, mut args) = sql::scope(target, None, pairs)?;
        if !after.is_empty() {
            model::identifier(after)?;
        }
        if unread {
            clause.push_str(" AND m.read_at IS NULL");
        }
        model::limit(limit)?;
        args.extend([SqlValue::Text(after.into()), SqlValue::Integer(limit + 1)]);
        let mut rows = sql::query(
            self.connection,
            &format!(
                "SELECT m.source_session_id, COUNT(*) AS message_count, SUM(CASE WHEN m.read_at IS NULL THEN 1 ELSE 0 END) AS unread_count, MAX(m.mailbox_seq) AS latest_seq, MAX(e.created_at) AS latest_created_at FROM {JOIN} WHERE {clause} AND m.source_session_id>? GROUP BY m.source_session_id ORDER BY m.source_session_id LIMIT ?"
            ),
            params_from_iter(args),
        )?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        Ok(
            json!({"next_after_sender":if more { rows.last().map(|r| &r["source_session_id"]) } else { None },"senders":rows,"has_more":more}),
        )
    }
    pub(crate) fn page(
        &self,
        clause: &str,
        mut args: Vec<SqlValue>,
        limit: i64,
        metadata: Option<&Value>,
    ) -> Result<(Vec<Value>, bool)> {
        args.push(SqlValue::Integer(limit + 1));
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM {JOIN} WHERE {clause} ORDER BY m.mailbox_seq LIMIT ?"
        ))?;
        let mut rows = statement.query(params_from_iter(args))?;
        let mut messages = vec![];
        let mut used = 8192;
        while let Some(row) = rows.next()? {
            let mut message = model::message(&sql::row(row)?)?;
            if let Some(metadata) = metadata {
                message
                    .as_object_mut()
                    .unwrap()
                    .extend(metadata.as_object().unwrap().clone());
            }
            let size = serde_json::to_vec(&message)?.len();
            if messages.len() == limit as usize || used + size > MAX_PAGE_BYTES {
                if messages.is_empty() {
                    return Err(Error::Conflict(
                        "Message exceeds the bounded mailbox response; no message was read",
                    ));
                }
                return Ok((messages, true));
            }
            messages.push(message);
            used += size;
        }
        Ok((messages, false))
    }
    pub fn list_messages(
        &self,
        target: &str,
        source: Option<&str>,
        pairs: &[String],
        after: i64,
        limit: i64,
        unread: bool,
    ) -> Result<Value> {
        let (mut clause, mut args) = sql::scope(target, source, pairs)?;
        clause.push_str(" AND m.mailbox_seq>?");
        args.push(SqlValue::Integer(model::cursor(after)?));
        if unread {
            clause.push_str(" AND m.read_at IS NULL");
        }
        let (messages, more) = self.page(&clause, args, model::limit(limit)?, None)?;
        Ok(
            json!({"next_after_seq":if more { messages.last().map(|m| &m["mailbox_seq"]) } else { None },"messages":messages,"has_more":more}),
        )
    }
    pub fn exclude_message(&self, id: &str, target: &str, reason: &str, now: &str) -> Result<bool> {
        self.transaction()?;
        if !matches!(reason, "cancelled" | "deleted" | "revoked") {
            return Err(Error::Invalid("Invalid mailbox exclusion reason"));
        }
        Ok(self.connection.execute("UPDATE chat_mailbox_messages SET excluded_at=?,excluded_reason=? WHERE message_id=? AND target_session_id=? AND excluded_at IS NULL",params![now,reason,model::identifier(id)?,model::identifier(target)?])? == 1)
    }
    pub fn cancel_message(&self, id: &str, now: &str) -> Result<bool> {
        self.transaction()?;
        let Some(record) = sql::one(
            self.connection,
            &format!(
                "SELECT m.read_at,m.excluded_at,m.excluded_reason,e.status,e.delivery_mode FROM {JOIN} WHERE m.message_id=?"
            ),
            [model::identifier(id)?],
        )?
        else {
            return Ok(false);
        };
        if record["status"] == "cancelled" && record["excluded_reason"] == "cancelled" {
            return Ok(false);
        }
        if record["status"] != "stored"
            || record["delivery_mode"] != "mailbox"
            || !record["excluded_at"].is_null()
            || !record["read_at"].is_null()
        {
            return Err(Error::Conflict(
                "Message is no longer unread and cancellable",
            ));
        }
        self.connection.execute("UPDATE chat_mailbox_messages SET excluded_at=?,excluded_reason='cancelled' WHERE message_id=?",params![now,id])?;
        self.connection.execute("UPDATE cross_chat_envelopes SET status='cancelled',lifecycle_status='',updated_at=? WHERE id=?",params![now,id])?;
        Ok(true)
    }
    pub fn exclude_pair(&self, pair: &str, now: &str) -> Result<usize> {
        self.transaction()?;
        model::pairs(&[pair.into()])?;
        Ok(self.connection.execute("UPDATE chat_mailbox_messages SET excluded_at=?,excluded_reason='revoked' WHERE pair_id=? AND excluded_at IS NULL",params![now,pair])?)
    }
    pub fn exclude_session(&self, session: &str, now: &str) -> Result<usize> {
        self.transaction()?;
        model::identifier(session)?;
        Ok(self.connection.execute("UPDATE chat_mailbox_messages SET excluded_at=?,excluded_reason='deleted' WHERE (source_session_id=? OR target_session_id=?) AND excluded_at IS NULL",params![now,session,session])?)
    }
    pub fn pending_read_events(&self, limit: i64) -> Result<Vec<Value>> {
        Ok(self
            .page(
                &format!("{VALID} AND m.read_at IS NOT NULL AND m.read_event_published=0"),
                vec![],
                model::limit(limit)?,
                None,
            )?
            .0)
    }
    pub fn unread_targets(&self) -> Result<Vec<String>> {
        sql::query(self.connection,&format!("SELECT DISTINCT m.target_session_id FROM {JOIN} WHERE {VALID} AND m.read_at IS NULL ORDER BY m.target_session_id"),[])?.iter()
            .map(|r| r["target_session_id"].as_str().map(str::to_owned).ok_or(Error::Invalid("Invalid mailbox target"))).collect()
    }
    pub fn mark_read_event_published(&self, id: &str) -> Result<bool> {
        self.transaction()?;
        Ok(self.connection.execute("UPDATE chat_mailbox_messages SET read_event_published=1 WHERE message_id=? AND read_at IS NOT NULL AND read_event_published=0",[model::identifier(id)?])? == 1)
    }
}
