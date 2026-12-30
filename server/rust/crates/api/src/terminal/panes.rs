//! Desktop pane inspector backed by the same live PTYs as the streaming terminal.
use super::*;
fn query(q: RawQuery) -> HashMap<String, String> {
    form_urlencoded::parse(q.0.as_deref().unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}
pub(super) async fn list(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    q: RawQuery,
) -> Response {
    let all = match query(q)
        .get("include_all")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("1" | "true" | "yes" | "on") => true,
        None | Some("0" | "false" | "no" | "off") => false,
        _ => return response(Err(error(422, "Invalid include_all"))),
    };
    response(inspect(s, id, all, None).await)
}
pub(super) async fn capture(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    q: RawQuery,
) -> Response {
    let params = query(q);
    let Some(pane) = params.get("pane_id") else {
        return response(Err(error(422, "pane_id is required")));
    };
    if pane.trim().is_empty() {
        return response(Err(error(400, "pane_id is required")));
    }
    let lines = match params.get("lines").map(|v| v.parse::<i64>()) {
        None | Some(Ok(0)) => 500,
        Some(Ok(count)) => count.clamp(20, 2000) as usize,
        _ => return response(Err(error(422, "Invalid line count"))),
    };
    response(inspect(s, id, true, Some((pane.trim().to_owned(), lines))).await)
}
async fn inspect(
    s: Arc<ServiceState>,
    id: String,
    all: bool,
    capture: Option<(String, usize)>,
) -> Result<Value> {
    if !s.native_desktop_preview || s.ownership.validate().is_err() {
        return Err(unavailable());
    }
    let rows = s.sessions.snapshot().await?.records;
    let cwd = rows
        .get(&id)
        .ok_or_else(|| error(404, "session not found"))?["cwd"]
        .as_str()
        .map(std::path::PathBuf::from);
    // Don't hold the terminal map lock while waiting on individual consoles.
    let mut slots = s
        .terminals
        .0
        .lock()
        .map_err(|_| unavailable())?
        .iter()
        .filter(|(owner, _)| rows.contains_key(*owner))
        .map(|(owner, slot)| (owner.clone(), slot.clone()))
        .collect::<Vec<_>>();
    slots.sort_by_key(|(owner, _)| (owner != &id, owner.clone()));
    tokio::task::spawn_blocking(move||{
        let mut panes=vec![];let mut total=0;
        for (owner,slot) in slots{
            let locked=slot.lock().map_err(|_|unavailable())?;
            let Some(session)=locked.as_ref()else{continue};
            let mut matches=vec![];
            if owner==id{matches.push("chat tmux")}
            if session.host.is_none()&&cwd.as_ref().is_some_and(|dir|dir.parent().is_some()&&std::path::Path::new(&session.cwd).starts_with(dir)){matches.push("chat cwd")}
            for (index,w) in &session.windows{
                if w.done(){continue}
                total+=1;
                if let Some((pane,lines))=&capture{
                    if *pane==w.pane_id{
                        return Ok(json!({"session_id":id,"pane_id":pane,"lines":lines,"text":w.text(*lines),"generated_at":timestamp()?}))
                    }
                    continue
                }
                if !all&&matches.is_empty(){continue}
                panes.push(json!({"session_name":name(&owner),"window_index":index,"window_name":w.command,"pane_index":0,
                    "pane_id":w.pane_id,"pane_pid":w.pid(),"command":w.command,"cwd":session.cwd,"active":*index==session.active,
                    "attached":session.clients.load(Ordering::Relaxed),"title":w.command,"display":w.command,"matches":matches,"linked":!matches.is_empty(),"tags":matches}));
            }
        }
        if capture.is_some(){return Err(error(404,"Terminal pane not found"))}
        Ok(json!({"session_id":id,"panes":panes,"total_panes":total,"filtered":!all,"generated_at":timestamp()?}))
    }).await.map_err(|_|unavailable())?
}
