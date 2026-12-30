//! Fixed unread snapshots and retry receipts; arrivals never enter an old page.
use crate::{Error, Mailbox, Result, model, sql};
use rusqlite::{params, types::Value as SqlValue};
use serde_json::{Value, json};

pub struct ReadRequest<'a> {
    pub target: &'a str,
    pub source: &'a str,
    pub reader_run: &'a str,
    pub request_id: &'a str,
    pub pairs: &'a [String],
    pub now: &'a str,
    pub after: i64,
    pub limit: i64,
}
impl Mailbox<'_> {
    pub fn read_sender(&self, request: ReadRequest<'_>) -> Result<Value> {
        self.read_scoped(request, None)
    }

    pub fn read_scoped(&self, request: ReadRequest<'_>, message: Option<&str>) -> Result<Value> {
        let ReadRequest {
            target,
            source,
            reader_run,
            request_id,
            pairs,
            now,
            after,
            limit,
        } = request;
        self.transaction()?;
        for value in [source, reader_run, request_id] {
            model::identifier(value)?;
        }
        model::cursor(after)?;
        model::limit(limit)?;
        let (mut clause, mut args) = sql::scope(target, Some(source), pairs)?;
        if let Some(id) = message {
            clause.push_str(" AND m.message_id=?");
            args.push(SqlValue::Text(id.into()));
        }
        let batches = sql::query(
            self.connection,
            "SELECT * FROM chat_mailbox_reads WHERE target_session_id=? AND request_id=? LIMIT 2",
            params![target, request_id],
        )?;
        if batches.len() > 1 {
            return Err(Error::Conflict(
                "Read request matches multiple historical snapshots",
            ));
        }
        let batch = if let Some(batch) = batches.into_iter().next() {
            batch
        } else {
            if after != 0 {
                return Err(Error::Conflict(
                    "A mailbox read must start at its first page",
                ));
            }
            let high_water: i64 = self.connection.query_row("SELECT COALESCE(MAX(mailbox_seq),0) FROM chat_mailbox_messages WHERE target_session_id=? AND source_session_id=?",params![target,source],|r|r.get(0))?;
            let read_id = crate::identifiers::random_id("mailread_")?;
            self.connection.execute("INSERT INTO chat_mailbox_reads (id,target_session_id,source_session_id,reader_run_id,request_id,snapshot_seq,page_limit,created_at) VALUES(?,?,?,?,?,?,?,?)",params![read_id,target,source,reader_run,request_id,high_water,limit,now])?;
            sql::one(
                self.connection,
                "SELECT * FROM chat_mailbox_reads WHERE id=?",
                [read_id],
            )?
            .ok_or(Error::Conflict("Read snapshot disappeared"))?
        };
        if batch["source_session_id"] != source || batch["page_limit"] != limit {
            return Err(Error::Conflict(
                "Read request was already used with different parameters",
            ));
        }
        let id = batch["id"]
            .as_str()
            .ok_or(Error::Invalid("Invalid mailbox read ID"))?;
        let page = sql::one(
            self.connection,
            "SELECT * FROM chat_mailbox_read_pages WHERE read_id=? AND after_seq=?",
            params![id, after],
        )?;
        let replayed = page.is_some();
        let page = if let Some(page) = page {
            page
        } else {
            if after != 0 && sql::one(self.connection,"SELECT 1 FROM chat_mailbox_read_pages WHERE read_id=? AND end_seq=? AND has_more=1",params![id,after])?.is_none() {
                return Err(Error::Conflict("Cursor does not belong to this read snapshot"));
            }
            let mut page_args = args.clone();
            page_args.extend([
                SqlValue::Integer(after),
                SqlValue::Integer(
                    batch["snapshot_seq"]
                        .as_i64()
                        .ok_or(Error::Invalid("Invalid mailbox snapshot cursor"))?,
                ),
            ]);
            let (messages, more) = self.page(
                &format!("{clause} AND m.read_at IS NULL AND m.mailbox_seq>? AND m.mailbox_seq<=?"),
                page_args,
                limit,
                Some(&json!({"read_id":id,"read_at":now})),
            )?;
            let ids: Vec<&Value> = messages.iter().map(|m| &m["message_id"]).collect();
            let end = messages
                .last()
                .and_then(|m| m["mailbox_seq"].as_i64())
                .unwrap_or(after);
            self.connection.execute("INSERT INTO chat_mailbox_read_pages (read_id,after_seq,end_seq,has_more,message_ids_json) VALUES(?,?,?,?,?)",params![id,after,end,i64::from(more),serde_json::to_string(&ids)?])?;
            for message_id in ids {
                self.connection.execute("UPDATE chat_mailbox_messages SET read_id=?,read_at=? WHERE message_id=? AND read_at IS NULL",params![id,now,message_id.as_str()])?;
            }
            sql::one(
                self.connection,
                "SELECT * FROM chat_mailbox_read_pages WHERE read_id=? AND after_seq=?",
                params![id, after],
            )?
            .ok_or(Error::Conflict("Read page disappeared"))?
        };
        let ids: Vec<String> = serde_json::from_str(
            page["message_ids_json"]
                .as_str()
                .ok_or(Error::Invalid("Invalid mailbox page membership"))?,
        )?;
        let (messages, overflow) = if ids.is_empty() {
            (vec![], false)
        } else {
            let mut retry_args = args;
            retry_args.push(SqlValue::Text(serde_json::to_string(&ids)?));
            self.page(
                &format!("{clause} AND m.message_id IN (SELECT value FROM json_each(?))"),
                retry_args,
                limit,
                None,
            )?
        };
        if overflow {
            return Err(Error::Conflict(
                "Stored mailbox read page exceeds the bounded response; retry was not truncated",
            ));
        }
        let more = page["has_more"]
            .as_i64()
            .ok_or(Error::Invalid("Invalid mailbox page continuation"))?
            != 0;
        Ok(
            json!({"read_id":id,"snapshot_seq":batch["snapshot_seq"],"next_after_seq":if more { &page["end_seq"] } else { &Value::Null },
            "has_more":more,"unavailable_count":ids.len()-messages.len(),"messages":messages,"replayed":replayed}),
        )
    }
}
