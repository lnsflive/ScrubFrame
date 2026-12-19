use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<String>, String> {
    let configured = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config.get("pubkey"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    if !configured {
        return Err("This build has no update signing key. Install a signed ScrubFrame release to receive updates.".into());
    }
    if tauri::utils::platform::bundle_type().is_none() && std::env::var_os("APPIMAGE").is_none() {
        return Err("Install a ScrubFrame desktop package to receive updates.".into());
    }
    let update = app
        .updater_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?
        .check()
        .await
        .map_err(|error| error.to_string())?;
    let version = update.as_ref().map(|update| update.version.clone());
    *pending.0.lock().expect("pending update lock") = update;
    Ok(version)
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    progress: Channel<String>,
) -> Result<(), String> {
    let mut update = pending
        .0
        .lock()
        .expect("pending update lock")
        .take()
        .ok_or("Check for updates first.")?;
    update.timeout = Some(Duration::from_secs(600));
    let mut downloaded = 0;
    let mut last_percent = None;
    let result = update
        .download_and_install(
            |length, total| {
                downloaded += length as u64;
                if let Some(total) = total.filter(|total| *total > 0) {
                    let percent = (downloaded.saturating_mul(100) / total).min(100);
                    if last_percent != Some(percent) {
                        let _ = progress.send(format!("Downloading… {percent}%"));
                        last_percent = Some(percent);
                    }
                }
            },
            || {
                let _ = progress.send("Verifying and installing…".into());
            },
        )
        .await;
    if let Err(error) = result {
        *pending.0.lock().expect("pending update lock") = Some(update);
        return Err(error.to_string());
    }
    #[cfg(not(windows))]
    app.restart();
    #[cfg(windows)]
    {
        let _ = app;
        Ok(())
    }
}
