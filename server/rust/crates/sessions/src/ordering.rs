//! Stable sidebar sections, legacy order repair and exact folder move CAS.
use crate::{Error, Mutation, Result, scalar};
use serde_json::{Value, json};
use std::{cmp::Ordering, collections::BTreeMap};
pub const ORDER_STEP: f64 = 1000.0;
pub fn section(session: &Value) -> (String, String) {
    if scalar::truth(&session["archived"]) {
        return ("archived".into(), String::new());
    }
    if scalar::truth(&session["pinned"]) {
        return ("pinned".into(), String::new());
    }
    ("folder".into(), folder(session))
}
pub fn folder(session: &Value) -> String {
    let folder = scalar::or_string(&session["folder"], "General");
    let clean = scalar::trim(&folder);
    if clean.is_empty() {
        "General".into()
    } else {
        clean.into()
    }
}
struct SortKey {
    archived: bool,
    unpinned: bool,
    folder: String,
    order: f64,
    created: String,
    id: String,
}
impl SortKey {
    fn new(row: &Value) -> Self {
        let archived = scalar::truth(&row["archived"]);
        let pinned = scalar::truth(&row["pinned"]);
        Self {
            archived,
            unpinned: !archived && !pinned,
            folder: if archived || pinned {
                String::new()
            } else {
                scalar::casefold(&folder(row))
            },
            order: scalar::order(&row["sort_order"]),
            created: scalar::or_string(&row["created_at"], ""),
            id: scalar::or_string(&row["id"], ""),
        }
    }
    fn compare(&self, other: &Self) -> Ordering {
        self.archived
            .cmp(&other.archived)
            .then_with(|| self.unpinned.cmp(&other.unpinned))
            .then_with(|| self.folder.cmp(&other.folder))
            .then_with(|| {
                self.order
                    .partial_cmp(&other.order)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| self.created.cmp(&other.created))
            .then_with(|| self.id.cmp(&other.id))
    }
}
pub fn sorted_indices(sessions: &[Value]) -> Vec<usize> {
    let mut rows: Vec<_> = sessions
        .iter()
        .enumerate()
        .map(|(index, row)| (index, SortKey::new(row)))
        .collect();
    rows.sort_by(|a, b| a.1.compare(&b.1));
    rows.into_iter().map(|(index, _)| index).collect()
}
pub fn sorted<'a>(sessions: impl IntoIterator<Item = &'a Value>) -> Vec<&'a Value> {
    let mut rows: Vec<_> = sessions
        .into_iter()
        .map(|row| (row, SortKey::new(row)))
        .collect();
    rows.sort_by(|a, b| a.1.compare(&b.1));
    rows.into_iter().map(|(row, _)| row).collect()
}
pub fn missing_orders(sessions: &[Value]) -> BTreeMap<String, Mutation> {
    let mut rows: Vec<_> = sessions.iter().collect();
    rows.sort_by(|a, b| {
        scalar::or_string(&b["updated_at"], "").cmp(&scalar::or_string(&a["updated_at"], ""))
    });
    rows.sort_by_key(|r| !scalar::truth(&r["pinned"]));
    rows.sort_by_key(|r| scalar::truth(&r["archived"]));
    let mut changes = BTreeMap::new();
    for (i, row) in rows.into_iter().enumerate() {
        if row["sort_order"].is_null() {
            let mut m = Mutation::default();
            m.set
                .insert("sort_order".into(), json!((i + 1) as f64 * ORDER_STEP));
            changes.insert(scalar::or_string(&row["id"], ""), m);
        }
    }
    changes
}
pub fn top_order(sessions: &[Value], wanted: &(String, String), excluding: Option<&str>) -> f64 {
    let rows = sessions
        .iter()
        .filter(|r| {
            section(r) == *wanted && r["id"].as_str() != excluding && !r["sort_order"].is_null()
        })
        .map(|r| scalar::order(&r["sort_order"]));
    let mut minimum = None;
    for n in rows {
        if minimum.is_none_or(|m| n < m) {
            minimum = Some(n);
        }
    }
    minimum.map(|n| n - ORDER_STEP).unwrap_or(ORDER_STEP)
}
pub struct Reorder<'a> {
    pub sid: &'a str,
    pub direction: Option<&'a str>,
    pub target: Option<&'a str>,
    pub placement: Option<&'a str>,
    pub target_folder: Option<&'a str>,
    pub now: &'a str,
}
pub fn reorder(sessions: &[Value], request: Reorder<'_>) -> Result<BTreeMap<String, Mutation>> {
    let Reorder {
        sid,
        direction,
        target,
        placement,
        target_folder,
        now,
    } = request;
    let source = sessions
        .iter()
        .find(|r| r["id"] == sid)
        .ok_or(Error::Rule(404, "session not found"))?;
    let source_section = section(source);
    let mut changes = BTreeMap::new();
    if let Some(target) = target.filter(|s| !s.is_empty()) {
        let placement =
            scalar::trim(placement.filter(|s| !s.is_empty()).unwrap_or("before")).to_lowercase();
        if !matches!(placement.as_str(), "before" | "after") {
            return Err(Error::Rule(400, "placement must be before or after"));
        }
        let target_row = sessions
            .iter()
            .find(|r| r["id"] == target)
            .ok_or(Error::Rule(404, "target session not found"))?;
        let target_section = section(target_row);
        if let Some(folder) = target_folder {
            if target_section.0 != "folder" {
                return Err(Error::Rule(
                    400,
                    "cross-section moves require a folder target",
                ));
            }
            let folder = if scalar::trim(folder).is_empty() {
                "General"
            } else {
                scalar::trim(folder)
            };
            if folder != target_section.1 {
                return Err(Error::Rule(409, "target session moved to another folder"));
            }
        }
        if target_section != source_section && target_folder.is_none() {
            return Err(Error::Rule(400, "sessions must be in the same section"));
        }
        if target == sid {
            return Ok(changes);
        }
        let mut peers: Vec<_> = sorted(sessions)
            .into_iter()
            .filter(|r| section(r) == target_section && r["id"] != sid)
            .collect();
        let index = peers
            .iter()
            .position(|r| r["id"] == target)
            .ok_or(Error::Rule(404, "target session not found"))?
            + usize::from(placement == "after");
        peers.insert(index, source);
        for (i, row) in peers.into_iter().enumerate() {
            let mut m = Mutation::default();
            m.set
                .insert("sort_order".into(), json!((i + 1) as f64 * ORDER_STEP));
            changes.insert(scalar::or_string(&row["id"], ""), m);
        }
        let m = changes
            .get_mut(sid)
            .ok_or(Error::Invalid("Reorder source identity mismatch"))?;
        m.set.insert("updated_at".into(), json!(now));
        if source_section != target_section {
            m.set.extend(serde_json::from_value::<serde_json::Map<String,Value>>(json!({"folder":target_section.1,"pinned":false,"pinned_at":null,"archived":false,"archived_at":null})).expect("static object"));
        }
        return Ok(changes);
    }
    let direction = scalar::trim(direction.unwrap_or("")).to_lowercase();
    if !matches!(direction.as_str(), "up" | "down") {
        return Err(Error::Rule(400, "direction must be up or down"));
    }
    let peers: Vec<_> = sorted(sessions)
        .into_iter()
        .filter(|r| section(r) == source_section)
        .collect();
    let index = peers
        .iter()
        .position(|r| r["id"] == sid)
        .ok_or(Error::Rule(404, "session not found"))?;
    let next = if direction == "up" {
        index.checked_sub(1)
    } else {
        index.checked_add(1).filter(|n| *n < peers.len())
    };
    if let Some(next) = next {
        let other = peers[next];
        let mut a = Mutation::default();
        a.set.insert(
            "sort_order".into(),
            json!(scalar::order(&other["sort_order"])),
        );
        a.set.insert("updated_at".into(), json!(now));
        changes.insert(sid.into(), a);
        let mut b = Mutation::default();
        b.set.insert(
            "sort_order".into(),
            json!(scalar::order(&source["sort_order"])),
        );
        changes.insert(scalar::or_string(&other["id"], ""), b);
    }
    Ok(changes)
}
