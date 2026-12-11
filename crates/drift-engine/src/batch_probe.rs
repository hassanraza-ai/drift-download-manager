use crate::{EngineHandle, download_destination, expand_home, find_queue};
use drift_core::{
    CancellationToken,
    batch::{MAX_BATCH_URLS, ProbeResult},
    validate_url, youtube,
};
use drift_http::{HttpClient, filename, length};
use futures_util::{StreamExt, stream};
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc::UnboundedSender;

impl EngineHandle {
    pub fn probe_batch(
        &self,
        urls: Vec<String>,
        folder: Option<PathBuf>,
        queue: Option<String>,
        updates: UnboundedSender<(usize, ProbeResult)>,
    ) -> Result<(), String> {
        if urls.is_empty() || urls.len() > MAX_BATCH_URLS {
            return Err("Expand the batch before checking URLs.".into());
        }
        let (settings, queues) = {
            let inner = self.0.lock().unwrap();
            if inner.closing {
                return Err("Drift is closing.".into());
            }
            (inner.state.settings.clone(), inner.state.queues.clone())
        };
        if let Some(name) = &queue {
            find_queue(&queues, name).map_err(|error| error.to_string())?;
        }
        let runtime = self.1.clone();
        self.1.runtime.as_ref().unwrap().spawn(async move {
            let requested = queue
                .as_deref()
                .and_then(|name| find_queue(&queues, name).ok());
            let work = stream::iter(urls.into_iter().enumerate())
                .map(|(index, url)| {
                    let client = &runtime.client;
                    let settings = &settings;
                    let queues = &queues;
                    let folder = folder.as_deref();
                    async move {
                        let result = probe(client, &url, |name| {
                            download_destination(settings, queues, requested, folder, name)
                                .map(|(_, _, destination)| expand_home(destination))
                                .ok()
                        })
                        .await;
                        (index, result)
                    }
                })
                .buffer_unordered(8);
            futures_util::pin_mut!(work);
            loop {
                let row = tokio::select! {
                    _ = updates.closed() => break,
                    row = work.next() => row,
                };
                let Some(row) = row else { break };
                if updates.send(row).is_err() {
                    break;
                }
            }
        });
        Ok(())
    }
}

async fn probe(
    client: &HttpClient,
    address: &str,
    folder: impl FnOnce(&str) -> Option<PathBuf>,
) -> ProbeResult {
    let unavailable = |message: String| ProbeResult {
        status: None,
        size: None,
        conflict: false,
        message: Some(message),
    };
    let Ok(url) = validate_url(address) else {
        return unavailable("Preview unavailable for this protocol".into());
    };
    if youtube::youtube_host(&url) {
        return unavailable("Video size available after download starts".into());
    }
    let original_name = filename(&url, None);
    let stop = CancellationToken::new();
    match tokio::time::timeout(Duration::from_secs(5), client.head(url, &stop)).await {
        Ok(Ok((url, response))) => {
            let headers = response.headers();
            let success = response.status().is_success();
            let conflict = success
                && folder(&original_name).is_some_and(|directory| {
                    directory
                        .join(filename(&url, Some(headers)))
                        .symlink_metadata()
                        .is_ok()
                });
            ProbeResult {
                status: Some(response.status().as_u16()),
                size: success.then(|| length(headers)).flatten(),
                conflict,
                message: None,
            }
        }
        Ok(Err(error)) => unavailable(error.to_string()),
        Err(_) => unavailable("Timed out".into()),
    }
}
