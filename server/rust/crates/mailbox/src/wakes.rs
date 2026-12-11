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
        let through: i64 = self.connection.query_row(&format!("SELECT COALESCE(MAX(m.mailbox_seq),0) FROM {JOIN} WHERE {clause} AND m.read_at IS NULL AND m.mailbox_seq>?"),params_from_iter(args),|r|r.get(0))?;
        if through == 0 {
            return Ok(None);
        }
        let id = crate::identifiers::random_id("mailwake_")?;
        self.connection.execute("INSERT INTO chat_mailbox_wakes (target_session_id,claim_id,through_seq,state,updated_at) VALUES(?,?,?,'reserved',?) ON CONFLICT(target_session_id) DO UPDATE SET claim_id=excluded.claim_id, through_seq=excluded.through_seq,state='reserved',run_id=NULL,updated_at=excluded.updated_at",params![target,id,through,now])?;
        sql::one(
            self.connection,
            "SELECT * FROM chat_mailbox_wakes WHERE target_session_id=?",
            [target],
        )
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
