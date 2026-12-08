use os_db::rusqlite::OptionalExtension;
use os_studio_sdk::{CompiledToolSchema, StudioSessionCtx, ToolCall, ToolResult};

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

        let Some((ws_id, th_studio, role_id, archived)) = &thread else {
            return Err(AppError::NotFound(format!(
                "tool call requires registered thread {}",
                ctx.thread_id
            )));
        };
        if *ws_id != ctx.workspace_id
            || *th_studio != ctx.studio_id
            || *role_id != ctx.role_id
            || *archived
        {
            return Err(AppError::InvalidArgument(
                "session scope differs from the registered thread".into(),
            ));
        }

        // Fail closed against host role_tools BEFORE consulting studio.list_tools() metadata.
        let allowed = self
            .role_tools
            .get(&(ctx.studio_id.clone(), ctx.role_id.clone()))
            .ok_or_else(|| {
                AppError::Unauthorized(format!(
                    "role `{}` in studio `{}` has no configured tool allowlist",
                    ctx.role_id, ctx.studio_id
                ))
            })?;
        if !allowed.contains(&call.name) {
            return Err(AppError::Unauthorized(format!(
                "tool `{}` is outside role `{}` allowlist in studio `{}`",
                call.name, ctx.role_id, ctx.studio_id
            )));
        }

        let tools = studio.list_tools(&ctx).await?;
        let mut compiled_target = None;
        for tool in &tools {
            let compiled = CompiledToolSchema::compile(&tool.parameters_schema)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
            if tool.name == call.name && compiled_target.is_none() {
                compiled_target = Some(compiled);
            }
        }
        let def = tools
            .into_iter()
            .find(|t| t.name == call.name)
            .ok_or_else(|| {
                AppError::InvalidArgument(format!("unknown studio tool {}", call.name))
            })?;
        let compiled = compiled_target.ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown studio tool {}", call.name))
        })?;
        compiled
            .validate_arguments(&call.arguments)
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;

        if def.is_write {
            return self.studio_leases.call_write(studio, &ctx, call).await;
        }

        studio.call_tool(&ctx, call).await.map_err(AppError::from)
    }
}
