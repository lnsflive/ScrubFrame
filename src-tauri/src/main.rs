#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod media;
mod scene_detection;
mod splicer;
mod updates;

use media::Media;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{
    ipc::{InvokeBody, Request},
    menu::{MenuBuilder, MenuItem, SubmenuBuilder},
    AppHandle, Emitter, Manager, State,
};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Default)]
struct PendingVideo(Mutex<Option<PathBuf>>);

#[derive(Default, Deserialize, Serialize)]
struct Settings {
    stills_folder: Option<PathBuf>,
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("settings.json"))
        .map_err(|error| error.to_string())
}

fn read_settings(app: &AppHandle) -> Result<Settings, String> {
    match fs::read(settings_path(app)?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
async fn stills_folder(app: AppHandle) -> Result<Option<PathBuf>, String> {
    Ok(read_settings(&app)?.stills_folder)
}

#[tauri::command]
async fn set_stills_folder(app: AppHandle, folder: PathBuf) -> Result<(), String> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The selected folder is unavailable.".into());
    }

    let path = settings_path(&app)?;
    let config_dir = path.parent().ok_or("The settings folder is unavailable.")?;
    fs::create_dir_all(config_dir).map_err(|error| error.to_string())?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(config_dir).map_err(|error| error.to_string())?;
    serde_json::to_writer(
        &mut temporary,
        &Settings {
            stills_folder: Some(folder),
        },
    )
    .map_err(|error| error.to_string())?;
    temporary.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

#[derive(Serialize)]
struct OpenedVideo {
    name: String,
    url: String,
}

#[tauri::command]
async fn open_video(media: State<'_, Media>, path: PathBuf) -> Result<OpenedVideo, String> {
    if !path.is_absolute() {
        return Err("Choose a video with a local or mounted file path.".into());
    }
    let metadata = fs::metadata(&path).map_err(|error| format!("Could not open video: {error}"))?;
    if !metadata.is_file() {
        return Err("Choose a video file.".into());
    }
    File::open(&path).map_err(|error| format!("Could not open video: {error}"))?;
    let name = path
        .file_name()
        .ok_or("The video has no filename.")?
        .to_string_lossy()
        .into_owned();
    Ok(OpenedVideo {
        name,
        url: media.add(path),
    })
}

#[tauri::command]
fn close_video(media: State<'_, Media>, url: &str) {
    media.remove(url);
}

#[tauri::command]
fn take_opened_video(pending: State<'_, PendingVideo>) -> Option<PathBuf> {
    pending.0.lock().expect("pending video lock").take()
}

fn open_from_os(app: &AppHandle, path: Option<PathBuf>) {
    if let Some(path) = path {
        *app.state::<PendingVideo>()
            .0
            .lock()
            .expect("pending video lock") = Some(path);
        let _ = app.emit_to("main", "open-video", ());
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn resolve_path(path: PathBuf, cwd: &Path) -> PathBuf {
    if let Some(uri) = path.to_str().filter(|path| path.starts_with("file://")) {
        if let Some(path) = tauri::Url::parse(uri)
            .ok()
            .and_then(|url| url.to_file_path().ok())
        {
            return path;
        }
    }
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

fn write_still(folder: &Path, stem: &str, png: &[u8]) -> io::Result<PathBuf> {
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    temporary.write_all(png)?;
    persist_copy(temporary.into_temp_path(), folder, stem, "png")
}

fn persist_copy(
    mut temporary: tempfile::TempPath,
    folder: &Path,
    stem: &str,
    extension: &str,
) -> io::Result<PathBuf> {
    let mut suffix = 1;
    loop {
        let name = if suffix == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem}-{suffix}.{extension}")
        };
        let path = folder.join(name);
        match temporary.persist_noclobber(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.path;
                suffix += 1;
            }
            Err(error) => return Err(error.error),
        }
    }
}

fn png_bytes<'a>(request: &'a Request<'_>) -> Result<&'a [u8], String> {
    let InvokeBody::Raw(png) = request.body() else {
        return Err("Expected PNG data.".into());
    };
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Could not encode the frame as PNG.".into());
    }
    Ok(png)
}

