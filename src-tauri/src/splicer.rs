use crate::{
    media::{Media, MediaFile},
    persist_copy,
};
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tauri::{ipc::Channel, State};

#[derive(Deserialize)]
pub struct ClipRange {
    start: f64,
    end: f64,
}

fn media_command(tool: &str) -> Command {
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(tool);
    #[cfg(target_os = "macos")]
    let mut command = {
        // Finder launches have a different PATH from Terminal launches.
        let binary = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
            .into_iter()
            .map(|dir| Path::new(dir).join(tool))
            .find(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from(tool));
        Command::new(binary)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn ffmpeg() -> Command {
    let mut command = media_command("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-xerror"]);
    command
}

fn run(command: &mut Command) -> Result<Output, String> {
    let output = command.output().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "Install FFmpeg and ffprobe, add both to PATH, and reopen ScrubFrame.".to_owned()
        } else {
            format!("Could not start FFmpeg: {error}")
        }
    })?;
    if output.status.success() {
        return Ok(output);
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail: String = detail.trim().chars().take(700).collect();
    if detail.is_empty() {
        Err(format!("FFmpeg exited with {}.", output.status))
    } else {
        Err(format!("FFmpeg: {detail}"))
    }
}

#[derive(Deserialize)]
struct Probe {
    streams: Vec<VideoStream>,
    format: ContainerFormat,
}

#[derive(Deserialize)]
struct VideoStream {
    index: usize,
    disposition: Disposition,
}

#[derive(Deserialize)]
struct Disposition {
    default: u8,
}

#[derive(Deserialize)]
struct ContainerFormat {
    format_name: String,
}

fn prepare_preview(source: &Path) -> Result<Option<tempfile::TempPath>, String> {
    let probe = run(media_command("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "V",
            "-show_entries",
            "stream=index:stream_disposition=default:format=format_name",
            "-of",
            "json",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source))?;
    let probe: Probe = serde_json::from_slice(&probe.stdout)
        .map_err(|error| format!("Could not identify video tracks: {error}"))?;
    let Some(first) = probe.streams.first() else {
        return Err("This file has no playable video track.".into());
    };
    if probe.streams.len() == 1 {
        return Ok(None);
    }

    let selected = probe
        .streams
        .iter()
        .find(|stream| stream.disposition.default == 1)
        .unwrap_or(first);
    let map = format!("0:{}", selected.index);
    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    // Keep the source container and codecs where possible. Only the chosen track enters
    // the preview, so playback, scene detection, and export share the same time base.
    let container = match probe.format.format_name.split(',').next().unwrap_or("") {
        "mov" if extension.eq_ignore_ascii_case("mov") => Some(("mov", ".mov")),
        "mov" => Some(("mp4", ".mp4")),
        "matroska" if extension.eq_ignore_ascii_case("webm") => Some(("webm", ".webm")),
        "matroska" => Some(("matroska", ".mkv")),
        "avi" => Some(("avi", ".avi")),
        "ogg" => Some(("ogg", ".ogv")),
        _ => None,
    };
    let make_preview = |format: &str, suffix: &str, codecs: &[&str]| {
        let preview = tempfile::Builder::new()
            .suffix(suffix)
            .tempfile()
            .map_err(|error| error.to_string())?
            .into_temp_path();
        run(ffmpeg()
            .args(["-protocol_whitelist", "file", "-i"])
            .arg(source)
            .args(["-map", &map, "-map", "0:a?", "-map_chapters", "-1"])
            .args(codecs)
            .args(["-f", format, "-y"])
            .arg(&preview))?;
        Ok(preview)
    };
    if let Some((format, suffix)) = container {
        if let Ok(preview) = make_preview(format, suffix, &["-c", "copy"]) {
            return Ok(Some(preview));
        }
    }
    make_preview(
        "mp4",
        ".mp4",
        &[
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-vsync",
            "vfr",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ],
    )
    .map(Some)
}

#[tauri::command]
pub async fn prepare_splice(
    media: State<'_, Media>,
    url: String,
) -> Result<Option<String>, String> {
    let file = media.file(&url).ok_or("Open a video first.")?;
    let original = file.original.clone();
    let preview = tauri::async_runtime::spawn_blocking(move || prepare_preview(file.path()))
        .await
        .map_err(|error| error.to_string())??;
    Ok(preview.map(|preview| media.add_preview(original, preview)))
}

