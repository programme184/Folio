use super::*;
impl Runtime {
    pub async fn list_permission_profiles(
        &self,
        cwd: Option<&str>,
        page_size: Option<u64>,
    ) -> Result<Vec<Value>, Error> {
        if let Some(cwd) = cwd {
            protocol::nonempty(cwd)?;
        }
        limit(page_size)?;
        let mut params = json!({});
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(size) = page_size {
            params["limit"] = json!(size);
        }
        self.inspect_pages("permissionProfile/list", params, false, |row| {
            if !row.is_object()
                || row["id"]
                    .as_str()
                    .is_none_or(|id| protocol::nonempty(id).is_err())
                || !row["allowed"].is_boolean()
                || !row["description"].is_null() && !row["description"].is_string()
            {
                return Err(protocol::bad("native permission profile is invalid"));
            }
            Ok(())
        })
        .await
    }
}
