//! Durable cross-chat ledger. Rust owns SQLite, transactions and mailbox calls.
//! The host still owns current route grants and provider admission.
mod envelopes;
mod exchange;
mod mailbox;
pub mod native_mail;
mod queries;
mod schema;
mod sqlite;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::Value;
use std::{fmt, path::PathBuf};
pub struct Context<'a> {
    pub now: &'a str,
    pub epoch: f64,
    pub instance: &'a str,
}
#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Mailbox(agentsdock_mailbox::Error),
    Invalid(&'static str),
    State(&'static str),
    Rule {
        status: u16,
        detail: &'static str,
        commit: bool,
    },
}
impl Error {
    fn rule(status: u16, detail: &'static str) -> Self {
        Self::Rule {
            status,
            detail,
            commit: false,
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<agentsdock_mailbox::Error> for Error {
    fn from(e: agentsdock_mailbox::Error) -> Self {
        Self::Mailbox(e)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql(e) => e.fmt(f),
            Self::Json(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Mailbox(e) => e.fmt(f),
            Self::Invalid(s) | Self::State(s) => f.write_str(s),
            Self::Rule { detail, .. } => f.write_str(detail),
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// Commit the message and journal recovery marker together. Existing databases
/// must not run startup reconciliation on each write.
pub fn store_mail(db: &mut Connection, args: &Value, now: &str) -> Result<Value> {
    let ctx = Context {
        now,
        epoch: 0.,
        instance: "",
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx.table_exists(None, "cross_chat_envelopes")? {
        schema::initialize(&tx, &ctx)?;
    }
    if args["initial_status"] != "stored" {
        return Err(Error::Invalid("expected mailbox message"));
    }
    let outcome = envelopes::dispatch(&tx, "create_instruction", args, &ctx)?;
    if args["exchange"]["automatic"] == true && outcome[1] == true {
        let target = sqlite::text(args,"source_session_id")?;
        let run = sqlite::text(args,"source_run_id")?;
        let message = sqlite::text(args,"reply_to_message_id")?;
        let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM chat_mailbox_wakes w
            JOIN chat_mailbox_messages m ON m.target_session_id=w.target_session_id AND m.mailbox_seq=w.through_seq
            JOIN native_reply_dispatches d ON d.target=w.target_session_id AND d.seq=w.through_seq
            WHERE w.target_session_id=? AND w.run_id=? AND w.state='admitted' AND w.through_seq>w.suppressed_seq
            AND m.message_id=? AND m.read_at IS NULL AND m.excluded_at IS NULL)",
            rusqlite::params![target,run,message],|r|r.get(0))?;
        if !valid { return Err(Error::rule(409,"Stale reply claim")); }
        let mut page = agentsdock_mailbox::Mailbox::new(&tx).read_scoped(agentsdock_mailbox::ReadRequest {
            target, source: sqlite::text(args,"target_session_id")?, reader_run:run, request_id:run,
            pairs:&[sqlite::text(args,"authorization_pair_id")?.into()], now, after:0, limit:1,
        },Some(message))?;
        native_mail::bind(&tx,&mut page,target,run,now)?;
        let read = &page["messages"][0];
        if read["body"] != args["expected_question"] || read["expects_reply"] != true
            || read["inbound_leg_id"] != args["exchange"]["inbound_leg_id"] {
            return Err(Error::rule(409,"Reply request changed"));
        }
    }
    native_mail::attach(&tx, args, &ctx, outcome[1] == true)?;
    if outcome[1] == true {
        tx.execute("UPDATE cross_chat_envelopes SET lifecycle_status='mailbox_registration_pending' WHERE id=?",[sqlite::text(args,"envelope_id")?])?;
    }
    tx.commit()?;
    Ok(outcome)
}

/// These operations share a transaction with inspection of the queue identity.
/// Success is acknowledged separately after both event journals have synced.
pub fn cancel_delivery(db: &mut Connection, args: &Value, now: &str) -> Result<Value> {
    let ctx = Context {
        now,
        epoch: 0.,
        instance: "",
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = if args["envelope_id"].is_string() {
        envelopes::dispatch(&tx, "cancel_exact_queued_envelope", args, &ctx)?
    } else if args["leg_id"].is_string() {
        exchange::dispatch(&tx, "cancel_exact_queued_exchange_leg", args, &ctx)?
    } else {
        exchange::dispatch(&tx, "cancel_exchange", args, &ctx)?
    };
    tx.commit()?;
    Ok(result)
}
pub fn pending_cancellations(db: &mut Connection) -> Result<Vec<Value>> {
    let tx = db.transaction()?;
    let mut pending = sqlite::query(
        &tx,
        "SELECT * FROM cross_chat_envelopes WHERE status='cancelled' AND delivery_mode!='mailbox' AND lifecycle_status!='cancelled'",
        [],
    )?;
    for row in sqlite::query(
        &tx,
        "SELECT * FROM cross_chat_exchanges WHERE status='cancelled' AND lifecycle_status!='cancelled'",
        [],
    )? {
        let leg = sqlite::one(
            &tx,
            "SELECT * FROM cross_chat_exchange_legs WHERE id=? AND exchange_id=?",
            rusqlite::params![row["active_leg_id"].as_str(), row["id"].as_str()],
        )?;
        pending.push(serde_json::json!([row, leg]));
    }
    // A status delivery may still be queued after its parent exchange
    // has completed. Its acknowledgement is independent of the parent's.
    for leg in sqlite::query(&tx,"SELECT l.* FROM cross_chat_exchange_legs l JOIN cross_chat_exchanges e ON e.id=l.exchange_id
            WHERE l.status='cancelled' AND l.lifecycle_status!='cancelled'
            AND (e.status!='cancelled' OR e.lifecycle_status='cancelled' OR e.active_leg_id IS NOT l.id)",[])? {
        let row=sqlite::one(&tx,"SELECT * FROM cross_chat_exchanges WHERE id=?",[leg["exchange_id"].as_str()])?;
        pending.push(serde_json::json!([row,leg]));
    }
    tx.commit()?;
    Ok(pending)
}
pub fn acknowledge_cancellation(db: &mut Connection, item: &Value) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if item.is_array() {
        tx.execute("UPDATE cross_chat_exchange_legs SET lifecycle_status='cancelled' WHERE id=? AND exchange_id=? AND status='cancelled'",rusqlite::params![item[1]["id"].as_str(),item[0]["id"].as_str()])?;
        tx.execute("UPDATE cross_chat_exchanges SET lifecycle_status='cancelled' WHERE id=? AND status='cancelled'",[item[0]["id"].as_str()])?;
    } else {
        tx.execute("UPDATE cross_chat_envelopes SET lifecycle_status='cancelled' WHERE id=? AND status='cancelled'",[item["id"].as_str()])?;
    }
    tx.commit()?;
    Ok(())
}
pub fn handoff_snapshot(db: &mut Connection, id: &str) -> Result<Value> {
    sqlite::one(
        db,
        "SELECT e.*,m.stored_at,m.read_at,m.excluded_reason FROM cross_chat_envelopes e LEFT JOIN chat_mailbox_messages m ON e.id=m.message_id AND e.delivery_mode='mailbox' WHERE e.id=?",
        [id],
    )
}
pub fn exchange_snapshot(db: &mut Connection, id: &str) -> Result<Option<(Value, Vec<Value>)>> {
    let tx = db.transaction()?;
    let args = serde_json::json!({"exchange_id":id});
    let row = queries::dispatch(&tx, "get_exchange", &args)?;
    if row.is_null() {
        return Ok(None);
    }
    let Value::Array(legs) = queries::dispatch(&tx, "exchange_legs", &args)? else {
        return Err(Error::State("Invalid exchange legs"));
    };
    tx.commit()?;
    Ok(Some((row, legs)))
}

/// Replay committed revocations under the same writer fence used for admission.
/// Never interrupt a leg that has already acquired its running owner.
pub fn retire_routes(db: &mut Connection, revoked: &[(String, String)], now: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let reason = "Agent handoff permission was revoked before target execution.";
    let context = Context {
        now,
        epoch: 0.,
        instance: "",
    };
    for (source, route) in revoked {
        tx.execute("UPDATE cross_chat_envelopes SET status='cancelled',error=?,lifecycle_status='',updated_at=?
            WHERE authorization_kind='configured_route' AND source_session_id=? AND authorization_route_id=?
            AND status IN ('waiting_admission','waiting_source','ready','submitting','queued')",
            [reason,now,source.as_str(),route.as_str()])?;
        let pending=tx.prepare("SELECT e.id FROM cross_chat_exchanges e WHERE e.authorization_kind='configured_route'
            AND e.requester_session_id=? AND e.authorization_route_id=? AND e.status IN ('waiting_request','active')
            AND NOT EXISTS (SELECT 1 FROM cross_chat_exchange_legs l WHERE l.id=e.active_leg_id AND l.status='running')")?
            .query_map([source,route],|row|row.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for id in pending {
            exchange::dispatch(
                &tx,
                "cancel_exchange",
                &serde_json::json!({"exchange_id":id,"status":"cancelled","error_code":"route_revoked","error":reason}),
                &context,
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// A store is serialized by its runtime's worker ownership. Construction is
/// inert: imports and pre-lifespan metadata probes must not create a database.
pub struct Store {
    path: PathBuf,
    initialized: bool,
}
impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            initialized: false,
        }
    }
    pub fn call(&mut self, operation: &str, args: &Value, context: Context<'_>) -> Result<Value> {
        if !supports(operation) {
            return Err(Error::Invalid("Unsupported native cross-chat operation"));
        }
        if operation == "pending_mailbox_migration_candidates" && !self.initialized {
            return Ok(Value::Array(vec![]));
        }
        if operation == "initialize"
            && let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut connection = Connection::open(&self.path)?;
        connection.busy_timeout(std::time::Duration::from_secs(30))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        // All writes (including authorization-sensitive read/modify/write)
        // take the SQLite writer fence before the first record inspection.
        let tx = connection.transaction_with_behavior(if queries::is_query(operation) {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        })?;
        let result = match operation {
            "initialize" => schema::initialize(&tx, &context).map(|()| Value::Null),
            "mailbox_call" => mailbox::dispatch(&tx, args),
            _ if queries::is_query(operation) => queries::dispatch(&tx, operation, args),
            _ if exchange::supports(operation) => {
                exchange::dispatch(&tx, operation, args, &context)
            }
            _ => envelopes::dispatch(&tx, operation, args, &context),
        };
        match &result {
            Ok(_) | Err(Error::Rule { commit: true, .. }) => tx.commit()?,
            Err(_) => tx.rollback()?,
        }
        if operation == "initialize" && result.is_ok() {
            self.initialized = true;
        }
        result
    }
}
pub fn supports(operation: &str) -> bool {
    matches!(
        operation,
        "initialize"
            | "mailbox_call"
            | "create_final_obligation"
            | "create_instruction"
            | "migrate_pending_mailbox_message"
            | "admit_direct_instructions"
            | "edit_exact_queued_message"
            | "rebind_source_run"
            | "update"
            | "cancel_exact_queued_envelope"
    ) || queries::is_query(operation)
        || exchange::supports(operation)
}