fn find_scenes(source: &Path, threshold: f64) -> Result<Vec<f64>, String> {
    let filter = format!(
        "scale=w='min(320,iw)':h=-2,select=gt(scene\\,{threshold:.3}),settb=AVTB,metadata=mode=print:key=lavfi.scene_score:file=-"
    );
    let output = run(ffmpeg()
        .args(["-protocol_whitelist", "file", "-i"])
        .arg(source)
        .args([
            "-map", "0:V:0", "-vf", &filter, "-an", "-sn", "-dn", "-f", "null", "-",
        ]))?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|word| word.strip_prefix("pts:")?.parse::<i64>().ok())
        .filter(|timestamp| *timestamp > 0)
        .map(|timestamp| timestamp as f64 / 1_000_000.0)
        .collect())
}

fn encode_clip(source: &Path, range: &ClipRange, output: &Path) -> Result<(), String> {
    let result = run(ffmpeg()
        .args([
            "-ss",
            &format!("{:.6}", range.start),
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source)
        .args([
            "-t",
            &format!("{:.6}", range.end - range.start),
            "-map",
            "0:V:0",
            "-map",
            "0:a?",
            "-map_chapters",
            "-1",
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-vsync",
            "vfr",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:1",
            "-f",
            "mp4",
            "-y",
        ])
        .arg(output))?;
    let has_video = String::from_utf8_lossy(&result.stdout).lines().any(|line| {
        line.strip_prefix("frame=")
            .and_then(|count| count.trim().parse::<u64>().ok())
            .is_some_and(|count| count > 0)
    });
    if !has_video {
        return Err(
            "This range contains no video frame. Move the cut points farther apart.".into(),
        );
    }
    Ok(())
}

fn save_clips(
    file: &MediaFile,
    folder: &Path,
    ranges: &[ClipRange],
    progress: Channel<usize>,
) -> Result<Vec<PathBuf>, String> {
    let stem: String = file
        .original
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .take(45)
        .map(|character| {
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let stem = stem.trim_matches([' ', '.']);
    let mut saved = Vec::with_capacity(ranges.len());
    for (index, range) in ranges.iter().enumerate() {
        let name = if ranges.len() == 1 {
            format!("Trim-{stem}")
        } else {
            format!("Clip-{stem}-{:03}", index + 1)
        };
        let path = (|| {
            let temporary = tempfile::NamedTempFile::new_in(folder)
                .map_err(|error| error.to_string())?
                .into_temp_path();
            encode_clip(file.path(), range, &temporary)?;
            persist_copy(temporary, folder, &name, "mp4").map_err(|error| error.to_string())
        })()
        .map_err(|error: String| {
            format!(
                "Could not save clip {} of {}. {} saved in {}. {error}",
                index + 1,
                ranges.len(),
                saved.len(),
                folder.display()
            )
        })?;
        saved.push(path);
        let _ = progress.send(saved.len());
    }
    Ok(saved)
}

#[tauri::command]
pub async fn detect_scenes(
    media: State<'_, Media>,
    url: String,
    threshold: f64,
) -> Result<Vec<f64>, String> {
    if !(0.05..=0.95).contains(&threshold) {
        return Err("Choose a scene sensitivity between 5 and 95.".into());
    }
    let file = media.file(&url).ok_or("Open a video first.")?;
    tauri::async_runtime::spawn_blocking(move || find_scenes(file.path(), threshold))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn export_clips(
    media: State<'_, Media>,
    url: String,
    folder: PathBuf,
    ranges: Vec<ClipRange>,
    progress: Channel<usize>,
) -> Result<Vec<PathBuf>, String> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The selected folder is unavailable.".into());
    }
    if ranges.is_empty()
        || ranges.iter().any(|range| {
            !range.start.is_finite()
                || !range.end.is_finite()
                || range.start < 0.0
                || range.end <= range.start
        })
    {
        return Err("Choose clips with valid start and end times.".into());
    }
    let file = media.file(&url).ok_or("Open a video first.")?;
    tauri::async_runtime::spawn_blocking(move || save_clips(&file, &folder, &ranges, progress))
        .await
        .map_err(|error| error.to_string())?
}
