use super::*;
use crate::session_events::{authenticate, close};
use axum::{
    extract::ws::{Message, WebSocketUpgrade},
    http::HeaderMap,
};
use std::time::Duration;
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new().route("/api/sessions/{id}/terminal/ws", get(upgrade))
}
struct Attached(Arc<AtomicUsize>);
impl Drop for Attached {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
fn attach(state: &ServiceState, id: &str) -> Option<(Slot, Attached)> {
    let slot = state.terminals.0.lock().ok()?.get(id)?.clone();
    let clients = slot.try_lock().ok()?.as_ref()?.clients.clone();
    clients.fetch_add(1, Ordering::Relaxed);
    Some((slot, Attached(clients)))
}
async fn permitted(s: &ServiceState, id: &str) -> bool {
    !s.events.closed()
        && s.ownership.validate().is_ok()
        && s.sessions.snapshot().await.is_ok_and(|rows| {
            rows.records
                .get(id)
                .is_some_and(|row| !agentsdock_sessions::scalar::truth(&row["archived"]))
        })
}
async fn upgrade(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    query: RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let (ok, ws, q) = authenticate(&s.token, &headers, query, ws, "agentsdock-terminal-v1");
    ws.max_message_size(1024*1024).on_upgrade(move|mut socket|async move{
        if !ok{close(&mut socket,4401,"unauthorized").await;return}
        let number=|key:&str|q.get(key).and_then(|s|s.parse::<i64>().ok()).unwrap_or(0);
        let dims=size(number("columns"),number("rows"));
        let host=q.get("remote_host").map(|s|s.trim()).filter(|s|!s.is_empty()).map(str::to_owned);
        let action=Action::Open(json!({"cwd":q.get("cwd")}),dims,host);
        if let Err(e)=execute(s.clone(),id.clone(),action).await{
            let code=match e.status{404=>4404,409=>4409,_=>1011};
            close(&mut socket,code,"terminal unavailable").await;
            return
        }
        let Some((slot,client))=attach(&s,&id) else{return};
        let flow=q.get("flow_control").is_some_and(|v|v=="ack-v1");
        let mut ready=json!({"type":"ready","session_id":id,"name":name(&id),"columns":dims.cols,"rows":dims.rows});
        if flow{ready["flow_control"]=json!("ack-v1")}
        if socket.send(Message::Text(ready.to_string().into())).await.is_err(){return}
        let (mut sent,mut ack,mut cursor)=(0u64,0u64,0u64);
        let mut window=None;
        let mut timer=tokio::time::interval(Duration::from_millis(25));
        let mut check=tokio::time::interval(Duration::from_secs(1));
        loop{
            tokio::select!{
                _=check.tick()=>{
                    if !permitted(&s,&id).await{close(&mut socket,4409,"terminal unavailable").await;break}
                }
                _=timer.tick()=>{
                    let limit=if flow{65536u64.saturating_sub(sent-ack).min(16384)}else{16384};
                    if limit==0{continue}
                    let bytes={
                        let Ok(guard)=slot.try_lock() else{continue};
                        let Some(session)=guard.as_ref().filter(|v|Arc::ptr_eq(&v.clients,&client.0)) else{break};
                        if window!=Some(session.active){
                            window=Some(session.active);
                            cursor=0;
                            vec![27,b'c']
                        }else{
                            let data=session.current().chunk(&mut cursor,limit as usize);
                            if data.is_empty()&&session.current().done(){break}
                            data
                        }
                    };
                    if bytes.is_empty(){continue}
                    sent+=bytes.len() as u64;
                    if !matches!(tokio::time::timeout(Duration::from_secs(5),socket.send(Message::Binary(bytes.into()))).await,Ok(Ok(()))){break}
                }
                frame=socket.recv()=>match frame{
                    Some(Ok(Message::Binary(data)))=>{
                        if !permitted(&s,&id).await{break}
                        let Ok(guard)=slot.try_lock() else{break};
                        let Some(session)=guard.as_ref().filter(|v|Arc::ptr_eq(&v.clients,&client.0)) else{break};
                        if session.current().write(data.to_vec()).is_err(){break}
                    }
                    Some(Ok(Message::Text(text)))=>{
                        let Ok(control)=serde_json::from_str::<Value>(&text) else{continue};
                        match control["type"].as_str(){
                            Some("output_ack")=>if let Some(n)=control["offset"].as_u64().filter(|n|*n>ack&&*n<=sent){ack=n},
                            Some("resize")=>if let (Some(cols),Some(rows))=(control["columns"].as_i64(),control["rows"].as_i64()){
                                if !permitted(&s,&id).await{break}
                                let Ok(mut guard)=slot.try_lock() else{continue};
                                let Some(session)=guard.as_mut().filter(|v|Arc::ptr_eq(&v.clients,&client.0)) else{break};
                                if session.resize(size(cols,rows)).is_err(){break}
                            }
                            _=>()
                        }
                    }
                    Some(Ok(Message::Ping(_)|Message::Pong(_)))=>(),
                    _=>break
                }
            }
        }
    })
}
