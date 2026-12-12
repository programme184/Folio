use super::*;
use agentsdock_storage::private_directory::Directory;
use serde::Serialize;
#[derive(Serialize)]
struct Envelope<'a> {
    version: u8,
    credential_id: &'a str,
    binding: String,
    catalog_key: String,
    models: &'a IndexMap<String, bool>,
}
fn load(root: &Directory, subject: &Subject) -> Result<IndexMap<String, bool>> {
    let id = subject.credential_id().ok_or_else(unavailable)?;
    let Some(bytes) = codec::read(
        root,
        &format!("summary-capabilities-{id}.json"),
        codec::SUMMARY_LIMIT,
    )?
    else {
        return Ok(IndexMap::new());
    };
    let record = codec::object(&bytes)?;
    if !codec::valid(&record, subject) {
        return Err(unavailable());
    }
    // Read the raw models map separately: Value's sorted map would destroy
    // Python insertion order and evict a different model at the 512 limit.
    let models: IndexMap<String, Value> = agentsdock_contracts::json::parse_object_field_entries(
        std::str::from_utf8(&bytes).map_err(|_| unavailable())?,
        "models",
    )
    .map_err(|_| unavailable())?
    .ok_or_else(unavailable)?
    .into_iter()
    .collect();
    if models.len() > 512 {
        return Err(unavailable());
    }
    models
        .into_iter()
        .map(|(model, value)| {
            if super::super::endpoint::model(&json!(model))? != model {
                return Err(unavailable());
            }
            Ok((model, value.as_bool().ok_or_else(unavailable)?))
        })
        .collect()
}
pub(super) fn saved(
    root: &Directory,
    cache: &mut Cache,
    subject: &Subject,
) -> IndexMap<String, bool> {
    let Some(id) = subject.credential_id() else {
        return IndexMap::new();
    };
    if let Some((key, models)) = cache.summaries.get(id)
        && key == &subject.key()
    {
        return models.clone();
    }
    match load(root, subject) {
        Ok(models) => {
            cache
                .summaries
                .insert(id.into(), (subject.key(), models.clone()));
            models
        }
        Err(_) => IndexMap::new(),
    }
}
pub(super) fn record(
    root: &Directory,
    cache: &mut Cache,
    subject: &Subject,
    observations: impl Iterator<Item = (String, bool)>,
    guard: &dyn Fn() -> std::io::Result<()>,
) -> Result<()> {
    let Some(id) = subject.credential_id() else {
        return Ok(());
    };
    subject.validate(root)?;
    let mut models = saved(root, cache, subject);
    for (model, supported) in observations {
        models.shift_remove(&model);
        models.insert(model, supported);
    }
    while models.len() > 512 {
        models.shift_remove_index(0);
    }
    let bytes = codec::ascii(&Envelope {
        version: 1,
        credential_id: id,
        binding: subject.binding(),
        catalog_key: subject.key(),
        models: &models,
    })?;
    codec::publish(
        root,
        &format!("summary-capabilities-{id}.json"),
        &bytes,
        codec::SUMMARY_LIMIT,
        guard,
    )?;
    cache.summaries.insert(id.into(), (subject.key(), models));
    Ok(())
}
