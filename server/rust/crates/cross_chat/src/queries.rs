//! Read projections and recovery metadata; these queries never launch work.
use crate::{
    Error, Result,
    sqlite::{self, text},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
pub(crate) fn is_query(op: &str) -> bool {
    matches!(
        op,
        "get"
            | "for_source_run"
            | "pending_mailbox_migration_candidates"
            | "get_exchange"
            | "get_exchange_first_leg"
            | "get_exchange_leg"
            | "exchange_legs"
            | "exchanges_for_authorization_run"
            | "pending_exchange_legs"
            | "recoverable_active_exchange_legs"
            | "terminal_exchange_failures_missing_status"
            | "terminal_exchange_legs_with_queue_owner"
            | "nonterminal_exchanges_for_session"
            | "recoverable_exchanges"
            | "expirable_exchanges"
            | "recoverable"
            | "pending_terminal_lifecycle"
            | "mailbox_envelopes"
            | "pending_exchange_lifecycle"
            | "pending_reciprocal_route_effects"
            | "nonterminal_for_session"
    )
}
pub(crate) fn dispatch(db: &Connection, op: &str, a: &Value) -> Result<Value> {
    match op{
"get"=>sqlite::one(db,r#"SELECT * FROM cross_chat_envelopes WHERE id=?"#,params![text(a,"envelope_id")?]),
"for_source_run"=>sqlite::query(db,r#"SELECT * FROM cross_chat_envelopes WHERE source_run_id=? ORDER BY created_at, id"#,params![text(a,"run_id")?]).map(Value::Array),
"pending_mailbox_migration_candidates"=>sqlite::query(db,r#"SELECT id,kind,action,
                    source_session_id,target_session_id,authorization_kind,authorization_route_id,
                    authorization_pair_id,status,queued_id,target_run_id,created_at
                    FROM cross_chat_envelopes WHERE kind='instruction'
                    AND authorization_kind='configured_route' AND authorization_pair_id!=''
                    AND delivery_mode='' AND status IN ('ready','submitting','queued')
                    AND target_run_id IS NULL ORDER BY created_at,id"#,[]).map(Value::Array),
"get_exchange"=>sqlite::one(db,r#"SELECT * FROM cross_chat_exchanges WHERE id=?"#,params![text(a,"exchange_id")?]),
"get_exchange_first_leg"=>sqlite::one(db,r#"SELECT * FROM cross_chat_exchange_legs
                    WHERE exchange_id=? AND ordinal=1
                    ORDER BY created_at, id LIMIT 1"#,params![text(a,"exchange_id")?]),
"get_exchange_leg"=>sqlite::one(db,r#"SELECT * FROM cross_chat_exchange_legs WHERE id=?"#,params![text(a,"leg_id")?]),
"exchange_legs"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchange_legs
                    WHERE exchange_id=? ORDER BY ordinal, created_at, id"#,params![text(a,"exchange_id")?]).map(Value::Array),
"exchanges_for_authorization_run"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchanges
                    WHERE authorization_source_run_id=? ORDER BY created_at, id"#,params![text(a,"run_id")?]).map(Value::Array),
"pending_exchange_legs"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchange_legs
                    WHERE status IN ('registered','submitting','queued','running')
                    ORDER BY created_at, id"#,[]).map(Value::Array),
"recoverable_active_exchange_legs"=>sqlite::query(db,r#"SELECT legs.*
                    FROM cross_chat_exchanges AS exchanges
                    JOIN cross_chat_exchange_legs AS legs
                      ON legs.id = exchanges.active_leg_id
                    WHERE exchanges.status='active'
                    ORDER BY exchanges.created_at, exchanges.id"#,[]).map(Value::Array),
"terminal_exchange_failures_missing_status"=>sqlite::query(db,r#"SELECT exchanges.*
                    FROM cross_chat_exchanges AS exchanges
                    WHERE exchanges.status IN ('failed','expired')
                      AND exchanges.active_leg_id IS NOT NULL
                      AND NOT EXISTS (
                          SELECT 1 FROM cross_chat_exchange_legs AS status_leg
                          WHERE status_leg.exchange_id = exchanges.id
                            AND status_leg.kind='status'
                      )
                    ORDER BY exchanges.updated_at, exchanges.id"#,[]).map(Value::Array),
"terminal_exchange_legs_with_queue_owner"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchange_legs
                    WHERE status IN ('delivered','failed','cancelled','expired')
                      AND queued_id IS NOT NULL
                    ORDER BY updated_at, id"#,[]).map(Value::Array),
"nonterminal_exchanges_for_session"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchanges
                    WHERE (requester_session_id=? OR responder_session_id=?)
                      AND status IN ('waiting_request','active')
                    ORDER BY created_at, id"#,params![text(a,"session_id")?,text(a,"session_id")?]).map(Value::Array),
"recoverable_exchanges"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchanges
                    WHERE status IN ('waiting_request','active')
                    ORDER BY created_at, id"#,[]).map(Value::Array),
"expirable_exchanges"=>sqlite::query(db,r#"SELECT * FROM cross_chat_exchanges
                    WHERE status IN ('waiting_request','active')
                      AND live_response_requested=0 AND expires_at <= ?
                    ORDER BY expires_at, id"#,params![text(a,"timestamp")?]).map(Value::Array),
"recoverable"=>sqlite::query(db,r#"SELECT * FROM cross_chat_envelopes
                    WHERE status IN ('waiting_admission', 'waiting_source', 'ready', 'submitting', 'queued', 'running')
                    ORDER BY created_at, id"#,[]).map(Value::Array),
"pending_terminal_lifecycle"=>sqlite::query(db,r#"SELECT * FROM cross_chat_envelopes
                    WHERE status IN ('delivered', 'failed', 'cancelled')
                      AND lifecycle_status != status
                    ORDER BY created_at, id"#,[]).map(Value::Array),
"mailbox_envelopes"=>{
 let mut clause=if a["pending_only"].as_bool().unwrap_or(false){" AND e.status='stored' AND e.lifecycle_status != CASE WHEN m.excluded_reason='deleted' THEN 'mailbox_deleted' WHEN m.excluded_at IS NOT NULL THEN 'mailbox_cancelled' ELSE 'mailbox_received' END".to_owned()}else{String::new()};
 let id=a["message_id"].as_str().unwrap_or("");let mut args=vec![];
 if !id.is_empty(){clause.push_str(" AND e.id=?");args.push(id);}
 sqlite::query(db,&format!("SELECT e.*,m.read_at,m.stored_at,m.excluded_reason FROM cross_chat_envelopes e JOIN chat_mailbox_messages m ON m.message_id=e.id WHERE e.delivery_mode='mailbox'{clause} LIMIT 100"),rusqlite::params_from_iter(args)).map(Value::Array)
},
"nonterminal_for_session"=>{
 if sqlite::one(db,"SELECT 1 FROM sqlite_master WHERE type='table' AND name='cross_chat_envelopes'",[])?.is_null(){return Ok(json!([]));}
 sqlite::query(db,"SELECT * FROM cross_chat_envelopes WHERE (source_session_id=? OR target_session_id=?) AND status IN ('waiting_admission','waiting_source','ready','submitting','queued','running') ORDER BY created_at,id",params![text(a,"session_id")?,text(a,"session_id")?]).map(Value::Array)
},
"pending_exchange_lifecycle"=>Ok(json!([
 sqlite::query(db,"SELECT * FROM cross_chat_exchanges WHERE status IN ('completed','failed','cancelled','expired') AND lifecycle_status != status ORDER BY created_at,id",[])?,
 sqlite::query(db,"SELECT * FROM cross_chat_exchange_legs WHERE status IN ('delivered','failed','cancelled','expired') AND lifecycle_status != status ORDER BY created_at,id",[])?])),
"pending_reciprocal_route_effects"=>{
 let exchanges=sqlite::query(db,"SELECT * FROM cross_chat_exchanges WHERE reciprocal_route_effect_id != '' AND reciprocal_route_state='pending' ORDER BY created_at,id",[])?;
 let mut result=vec![];for exchange in exchanges{
 let leg=sqlite::one(db,"SELECT * FROM cross_chat_exchange_legs WHERE exchange_id=? AND ordinal=1 ORDER BY created_at,id LIMIT 1",[text(&exchange,"id")?])?;result.push(json!([exchange,leg]));}Ok(Value::Array(result))
},
_=>Err(Error::Invalid("Unsupported cross-chat query")),
}
}
