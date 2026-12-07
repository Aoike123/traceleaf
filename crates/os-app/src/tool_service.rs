use os_db::rusqlite::OptionalExtension;
use os_studio_sdk::{StudioSessionCtx, ToolCall, ToolResult, validate_tool_arguments};

use crate::{MeridianApp, error::AppError, turn_service::registered_root};

impl MeridianApp {
    pub async fn studio_call_tool(
        &self,
        studio_id: &str,
        mut ctx: StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, AppError> {
        let studio = self
            .studios
            .get(studio_id)
            .ok_or_else(|| AppError::NotFound(format!("unknown studio `{studio_id}`")))?;

        let root = registered_root(&self.db, &ctx.workspace_id, studio_id).await?;
        if ctx.studio_id != studio_id || ctx.root_path != root {
            return Err(AppError::InvalidArgument(
                "session studio or root_path differs from the registered workspace".into(),
            ));
        }
        ctx.root_path = root;

        let tid = ctx.thread_id.clone();
        let thread = self
            .db
            .run(move |conn| {
                conn.query_row(
                    "SELECT workspace_id, studio_id, role_id, archived FROM threads WHERE id = ?1",
                    [&tid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;

        if let Some((ws_id, th_studio, role_id, archived)) = &thread
            && (*ws_id != ctx.workspace_id
                || *th_studio != ctx.studio_id
                || *role_id != ctx.role_id
                || *archived)
        {
            return Err(AppError::InvalidArgument(
                "session scope differs from the registered thread".into(),
            ));
        }

        let def = studio
            .list_tools(&ctx)
            .await?
            .into_iter()
            .find(|t| t.name == call.name)
            .ok_or_else(|| {
                AppError::InvalidArgument(format!("unknown studio tool {}", call.name))
            })?;

        validate_tool_arguments(&def, &call.arguments)
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;

        if def.is_write {
            if thread.is_none() {
                return Err(AppError::NotFound(format!(
                    "write requires registered thread {}",
                    ctx.thread_id
                )));
            }
            if let Some(allowed) =
                crate::default_role_tools().get(&(ctx.studio_id.clone(), ctx.role_id.clone()))
                && !allowed.contains(&call.name)
            {
                return Err(AppError::InvalidArgument(format!(
                    "write tool `{}` is outside role `{}` allowlist in studio `{}`",
                    call.name, ctx.role_id, ctx.studio_id
                )));
            }
            return self.studio_leases.call_write(&*studio, &ctx, call).await;
        }

        studio.call_tool(&ctx, call).await.map_err(AppError::from)
    }
}
