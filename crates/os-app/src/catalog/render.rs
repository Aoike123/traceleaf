use crate::{MeridianApp, dto::RenderJobView, error::AppError};

impl MeridianApp {
    pub async fn cancel_queued_render(&self, id: &str) -> Result<Vec<RenderJobView>, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "render job id must not be empty".into(),
            ));
        }
        let cancelled = self.video_studio.cancel_render(id).await.map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown render job") {
                AppError::NotFound(msg)
            } else {
                AppError::Studio(msg)
            }
        })?;
        let status = self.video_studio.queue_status(None).await?;
        let jobs = status
            .jobs
            .unwrap_or_default()
            .into_iter()
            .filter(|job| job.workspace_id == cancelled.workspace_id)
            .map(|job| RenderJobView {
                id: job.job_id,
                project_id: job.deliverable_id.unwrap_or(job.workspace_id),
                state: job.status.as_str().to_owned(),
            })
            .collect();
        Ok(jobs)
    }
}
