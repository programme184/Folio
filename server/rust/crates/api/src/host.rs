//! Server health samples. Do not capture process arguments, provider output
//! or environment variables in the diagnostic history.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{
    extract::{RawQuery, State},
    response::Response,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
const LOG: &str = "host_health.jsonl";
const TAIL: usize = 2 * 1024 * 1024;
const LIMIT: usize = 20 * 1024 * 1024;
fn failed<T>(_: T) -> Error {
    error(503, "Host diagnostics unavailable")
}
fn pressure(sys: &sysinfo::System) -> Value {
    let count = std::thread::available_parallelism().map_or(1, usize::from);
    let load = cfg!(unix).then(|| sysinfo::System::load_average().one);
    json!({"load_1m":load,"load_per_cpu":load.map(|n|n/count as f64),"cpu_count":count,
        "available_mem_mb":sys.available_memory()/1048576,"job_min_available_mem_mb":0,
        "job_max_active_runs":0,"start_min_available_mem_mb":0,"start_max_active_runs":0})
}
fn processes(sys: &mut sysinfo::System) -> Vec<Value> {
    if cfg!(windows) {
        return vec![];
    }
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing()
            .with_memory()
            .with_cpu(),
    );
    let mut rows = sys.processes().values().collect::<Vec<_>>();
    rows.sort_unstable_by_key(|p| std::cmp::Reverse(p.memory()));
    rows.into_iter()
        .take(20)
        .map(|p| {
            json!({"pid":p.pid().as_u32(),"ppid":p.parent().map(|pid|pid.as_u32()),
        "command":p.name().to_string_lossy(),"args_redacted":true,"args":p.name().to_string_lossy(),
        "rss_kb":p.memory()/1024,"tracked_by_agentsdock":false})
        })
        .collect()
}
async fn sample(s: Arc<ServiceState>, save: bool, limit: usize) -> Result<Value> {
    let ts = super::session_creation::timestamp()?;
    let rows = s.sessions.snapshot().await?;
    let active = s
        .turn_control
        .active_sessions()
        .into_iter()
        .filter_map(|id| {
            let mut v = s
                .turn_control
                .process_info(&id, rows.records.get(&id)?, &ts);
            if v["active"] != true {
                return None;
            }
            v["stdout_total_lines"] = v["stdout_tail"]["total_lines"].clone();
            v["stdout_updated_at"] = v["stdout_tail"]["updated_at"].clone();
            for k in ["processes", "stdout_tail", "generated_at", "active"] {
                v.as_object_mut()?.remove(k);
            }
            Some(v)
        })
        .collect::<Vec<_>>();
    tokio::task::spawn_blocking(move||{
        s.ownership.validate().map_err(failed)?;
        let mut sys=sysinfo::System::new();
        sys.refresh_memory();
        let latest=json!({"ts":ts,"pressure":pressure(&sys),"jobs":super::jobs::count(&s)?,"active_runs":active,"top_processes":processes(&mut sys)});
        let root=Directory::open(&s.state_directory,true).map_err(failed)?;
        let old=root.read(LOG,LIMIT).map_err(failed)?;
        let data=old.as_deref().unwrap_or_default();
        if save{
            let mut line=serde_json::to_vec(&latest).map_err(failed)?;
            line.push(b'\n');
            let mut next=Vec::new();
            if data.len()+line.len()>TAIL {
                let suffix=&data[data.len().saturating_sub(TAIL/2)..];
                if let Some(i)=suffix.iter().position(|b|*b==b'\n'){next.extend_from_slice(&suffix[i+1..]);}
            }else{next.extend_from_slice(data);}
            if !next.is_empty()&&!next.ends_with(b"\n"){next.push(b'\n')}
            next.extend(line);
            root.write(LOG,&next,old.as_deref(),LIMIT).map_err(failed)?;
            return Ok(Value::Null)
        }
        let mut records=data[data.len().saturating_sub(TAIL)..].rsplit(|b|*b==b'\n').filter(|b|!b.is_empty()).take(limit)
            .filter_map(|line|serde_json::from_slice::<Value>(line).ok().filter(Value::is_object)).collect::<Vec<_>>();
        records.reverse();
        Ok(json!({"latest":latest,"records":records,"log_path":s.state_directory.join(LOG)}))
    }).await.map_err(failed)?
}
pub fn monitor(s: &Arc<ServiceState>) {
    if !s.native_desktop_preview {
        return;
    }
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        while let Some(s) = weak.upgrade() {
            if s.events.closed() {
                break;
            }
            if sample(s, true, 0).await.is_err() {
                eprintln!("Host diagnostics sample unavailable");
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
pub async fn get(State(s): State<Arc<ServiceState>>, RawQuery(q): RawQuery) -> Response {
    let limit = form_urlencoded::parse(q.as_deref().unwrap_or("").as_bytes())
        .find(|(key, _)| key == "limit")
        .map(|(_, v)| v.parse::<i64>())
        .transpose();
    match limit {
        Err(_) => response(Err(error(422, "Invalid diagnostics limit"))),
        Ok(n) => response(
            sample(
                s,
                false,
                n.filter(|v| *v != 0).unwrap_or(40).clamp(1, 200) as usize,
            )
            .await,
        ),
    }
}