#[tauri::command]
async fn copy_still(app: AppHandle, request: Request<'_>) -> Result<(), String> {
    let image =
        tauri::image::Image::from_bytes(png_bytes(&request)?).map_err(|error| error.to_string())?;
    app.clipboard()
        .write_image(&image)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn save_still(app: AppHandle, request: Request<'_>) -> Result<PathBuf, String> {
    let png = png_bytes(&request)?;
    let label = request
        .headers()
        .get("x-still-name")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("Frame");
    let stem: String = percent_decode_str(label)
        .decode_utf8_lossy()
        .chars()
        .take(115)
        .map(|character| {
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let stem = format!("Frame-{}", stem.trim_matches([' ', '.']));
    let folder = read_settings(&app)?
        .stills_folder
        .ok_or("Choose a stills folder first.")?;
    write_still(&folder, &stem, png)
        .map_err(|error| format!("Could not save in {}: {error}", folder.display()))
}

fn main() {
    let initial = std::env::args_os().nth(1).and_then(|path| {
        let cwd = std::env::current_dir().ok()?;
        Some(resolve_path(PathBuf::from(path), &cwd))
    });

    let app = tauri::Builder::default()
        .manage(PendingVideo(Mutex::new(initial)))
        .manage(updates::PendingUpdate::default())
        .menu(|app| {
            let open =
                MenuItem::with_id(app, "pick-video", "Open Video…", true, Some("CmdOrCtrl+O"))?;
            let file = SubmenuBuilder::new(app, "File")
                .item(&open)
                .text("stills-folder", "Choose Stills Folder…");
            #[cfg(not(target_os = "macos"))]
            let file = file.separator().text("quit", "Quit");
            let file = file.build()?;
            let edit = SubmenuBuilder::new(app, "Edit")
                .undo()
                .redo()
                .separator()
                .cut()
                .copy()
                .paste()
                .select_all()
                .build()?;
            let video = SubmenuBuilder::new(app, "Video")
                .text("show-splicer", "Splicer")
                .build()?;
            let help = SubmenuBuilder::new(app, "Help")
                .text("about", "About ScrubFrame")
                .text("check-update", "Check for Updates…")
                .build()?;
            let menu = MenuBuilder::new(app);
            #[cfg(target_os = "macos")]
            let menu = menu.item(
                &SubmenuBuilder::new(app, "ScrubFrame")
                    .text("about", "About ScrubFrame")
                    .separator()
                    .hide()
                    .hide_others()
                    .show_all()
                    .separator()
                    .quit()
                    .build()?,
            );
            menu.items(&[&file, &edit, &video, &help]).build()
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            "quit" => app.exit(0),
            "pick-video" | "stills-folder" | "show-splicer" | "about" | "check-update" => {
                let _ = app.emit_to("main", "menu-action", event.id().as_ref());
            }
            _ => {}
        })
        .setup(|app| {
            app.manage(Media::start()?);
            Ok(())
        })
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            let path = args
                .into_iter()
                .nth(1)
                .map(|path| resolve_path(PathBuf::from(path), Path::new(&cwd)));
            open_from_os(app, path);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![
            stills_folder,
            set_stills_folder,
            open_video,
            close_video,
            take_opened_video,
            copy_still,
            save_still,
            splicer::prepare_splice,
            splicer::frame_timestamps,
            splicer::detect_scenes,
            splicer::estimate_export,
            splicer::export_clips,
            updates::check_update,
            updates::install_update,
        ])
        .build(tauri::generate_context!())
        .expect("could not initialize ScrubFrame");

    app.run(|_app, _event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Opened { urls } = _event {
            let path = urls.into_iter().find_map(|url| url.to_file_path().ok());
            if path.is_some() {
                open_from_os(_app, path);
            }
        }
    });
}
