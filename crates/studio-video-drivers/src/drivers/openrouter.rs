use super::*;
use crate::http::Auth;
use reqwest::Url;
use serde_json::{Value, json};

pub struct OpenRouter;

#[async_trait]
impl MediaDriver for OpenRouter {
    fn descriptor(&self) -> &'static DriverDescriptor {
        metadata::descriptor("openrouter")
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://openrouter.ai/api/v1"
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        if request.operation == Operation::TranscribeAudio {
            return openai_compat::transcribe(http, request, true).await;
        }
        let mut input = Input::new(request, self.descriptor())?;
        if input.args["strictParameters"] == true {
            if !input.options["provider"].is_object() {
                input.options["provider"] = json!({});
            }
            input.options["provider"]["require_parameters"] = true.into();
        }
        if request.operation == Operation::Speech {
            return openai_compat::speech(http, input, true).await;
        }
        let a = &input.args;
        let mut body = input.options.clone();
        body["model"] = input.model.into();
        body["prompt"] = required(a, "prompt")?.into();
        copy(
            &mut body,
            a,
            &[
                "aspect_ratio",
                "resolution",
                "size",
                "n",
                "seed",
                "generate_audio",
            ],
        );
        if !refs(a).is_empty() {
            body["input_references"] = json!(
                refs(a)
                    .iter()
                    .map(input_url)
                    .collect::<Result<Vec<_>, _>>()?
            );
        }
        let result = if request.operation == Operation::Image {
            image_response(
                &http.submit("images", Auth::Bearer, &body).await?,
                "image/png",
            )?
        } else {
            if let Some(v) = a.get("duration_seconds") {
                body["duration"] = v.clone();
            }
            let mut frames = Vec::new();
            for (key, role) in [
                ("first_frame_asset_id", "first_frame"),
                ("last_frame_asset_id", "last_frame"),
            ] {
                if let Some(v) = a.get(key) {
                    frames.push(json!({"type":role,"image_url":{"url":input_url(v)?}}));
                }
            }
            if !frames.is_empty() {
                body["frame_images"] = Value::Array(frames);
            }
            let reply = http.submit("videos", Auth::Bearer, &body).await?;
            let id = job_id(&reply, "/id")?;
            let polling = reply["polling_url"]
                .as_str()
                .and_then(|raw| Url::parse(raw).ok())
                .filter(|u| http.same_origin(u));
            let handle = match polling {
                Some(url) => format!("url:{url}"),
                None if id.starts_with("url:") => format!("url:{}", http.append("videos", &[&id])?),
                None => id.clone(),
            };
            openai_compat::video_result(http, &reply, &id, &handle, true)?
        };
        Ok(input.finish(result))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        openai_compat::poll_video(http, job, true).await
    }
}
