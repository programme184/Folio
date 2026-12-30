//! Trusted single-session invitations. Never mount under desktop credentials.
use super::*;
use axum::http::HeaderValue;
const WARN: &str = "Anyone with the access token can read this chat and direct its agent to use tools. Revocation cannot undo accepted work or erase copies.";
static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn db(s: &ServiceState, create: bool, write: bool) -> Result<Connection> {
    let mut db = open_store(
        s,
        create,
        write,
        "interactive-chat-shares",
        "interactive.sqlite3",
    )?;
    let ver: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(failed)?;
    if ver != 1 && !(create && ver == 0) {
        return Err(missing());
    }
    if create {
        let tx = db.transaction().map_err(failed)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS interactive_shares(id TEXT PRIMARY KEY,session_id TEXT NOT NULL,title TEXT NOT NULL,created_at REAL NOT NULL,expires_at REAL,revoked_at REAL,redeemed_at REAL,invite_hash BLOB NOT NULL UNIQUE,browser_hash BLOB UNIQUE,public_origin TEXT NOT NULL DEFAULT '');
        CREATE INDEX IF NOT EXISTS interactive_share_session ON interactive_shares(session_id,created_at DESC);
        CREATE TABLE IF NOT EXISTS interactive_uploads(id TEXT PRIMARY KEY,share_id TEXT NOT NULL REFERENCES interactive_shares(id),name TEXT NOT NULL,media_type TEXT NOT NULL,byte_size INTEGER NOT NULL,private_ref TEXT,created_at REAL NOT NULL);
        CREATE TABLE IF NOT EXISTS interactive_submissions(share_id TEXT NOT NULL REFERENCES interactive_shares(id),request_id TEXT NOT NULL,fingerprint BLOB NOT NULL,receipt_json TEXT,created_at REAL NOT NULL,PRIMARY KEY(share_id,request_id));
        PRAGMA user_version=1;").map_err(failed)?;
        if tx
            .prepare("SELECT public_origin FROM interactive_shares")
            .is_err()
        {
            tx.execute_batch(
                "ALTER TABLE interactive_shares ADD COLUMN public_origin TEXT NOT NULL DEFAULT ''",
            )
            .map_err(failed)?;
        }
        tx.commit().map_err(failed)?;
    }
    Ok(db)
}
fn list(s: &ServiceState, id: &str) -> Result<Value> {
    if !s
        .state_directory
        .join("interactive-chat-shares/interactive.sqlite3")
        .try_exists()
        .map_err(failed)?
    {
        return Ok(json!({"shares":[]}));
    }
    let db = db(s, false, false)?;
    let mut q=db.prepare("SELECT id,title,created_at,expires_at,revoked_at,redeemed_at FROM interactive_shares WHERE session_id=? ORDER BY created_at DESC,id DESC LIMIT 100").map_err(failed)?;
    let items=q.query_map([id],|r|Ok(json!({"id":r.get::<_,String>(0)?,"title":r.get::<_,String>(1)?,"created_at":r.get::<_,f64>(2)?,"expires_at":r.get::<_,Option<f64>>(3)?,"revoked_at":r.get::<_,Option<f64>>(4)?,"redeemed_at":r.get::<_,Option<f64>>(5)?}))).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
    Ok(json!({"shares":items}))
}
async fn live(s: &Arc<ServiceState>, id: &str) -> Result<()> {
    if !files::valid_id(id) || s.token.is_empty() {
        return Err(missing());
    }
    let row = crate::codex_controls::session(s, id).await?;
    if !crate::native_turn_events::enabled(s, &row)
        || row["backend"] != "codex"
        || row["archived"] == true
        || row["_fork_initializing"] == true
    {
        return Err(missing());
    }
    Ok(())
}
async fn create(s: Arc<ServiceState>, id: String, b: Value) -> Result<Value> {
    let _guard = s
        .turn_receipts
        .as_ref()
        .ok_or_else(changed)?
        .lifecycle(&id)
        .await?;
    live(&s, &id).await?;
    if b["confirmed_interactive"] != true
        || b.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "confirmed_interactive" | "title" | "expires_at" | "base_url"
                )
            })
        })
    {
        return Err(error(
            400,
            "Trusted interactive collaboration must be explicitly confirmed",
        ));
    }
    worker(move||{
        let base=match b.get("base_url"){Some(v)=>origin(v.as_str().ok_or_else(bad)?)?,None=>origin(&format!("http://{}",s.listener))?};
        let title=if b["title"].is_null(){"Shared conversation"}else{b["title"].as_str().filter(|t|!t.trim().is_empty()&&t.chars().count()<=256).ok_or_else(bad)?};
        let ts=now();
        let expiry=if b["expires_at"].is_null(){None}else{Some(b["expires_at"].as_f64().filter(|v|*v>ts&&*v<=253402300799.).ok_or_else(bad)?)};
        let mut bytes=[0;32];getrandom::fill(&mut bytes).map_err(failed)?;
        let secret=B64.encode(bytes);
        getrandom::fill(&mut bytes).map_err(failed)?;
        let key=format!("interactive_{:032x}",u128::from_be_bytes(bytes[..16].try_into().unwrap()));
        db(&s,true,true)?.execute("INSERT INTO interactive_shares(id,session_id,title,created_at,expires_at,invite_hash,public_origin) VALUES(?,?,?,?,?,?,?)",params![key,id,title,ts,expiry,Sha256::digest(secret.as_bytes()).to_vec(),base]).map_err(failed)?;
        let path=format!("/interactive-chat/{key}");
        Ok(json!({"id":key,"title":title,"created_at":ts,"expires_at":expiry,"revoked_at":null,"redeemed_at":null,"access_token":secret,"path":path,"url":format!("{base}{path}"),"warning":WARN}))
    }).await
}
pub(super) fn admin() -> Router<Arc<ServiceState>> {
    Router::new().route("/api/admin/interactive-chat-shares/{session_id}",get(|State(s):S,Path(id):P|async move{admin_result(worker(move||list(&s,&id)).await,false)})
    .post(|State(s):S,Path(id):P,Json(b):Json<Value>|async move{admin_result(create(s,id,b).await,true)}))
    .route("/api/admin/interactive-chat-shares/{session_id}/{share_id}",delete(|State(s):S,Path((id,k)):Path<(String,String)>|async move{
        let _g=WRITES.lock().await;
        admin_result(worker(move||{
            if db(&s,false,true)?.execute("UPDATE interactive_shares SET revoked_at=COALESCE(revoked_at,?) WHERE id=? AND session_id=?",params![now(),k,id]).map_err(failed)?!=1{return Err(missing())}
            Ok(json!({"revoked":true}))
        }).await,false)
    })).layer(DefaultBodyLimit::max(8192))
}
struct Grant {
    session: String,
    title: String,
    csrf: String,
    cookie: Option<String>,
}
fn auth(
    s: &ServiceState,
    k: &str,
    h: &HeaderMap,
    write: bool,
    redeem: Option<&str>,
) -> Result<Grant> {
    if !crate::inbox::policy::valid(k, "interactive_")
        || h.contains_key(header::AUTHORIZATION)
        || h.contains_key("x-agentsdock-token")
    {
        return Err(missing());
    }
    let db = db(s, false, redeem.is_some())?;
    let (session,title,base):(String,String,String)=db.query_row("SELECT session_id,title,public_origin FROM interactive_shares WHERE id=? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?)",params![k,now()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|_|missing())?;
    let secure = base.starts_with("https://");
    let name = if secure {
        "__Secure-AgentsDock-Chat"
    } else {
        "AgentsDock-Chat"
    };
    let single = |key: &str| h.get_all(key).iter().count() == 1;
    let val = |key: &str| h.get(key).and_then(|v| v.to_str().ok());
    if !single("host")
        || origin(&format!(
            "{}://{}",
            if secure { "https" } else { "http" },
            val("host").ok_or_else(missing)?
        ))? != base
        || (write || h.contains_key("origin"))
            && (!single("origin") || val("origin") != Some(base.as_str()))
        || h.contains_key("sec-fetch-site")
            && !matches!(val("sec-fetch-site"), Some("same-origin" | "none"))
    {
        return Err(missing());
    }
    let t = if let Some(v) = redeem {
        v
    } else {
        if !single("cookie") {
            return Err(missing());
        }
        let mut values = val("cookie")
            .ok_or_else(missing)?
            .split(';')
            .filter_map(|p| p.trim().split_once('='))
            .filter(|(n, _)| *n == name);
        let t = values.next().ok_or_else(missing)?.1;
        if values.next().is_some() {
            return Err(missing());
        }
        t
    };
    if !token(t) {
        return Err(missing());
    }
    let hash = Sha256::digest(t.as_bytes()).to_vec();
    let mut mac = Hmac::<Sha256>::new_from_slice(t.as_bytes()).map_err(failed)?;
    mac.update(b"interactive-chat-csrf-v1");
    let csrf = format!("{:x}", mac.finalize().into_bytes());
    let cookie = if redeem.is_some() {
        if db.execute("UPDATE interactive_shares SET redeemed_at=COALESCE(redeemed_at,?) WHERE id=? AND invite_hash=? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?)",params![now(),k,hash,now()]).map_err(failed)?!=1{return Err(missing())}
        Some(format!(
            "{name}={t}; HttpOnly; SameSite=Strict; Path=/interactive-chat/{k}{}",
            if secure { "; Secure" } else { "" }
        ))
    } else {
        db.query_row("SELECT 1 FROM interactive_shares WHERE id=? AND (invite_hash=? OR browser_hash=?) AND redeemed_at IS NOT NULL AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?)",params![k,hash,hash,now()],|_|Ok(())).map_err(|_|missing())?;
        if write && (!single("x-chat-csrf") || val("x-chat-csrf") != Some(csrf.as_str())) {
            return Err(missing());
        }
        None
    };
    Ok(Grant {
        session,
        title,
        csrf,
        cookie,
    })
}
async fn authorize(s: &Arc<ServiceState>, k: &str, h: &HeaderMap, write: bool) -> Result<Grant> {
    let (service, key, headers) = (s.clone(), k.to_owned(), h.clone());
    let g = worker(move || auth(&service, &key, &headers, write, None)).await?;
    live(s, &g.session).await?;
    Ok(g)
}
async fn queue(s: &ServiceState, id: &str) -> Result<Vec<Value>> {
    let snap = crate::native_turn_events::snapshot(s, id, 0)
        .await
        .ok_or_else(changed)?;
    let queue = crate::turn_queue::fold(&snap.events)?;
    Ok(queue.pending.iter().filter(|v|v["purpose"]=="interactive_guest").map(|v|
    json!({"queued_id":v["queued_id"],"prompt":v["prompt"],"message_revision":v["message_revision"].as_u64().unwrap_or(0)})).collect())
}
async fn snapshot(s: Arc<ServiceState>, k: String, h: HeaderMap) -> Result<Value> {
    let g = authorize(&s, &k, &h, false).await?;
    let busy = s.turn_control.is_active(&g.session);
    let pending = queue(&s, &g.session).await?;
    worker(move||{
        let data=project(&s,&g.session,None,true)?;
        auth(&s,&k,&h,false,None)?;
        Ok(json!({"revision":data["digest"],"busy":busy,"queued_turns":pending,"messages":data["messages"],"title":g.title,"csrf":g.csrf}))
    }).await
}
fn reply(v: Result<Value>, code: StatusCode) -> Response {
    match v {
        Ok(data) => locked((code, Json(data)).into_response()),
        Err(e) => locked(response(Err(e))),
    }
}
async fn state(State(s): S, Path(k): P, h: HeaderMap) -> Response {
    reply(snapshot(s, k, h).await, StatusCode::OK)
}
async fn events(State(s): S, Path(k): P, h: HeaderMap) -> Response {
    use tokio::io::AsyncWriteExt;
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let Ok(permit) = SLOTS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if authorize(&s, &k, &h, false).await.is_err() {
        return unavailable();
    }
    let (mut sink, reader) = tokio::io::duplex(8192);
    tokio::spawn(async move {
        let _permit = permit;
        let mut last = Value::Null;
        for _ in 0..120 {
            let Ok(data) = snapshot(s.clone(), k.clone(), h.clone()).await else {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    sink.write_all(b"event: unavailable\ndata: {}\n\n"),
                )
                .await;
                break;
            };
            let rev = json!([data["revision"], data["busy"]]);
            let msg = if rev != last {
                last = rev;
                format!("event: state\ndata: {data}\n\n")
            } else {
                ": heartbeat\n\n".into()
            };
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), sink.write_all(msg.as_bytes())).await,
                Ok(Ok(()))
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    locked(
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(reader)),
        )
            .into_response(),
    )
}
async fn redeem(State(s): S, Path(k): P, h: HeaderMap, Json(b): Json<Value>) -> Response {
    if b.as_object().is_none_or(|o| o.len() != 1) {
        return unavailable();
    }
    let Ok(g) = worker(move || {
        auth(
            &s,
            &k,
            &h,
            true,
            Some(b["invitation_token"].as_str().ok_or_else(missing)?),
        )
    })
    .await
    else {
        return unavailable();
    };
    let Some(cookie) = g.cookie.and_then(|c| HeaderValue::from_str(&c).ok()) else {
        return unavailable();
    };
    locked(
        (
            [(header::SET_COOKIE, cookie)],
            Json(json!({"redeemed":true,"csrf":g.csrf})),
        )
            .into_response(),
    )
}
fn reserve(
    s: &ServiceState,
    k: &str,
    rid: &str,
    b: &Value,
    control: bool,
) -> Result<Option<Value>> {
    let db = db(s, false, true)?;
    let digest = Sha256::digest(json!([control, b]).to_string()).to_vec();
    if db.execute("INSERT INTO interactive_submissions(share_id,request_id,fingerprint,created_at) VALUES(?,?,?,?) ON CONFLICT(share_id,request_id) DO NOTHING",params![k,rid,digest,now()]).map_err(failed)?==1{return Ok(None)}
    let saved:String=db.query_row("SELECT receipt_json FROM interactive_submissions WHERE share_id=? AND request_id=? AND fingerprint=?",params![k,rid,digest],|r|r.get(0)).map_err(|_|error(409,"Request changed or acceptance unconfirmed"))?;
    Ok(Some(serde_json::from_str(&saved).map_err(failed)?))
}
async fn submit(
    s: Arc<ServiceState>,
    k: String,
    h: HeaderMap,
    b: Value,
    control: bool,
) -> Result<Value> {
    let _lock = WRITES.lock().await;
    let g = authorize(&s, &k, &h, true).await?;
    let rid = b["request_id"]
        .as_str()
        .filter(|v| files::valid_id(v) && v.len() >= 16)
        .ok_or_else(bad)?;
    let id = g.session;
    let mut keys = vec![];
    if control {
        if b.as_object().is_none_or(|o| o.len() != 3) || !b["payload"].is_object() {
            return Err(bad());
        }
        match b["action"].as_str() {
            Some("state") if b["payload"] == json!({}) => return snapshot(s, k, h).await,
            Some("turn.stop") if b["payload"] == json!({}) => {}
            Some("queue.edit" | "queue.delete" | "queue.run_now" | "queue.move") => {
                let allowed: &[&str] = match b["action"].as_str() {
                    Some("queue.edit") => &["id", "prompt", "expected_message_revision"],
                    Some("queue.move") => &["id", "direction", "expected_adjacent_queued_id"],
                    _ => &["id"],
                };
                if b["payload"]
                    .as_object()
                    .is_none_or(|o| o.keys().any(|v| !allowed.contains(&v.as_str())))
                    || !queue(&s, &id)
                        .await?
                        .iter()
                        .any(|v| v["queued_id"] == b["payload"]["id"])
                {
                    return Err(bad());
                }
            }
            Some("settings.update")
                if b["payload"].as_object().is_some_and(|o| {
                    !o.is_empty()
                        && o.keys()
                            .all(|k| matches!(k.as_str(), "title" | "effort" | "model"))
                }) => {}
            _ => return Err(error(400, "Unsupported shared control")),
        }
    } else {
        if b.as_object().is_none_or(|o| {
            o.keys()
                .any(|v| !matches!(v.as_str(), "request_id" | "prompt" | "upload_ids"))
        }) || b["prompt"]
            .as_str()
            .is_none_or(|v| v.len() > 65536 || v.contains('\0'))
        {
            return Err(bad());
        }
        if let Some(ids) = b.get("upload_ids") {
            let db = db(&s, false, false)?;
            for item in ids.as_array().filter(|a| a.len() <= 32).ok_or_else(bad)? {
                let key: String = db
                    .query_row(
                        "SELECT private_ref FROM interactive_uploads WHERE share_id=? AND id=?",
                        params![k, item.as_str().ok_or_else(bad)?],
                        |r| r.get(0),
                    )
                    .map_err(|_| missing())?;
                if keys.contains(&key) {
                    return Err(bad());
                }
                keys.push(key)
            }
        }
        if keys.is_empty() && b["prompt"].as_str().unwrap_or("").trim().is_empty() {
            return Err(bad());
        }
    }
    if let Some(old) = reserve(&s, &k, rid, &b, control)? {
        return Ok(old);
    }
    let receipt = if control {
        let mut payload = b["payload"].clone();
        let key = payload
            .as_object_mut()
            .and_then(|o| o.remove("id"))
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let state = State(s.clone());
        let r = match b["action"].as_str() {
            Some("turn.stop") => crate::turn_control::stop(state, Path(id)).await,
            Some("settings.update") => {
                crate::session_updates::update(state, Path(id), Json(payload)).await
            }
            Some("queue.edit") => {
                crate::turn_queue::edit(state, Path((id, key)), Json(payload)).await
            }
            Some("queue.move") => {
                crate::turn_queue::reorder(state, Path((id, key)), Json(payload)).await
            }
            Some("queue.delete") => crate::turn_queue::remove(state, Path((id, key))).await,
            Some("queue.run_now") => crate::turn_queue::run_now(state, Path((id, key))).await,
            _ => return Err(bad()),
        };
        if !r.status().is_success() {
            return Err(changed());
        }
        json!({"accepted":true,"request_id":rid,"action":b["action"]})
    } else {
        let key = format!("guest_{:x}", Sha256::digest(format!("{k}/{rid}")));
        let (code, r) = crate::turn_admission::guest_send(
            s.clone(),
            id,
            json!({"client_request_id":key,"prompt":b["prompt"],"file_ids":keys}),
        )
        .await?;
        if code != StatusCode::OK || !r["queued"].is_boolean() {
            return Err(error(
                503,
                "Acceptance unconfirmed. Check the chat before resending.",
            ));
        }
        let mut v = json!({"accepted":true,"request_id":rid,"queued":r["queued"]});
        if r["queued"] == true {
            v["queued_id"] = r["queued_id"].clone()
        }
        v
    };
    db(&s, false, true)?
        .execute(
            "UPDATE interactive_submissions SET receipt_json=? WHERE share_id=? AND request_id=?",
            params![receipt.to_string(), k, rid],
        )
        .map_err(failed)?;
    Ok(receipt)
}
async fn post_action<const CONTROL: bool>(
    State(s): S,
    Path(k): P,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Response {
    reply(
        tokio::spawn(submit(s, k, h, b, CONTROL))
            .await
            .unwrap_or_else(|_| Err(missing())),
        StatusCode::ACCEPTED,
    )
}
async fn upload(s: Arc<ServiceState>, k: String, h: HeaderMap, data: Bytes) -> Result<Value> {
    let _lock = WRITES.lock().await;
    let g = authorize(&s, &k, &h, true).await?;
    let name = percent_encoding::percent_decode_str(
        h.get("x-chat-filename")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(bad)?,
    )
    .decode_utf8()
    .map_err(failed)?;
    let mime = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .split(';')
        .next()
        .ok_or_else(bad)?;
    if !files::valid_name(&name)
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || mime.len() > 128
        || !mime.contains('/')
    {
        return Err(bad());
    }
    let name = std::borrow::Cow::<str>::Owned(files::safe_name(&name));
    let key = format!("file_{}", uuid::Uuid::new_v4().simple());
    let item = format!("upload_{}", uuid::Uuid::new_v4().simple());
    let dir = Directory::open(&s.state_directory, true)
        .and_then(|r| r.child("files", true))
        .and_then(|r| r.child(&key, true))
        .map_err(failed)?;
    let path = s.state_directory.join("files").join(&key);
    let mut pending = files::Pending::new_guest(path.clone(), name.to_string());
    let meta = json!({"id":key,"session_id":g.session,"filename":name,"kind":"upload","path":path.join(name.as_ref()),"size":data.len(),"content_type":files::media(&name),"created_at":crate::session_creation::timestamp()?});
    let gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(changed)?
        .lifecycle(&g.session)
        .await?;
    live(&s, &g.session).await?;
    dir.write(&name, &data, None, 16 * 1024 * 1024)
        .map_err(failed)?;
    dir.write("meta.json", meta.to_string().as_bytes(), None, 65536)
        .map_err(failed)?;
    files::open(&s, &g.session, &key).map_err(failed)?;
    auth(&s, &k, &h, true, None)?;
    db(&s,false,true)?.execute("INSERT INTO interactive_uploads(id,share_id,name,media_type,byte_size,private_ref,created_at) VALUES(?,?,?,?,?,?,?)",params![item,k,name.as_ref(),mime,data.len() as i64,key,now()]).map_err(failed)?;
    crate::turn_queue::publish(&s,&g.session,json!({"type":"file_uploaded","id":uuid::Uuid::new_v4().simple().to_string(),"backend":"codex","ts":meta["created_at"],"file":meta})).await?;
    pending.keep();
    drop(gate);
    Ok(json!({"id":item,"name":name,"media_type":mime,"byte_size":data.len()}))
}
async fn attachment<const DOWNLOAD: bool>(
    State(s): S,
    Path((k, handle)): Path<(String, String)>,
    h: HeaderMap,
    method: Method,
) -> Response {
    if handle.len() > 1024 {
        return unavailable();
    }
    let Ok(g) = authorize(&s, &k, &h, false).await else {
        return unavailable();
    };
    let service = s.clone();
    let result = worker(move || {
        let data = project(&service, &g.session, None, true)?;
        let item = data["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|m| {
                ["files", "videos"]
                    .into_iter()
                    .flat_map(move |key| m[key].as_array().into_iter().flatten())
            })
            .find(|v| v["id"] == handle)
            .ok_or_else(missing)?;
        let encoded = handle
            .strip_prefix("video_")
            .or_else(|| handle.strip_prefix("file_"))
            .and_then(|v| v.split_once('.'))
            .ok_or_else(missing)?
            .0;
        let fields: Value =
            serde_json::from_slice(&B64.decode(encoded).map_err(failed)?).map_err(failed)?;
        let (v, file) = sent_attachment(
            &service,
            &g.session,
            fields[2].as_str().ok_or_else(missing)?,
            true,
        )
        .ok_or_else(missing)?;
        if &v != item
            || (!DOWNLOAD
                && !matches!(
                    v["content_type"].as_str(),
                    Some(
                        "video/mp4"
                            | "video/webm"
                            | "video/quicktime"
                            | "video/ogg"
                            | "image/png"
                            | "image/jpeg"
                            | "image/webp"
                            | "image/gif"
                    )
                ))
        {
            return Err(missing());
        }
        Ok((file, v))
    })
    .await;
    let Ok((file, v)) = result else {
        return unavailable();
    };
    if authorize(&s, &k, &h, false).await.is_err() {
        return unavailable();
    }
    let size = v["size"].as_u64().unwrap_or_default();
    let (mut writer, reader) = tokio::io::duplex(65536);
    let mut res = Response::builder()
        .header(
            header::CONTENT_TYPE,
            v["content_type"]
                .as_str()
                .unwrap_or("application/octet-stream"),
        )
        .header(
            header::CONTENT_DISPOSITION,
            if DOWNLOAD { "attachment" } else { "inline" },
        );
    let mut start = 0;
    let mut end = size - 1;
    if let Some(range) = h.get(header::RANGE) {
        let Some((left, right)) = range
            .to_str()
            .ok()
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| r.split_once('-'))
        else {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        };
        start = left.parse().unwrap_or(size);
        if !right.is_empty() {
            let Ok(n) = right.parse::<u64>() else {
                return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            };
            end = end.min(n)
        }
        if start > end {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }
        res = res
            .status(206)
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    let len = end - start + 1;
    if method == Method::GET {
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
            let mut file = tokio::fs::File::from_std(file);
            if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
                return;
            }
            let mut left = len;
            let mut buf = vec![0; 65536];
            while left > 0 {
                let n = left.min(65536) as usize;
                if file.read_exact(&mut buf[..n]).await.is_err()
                    || authorize(&s, &k, &h, false).await.is_err()
                    || writer.write_all(&buf[..n]).await.is_err()
                {
                    break;
                }
                left -= n as u64;
            }
        });
    }
    locked(
        res.header(header::CONTENT_LENGTH, len)
            .header(header::ACCEPT_RANGES, "bytes")
            .body(axum::body::Body::from_stream(
                tokio_util::io::ReaderStream::new(reader),
            ))
            .unwrap_or_else(|_| unavailable()),
    )
}
fn web(r: impl IntoResponse) -> Response {
    let mut r = locked(r.into_response());
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'unsafe-inline'; media-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"));
    r
}
pub(super) fn guest() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/interactive-chat/{share_id}",
            get(|Path(k): P| async move {
                if !crate::inbox::policy::valid(&k, "interactive_") {
                    return unavailable();
                }
                web(Html(include_str!("guest.html")))
            }),
        )
        .route(
            "/interactive-chat/assets/{*asset}",
            get(|Path(asset): P| async move {
                if asset != "guest.js" {
                    return unavailable();
                }
                web((
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("guest.js"),
                ))
            }),
        )
        .route("/interactive-chat/{share_id}/redeem", post(redeem))
        .route("/interactive-chat/{share_id}/events", get(events))
        .route("/interactive-chat/{share_id}/state", get(state))
        .route(
            "/interactive-chat/{share_id}/controls",
            get(state).post(post_action::<true>),
        )
        .route(
            "/interactive-chat/{share_id}/prompts",
            post(post_action::<false>),
        )
        .route(
            "/interactive-chat/{share_id}/files/{handle}",
            get(attachment::<true>),
        )
        .route(
            "/interactive-chat/{share_id}/media/{handle}",
            get(attachment::<false>),
        )
        .layer(DefaultBodyLimit::max(69632))
        .route(
            "/interactive-chat/{share_id}/uploads",
            post(
                |State(s): S, Path(k): P, h: HeaderMap, data: Bytes| async move {
                    reply(
                        tokio::spawn(upload(s, k, h, data))
                            .await
                            .unwrap_or_else(|_| Err(missing())),
                        StatusCode::CREATED,
                    )
                },
            )
            .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
}
