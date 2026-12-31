//! Durable wake reservation/admission, cancellation suppression and recovery.
//! The runtime must separately prove idle and route authority before calling.
use crate::{
    Mailbox, Result, model,
    sql::{self, JOIN, VALID},
};
use rusqlite::{params, params_from_iter, types::Value as SqlValue};
use serde_json::Value;
impl Mailbox<'_> {
    pub fn claim_wake(&self, target: &str, pairs: &[String], now: &str) -> Result<Option<Value>> {
        self.reserve(target, pairs, now, false)
    }

    pub fn claim_reply(&self, target: &str, pairs: &[String], now: &str) -> Result<Option<Value>> {
        if !self.connection.table_exists(None, "native_exchange_mail")? {
            return Ok(None);
        }
        self.reserve(target, pairs, now, true)
    }

    fn reserve(&self, target: &str, pairs: &[String], now: &str, reply: bool) -> Result<Option<Value>> {
        self.transaction()?;

        let (clause, mut args) = sql::scope(target, None, pairs)?;
        let prior = sql::one(
            self.connection,
            "SELECT * FROM chat_mailbox_wakes WHERE target_session_id=?",
            [target],
        )?;
        if prior.as_ref().is_some_and(|p| p["state"] == "reserved") {
            return Ok(None);
        }
        let cutoff = match &prior {
            Some(p) => model::nonnegative_integer(p, "last_attempt_seq")?
                .max(model::nonnegative_integer(p, "suppressed_seq")?),
            None => 0,
        };
        args.push(SqlValue::Integer(cutoff));
        // Admit one explicit request at a time. Ordinary mail and returned
        // answers must never trigger a paid model turn.
        let mut payload = None;
        let through = if reply {
            args.push(SqlValue::Text(now.into()));
            payload = sql::one(self.connection, &format!(
                "SELECT m.mailbox_seq,m.message_id,m.source_session_id,m.pair_id,l.exchange_id,l.id AS leg_id,
                        CASE WHEN e.message_revision>0 THEN e.target_body ELSE e.body END AS question
                 FROM {JOIN} JOIN native_exchange_mail n ON n.message_id=m.message_id
                 JOIN cross_chat_exchange_legs l ON l.id=n.leg_id
                 JOIN cross_chat_exchanges x ON x.id=l.exchange_id AND x.active_leg_id=l.id
                 WHERE {clause} AND m.read_at IS NULL AND m.mailbox_seq>? AND x.expires_at>?
                 AND x.status='active' AND l.expects_reply=1 AND l.status='registered'
                 AND l.response_state='open' AND l.target_session_id=m.target_session_id
                 AND l.source_session_id=m.source_session_id AND x.authorization_pair_id=m.pair_id
                 ORDER BY m.mailbox_seq LIMIT 1"), params_from_iter(args))?;
            let Some(entry) = &payload else { return Ok(None) };
            model::nonnegative_integer(entry, "mailbox_seq")?
        } else {
            self.connection.query_row(&format!("SELECT COALESCE(MAX(m.mailbox_seq),0) FROM {JOIN} WHERE {clause} AND m.read_at IS NULL AND m.mailbox_seq>?"),params_from_iter(args),|r|r.get(0))?
        };
        if through == 0 {
            return Ok(None);
        }
        let id = crate::identifiers::random_id("mailwake_")?;
        self.connection.execute("INSERT INTO chat_mailbox_wakes (target_session_id,claim_id,through_seq,state,updated_at) VALUES(?,?,?,'reserved',?) ON CONFLICT(target_session_id) DO UPDATE SET claim_id=excluded.claim_id, through_seq=excluded.through_seq,state='reserved',run_id=NULL,updated_at=excluded.updated_at",params![target,id,through,now])?;
        let mut claim = sql::one(self.connection, "SELECT * FROM chat_mailbox_wakes WHERE target_session_id=?", [target])?;
        if let (Some(entry), Some(data)) = (&mut claim, payload) { entry["reply"] = data; }
        Ok(claim)
    }
    pub fn admit_wake(
        &self,
        target: &str,
        claim_id: &str,
        run: &str,
        pairs: &[String],
        now: &str,
    ) -> Result<bool> {
        self.transaction()?;
        let (clause, mut args) = sql::scope(target, None, pairs)?;
        model::identifier(claim_id)?;
        model::identifier(run)?;
        let Some(claim) = sql::one(
            self.connection,
            "SELECT * FROM chat_mailbox_wakes WHERE target_session_id=? AND claim_id=? AND state='reserved'",
            params![target, claim_id],
        )?
        else {
            return Ok(false);
        };
        let cutoff = model::nonnegative_integer(&claim, "last_attempt_seq")?
            .max(model::nonnegative_integer(&claim, "suppressed_seq")?);
        args.extend([
            SqlValue::Integer(cutoff),
            SqlValue::Integer(model::nonnegative_integer(&claim, "through_seq")?),
        ]);
        if sql::one(self.connection,&format!("SELECT 1 FROM {JOIN} WHERE {clause} AND m.read_at IS NULL AND m.mailbox_seq>? AND m.mailbox_seq<=? LIMIT 1"),params_from_iter(args))?.is_none() { return Ok(false); }
        Ok(self.connection.execute("UPDATE chat_mailbox_wakes SET state='admitted',run_id=?,last_attempt_seq=MAX(last_attempt_seq,through_seq),updated_at=? WHERE target_session_id=? AND claim_id=? AND state='reserved'",params![run,now,target,claim_id])? == 1)
    }
    pub fn release_wake(&self, target: &str, id: &str) -> Result<bool> {
        self.transaction()?;
        Ok(self.connection.execute("UPDATE chat_mailbox_wakes SET claim_id=NULL,through_seq=0,state=NULL,run_id=NULL WHERE target_session_id=? AND claim_id=? AND state='reserved'",params![model::identifier(target)?,model::identifier(id)?])? == 1)
    }
    pub fn suppress_wake(&self, target: &str, now: &str) -> Result<i64> {
        self.transaction()?;
        model::identifier(target)?;
        let through: i64 = self.connection.query_row(&format!("SELECT COALESCE(MAX(m.mailbox_seq),0) FROM {JOIN} WHERE {VALID} AND m.target_session_id=? AND m.read_at IS NULL"),[target],|r|r.get(0))?;
        self.connection.execute("INSERT INTO chat_mailbox_wakes (target_session_id,suppressed_seq,updated_at) VALUES(?,?,?) ON CONFLICT(target_session_id) DO UPDATE SET suppressed_seq=MAX(suppressed_seq,excluded.suppressed_seq),updated_at=excluded.updated_at",params![target,through,now])?;
        self.connection.execute("UPDATE chat_mailbox_wakes SET claim_id=NULL,through_seq=0,state=NULL,run_id=NULL WHERE target_session_id=? AND state='reserved'",[target])?;
        Ok(self.connection.query_row(
            "SELECT suppressed_seq FROM chat_mailbox_wakes WHERE target_session_id=?",
            [target],
            |r| r.get(0),
        )?)
    }
    pub fn recover_wakes(&self) -> Result<usize> {
        self.transaction()?;
        Ok(self.connection.execute("UPDATE chat_mailbox_wakes SET claim_id=NULL,through_seq=0,state=NULL,run_id=NULL WHERE state='reserved'",[])?)
    }
}
