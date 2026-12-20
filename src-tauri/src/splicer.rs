use crate::{
    media::{Media, MediaFile, SourceAudioRate, SourceRates},
    persist_copy, scene_detection,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
};
use tauri::{ipc::Channel, State};
use tokio::sync::Semaphore;

static FRAME_SCANS: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize)]
pub struct ClipRange {
    start: f64,
    end: f64,
}

fn media_command(tool: &str) -> Command {
    #[cfg(not(target_os = "macos"))]
    let command = Command::new(tool);
    #[cfg(target_os = "macos")]
    let command = {
        // Finder launches have a different PATH from Terminal launches.
        let binary = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
            .into_iter()
            .map(|dir| Path::new(dir).join(tool))
            .find(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from(tool));
        Command::new(binary)
    };
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    };
    command
}

fn ffmpeg() -> Command {
    let mut command = media_command("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-xerror"]);
    command
}

fn start_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        "Install FFmpeg and ffprobe, add both to PATH, and reopen ScrubFrame.".into()
    } else {
        format!("Could not start FFmpeg: {error}")
    }
}

fn ffmpeg_error(status: std::process::ExitStatus, detail: &str) -> String {
    let detail: String = detail.trim().chars().take(700).collect();
    if detail.is_empty() {
        format!("FFmpeg exited with {status}.")
    } else {
        format!("FFmpeg: {detail}")
    }
}

fn run(command: &mut Command) -> Result<Output, String> {
    let output = command.output().map_err(start_error)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(ffmpeg_error(
            output.status,
            &String::from_utf8_lossy(&output.stderr),
        ))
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

fn prepare_preview(source: &Path) -> Result<Option<(tempfile::TempPath, usize)>, String> {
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
            return Ok(Some((preview, selected.index)));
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
    .map(|preview| Some((preview, selected.index)))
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
    Ok(preview.map(|(preview, index)| media.add_preview(original, preview, index)))
}

fn read_frame_timestamps(source: &Path) -> Result<Vec<f64>, String> {
    let frames = run(media_command("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "V:0",
            "-show_entries",
            "frame=best_effort_timestamp_time:format=start_time",
            "-of",
            "compact=p=1:nk=1",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source))?;
    let text = String::from_utf8_lossy(&frames.stdout);
    let mut start_time = 0.0;
    let mut timestamps = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('|');
        let section = fields.next();
        let Some(time) = fields
            .next()
            .and_then(|field| field.parse::<f64>().ok())
            .filter(|time| time.is_finite())
        else {
            continue;
        };
        match section {
            Some("frame") => timestamps.push(time),
            Some("format") => start_time = time,
            _ => {}
        }
    }
    for timestamp in &mut timestamps {
        *timestamp = ((*timestamp - start_time) * 1_000_000.0).round() / 1_000_000.0;
    }
    timestamps.retain(|&time| time >= 0.0);
    timestamps.sort_unstable_by(f64::total_cmp);
    if timestamps.is_empty() {
        return Err("Could not read video frame timestamps.".into());
    }
    Ok(timestamps)
}

#[tauri::command]
pub async fn frame_timestamps(media: State<'_, Media>, url: String) -> Result<Vec<f64>, String> {
    // Resolve the file after waiting so scans for closed videos can be skipped.
    let permit = FRAME_SCANS
        .acquire()
        .await
        .map_err(|error| error.to_string())?;
    let file = media.file(&url).ok_or("Open a video first.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        read_frame_timestamps(file.path())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn find_scenes(
    source: &Path,
    threshold: f64,
    min_gap_us: i64,
    ignore_before_us: i64,
    ignore_lighting: bool,
) -> Result<Vec<f64>, String> {
    let filter = format!(
        "scale=w='min(320,iw)':h=-2,select=gte(scene\\,0),settb=AVTB,metadata=mode=print:key=lavfi.scene_score:file='pipe\\:2',scale={}:{},format=gray",
        scene_detection::WIDTH,
        scene_detection::HEIGHT,
    );
    let mut child = ffmpeg()
        .args(["-protocol_whitelist", "file", "-i"])
        .arg(source)
        .args([
            "-map", "0:V:0", "-vf", &filter, "-an", "-sn", "-dn", "-vsync", "0", "-pix_fmt",
            "gray", "-f", "rawvideo", "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(start_error)?;
    let stderr = child.stderr.take().expect("piped FFmpeg stderr");
    let log = thread::spawn(move || scene_detection::read_scene_log(BufReader::new(stderr)));
    let stdout = child.stdout.take().expect("piped FFmpeg stdout");
    let changes = scene_detection::read_structure_changes(BufReader::new(stdout), ignore_lighting);
    if changes.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    let log = log
        .join()
        .map_err(|_| "Could not read the FFmpeg scene scan.")?
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(ffmpeg_error(status, &log.errors));
    }
    let changes = changes.map_err(|error| format!("Could not read scanned frames: {error}"))?;
    if changes.len() != log.frames.len() {
        return Err("FFmpeg returned inconsistent frame timestamps during the scene scan.".into());
    }
    Ok(scene_detection::select_cuts(
        &log.frames,
        &changes,
        threshold,
        min_gap_us,
        ignore_before_us,
    ))
}

#[derive(Deserialize)]
struct RateProbe {
    streams: Vec<RateStream>,
    format: RateFormat,
}

#[derive(Deserialize)]
struct RateStream {
    index: usize,
    codec_type: Option<String>,
    bit_rate: Option<String>,
    duration: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    #[serde(default)]
    disposition: RateDisposition,
}

#[derive(Default, Deserialize)]
struct RateDisposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Deserialize)]
struct RateFormat {
    duration: Option<String>,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum ExportMode {
    #[default]
    MatchSource,
    CustomBitrate,
    TargetSize,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExportOptions {
    mode: ExportMode,
    include_video: bool,
    include_audio: bool,
    video_percent: u32,
    audio_percent: u32,
    size_limit_mb: Option<f64>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            mode: ExportMode::default(),
            include_video: true,
            include_audio: true,
            video_percent: 100,
            audio_percent: 100,
            size_limit_mb: None,
        }
    }
}

impl ExportOptions {
    fn bitrate_percentages(&self) -> (u32, u32) {
        if self.mode == ExportMode::CustomBitrate {
            (self.video_percent, self.audio_percent)
        } else {
            (100, 100)
        }
    }

    fn size_limit(&self) -> Result<Option<u64>, String> {
        if !self.include_video && !self.include_audio {
            return Err("Include video or audio to export a clip.".into());
        }
        match self.mode {
            ExportMode::MatchSource => Ok(None),
            ExportMode::CustomBitrate => {
                if [self.video_percent, self.audio_percent]
                    .iter()
                    .any(|rate| !(1..=100).contains(rate))
                {
                    return Err(
                        "Choose video and audio bitrates between 1% and 100% of the source.".into(),
                    );
                }
                Ok(None)
            }
            ExportMode::TargetSize => {
                let mb = self
                    .size_limit_mb
                    .filter(|mb| (0.01..=f64::from(u32::MAX)).contains(mb))
                    .ok_or("Enter a size limit of at least 0.01 MB.")?;
                Ok(Some((mb * 1_000_000.0).floor() as u64))
            }
        }
    }
}

#[derive(Clone)]
struct ExportRates {
    include_video: bool,
    video: Option<u64>,
    audio: Vec<u64>,
    source_video: Option<u64>,
    source_audio: u64,
    crf: u32,
}

impl ExportRates {
    fn from_source(source: &SourceRates, options: &ExportOptions) -> Result<Self, String> {
        let (video_percent, audio_percent) = options.bitrate_percentages();
        let scale = |rate: u64, percent| (rate as f64 * f64::from(percent) / 100.0).round() as u64;
        let mut audio = Vec::new();
        if options.include_audio {
            audio.extend(source.audio.iter().map(|rate| {
                scale(rate.bitrate, audio_percent)
                    .max(8_000)
                    .min(rate.aac_limit.unwrap_or(u64::MAX))
            }));
        }
        if !options.include_video && audio.is_empty() {
            return Err("This video has no audio track to export.".into());
        }
        Ok(Self {
            include_video: options.include_video,
            video: source
                .video
                .map(|rate| scale(rate, video_percent).max(1_000)),
            audio,
            source_video: source.video,
            source_audio: source.audio.iter().map(|rate| rate.bitrate).sum(),
            crf: 18 + (100 - video_percent) / 4,
        })
    }

    fn extension(&self) -> &'static str {
        if self.include_video {
            "mp4"
        } else {
            "m4a"
        }
    }

    fn estimated_bytes(&self, duration: f64) -> Option<f64> {
        let video = if self.include_video { self.video? } else { 0 };
        let total = video + self.total_audio();
        Some(total as f64 * duration / 8.0 + mp4_overhead(duration))
    }

    fn total_audio(&self) -> u64 {
        self.audio.iter().sum()
    }

    fn fit_limit(&self, duration: f64, limit: u64) -> Result<Self, String> {
        // Allow for muxing overhead and bitrate variation between the target and the
        // encoder's output. The actual file size is checked before keeping the clip.
        let budget = ((limit as f64 * 0.96 - mp4_overhead(duration)) * 8.0 / duration) as u64;
        let audio = self.total_audio();
        let audio_minimum = self.audio.len() as u64 * 8_000;
        let video_minimum = if self.include_video { 1_000 } else { 0 };
        if budget < audio_minimum + video_minimum {
            return Err(
                "The size limit is too small for this clip. Raise it or shorten the clip.".into(),
            );
        }
        if audio <= budget
            && (!self.include_video || self.video.is_some_and(|video| video <= budget - audio))
        {
            return Ok(self.clone());
        }
        let video = if self.include_video {
            let audio_reserve = audio.min((budget / 4).max(audio_minimum));
            Some(self.video.unwrap_or(u64::MAX).min(budget - audio_reserve))
        } else {
            None
        };
        let audio_budget = audio.min(budget - video.unwrap_or(0));
        let audio = self
            .audio
            .iter()
            .map(|&rate| {
                8_000
                    + ((rate - 8_000) as f64 * (audio_budget - audio_minimum) as f64
                        / (audio - audio_minimum).max(1) as f64) as u64
            })
            .collect();
        Ok(Self {
            video,
            audio,
            source_video: self.source_video,
            source_audio: self.source_audio,
            crf: self.crf,
            include_video: self.include_video,
        })
    }
}

#[derive(Serialize)]
struct PercentRange {
    min: f64,
    max: f64,
}

impl PercentRange {
    fn record(range: &mut Option<Self>, fitted: u64, source: u64) {
        if source == 0 {
            return;
        }
        let percent = fitted as f64 / source as f64 * 100.0;
        let range = range.get_or_insert(Self {
            min: percent,
            max: percent,
        });
        range.min = range.min.min(percent);
        range.max = range.max.max(percent);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportEstimate {
    bytes: Option<f64>,
    video_percent: Option<PercentRange>,
    audio_percent: Option<PercentRange>,
}

fn estimate_ranges(
    rates: &ExportRates,
    ranges: &[ClipRange],
    limit: Option<u64>,
) -> Result<ExportEstimate, String> {
    let mut estimate = ExportEstimate {
        bytes: Some(0.0),
        video_percent: None,
        audio_percent: None,
    };
    for range in ranges {
        let duration = range.end - range.start;
        let fitted = limit
            .map(|limit| rates.fit_limit(duration, limit))
            .transpose()?;
        let clip_rates = fitted.as_ref().unwrap_or(rates);
        estimate.bytes = estimate
            .bytes
            .zip(clip_rates.estimated_bytes(duration))
            .map(|(total, bytes)| total + bytes);
        if let Some(fitted) = fitted {
            if fitted.include_video {
                if let Some((fitted, source)) = fitted.video.zip(rates.source_video) {
                    PercentRange::record(&mut estimate.video_percent, fitted, source);
                }
            }
            PercentRange::record(
                &mut estimate.audio_percent,
                fitted.total_audio(),
                rates.source_audio,
            );
        }
    }
    Ok(estimate)
}

fn mp4_overhead(duration: f64) -> f64 {
    4_096.0 + duration * 800.0
}

fn packet_bytes(source: &Path, bytes: &mut HashMap<usize, u64>) -> Result<(), String> {
    let mut probe = media_command("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "packet=stream_index,size",
            "-of",
            "csv=p=0",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(start_error)?;
    let stdout = probe.stdout.take().expect("ffprobe stdout is piped");
    let read_packets = BufReader::new(stdout).lines().try_for_each(|line| {
        let line = line?;
        let mut fields = line.split(',');
        if let (Some(index), Some(size)) = (fields.next(), fields.next()) {
            if let (Ok(index), Ok(size)) = (index.parse(), size.parse::<u64>()) {
                if let Some(total) = bytes.get_mut(&index) {
                    *total += size;
                }
            }
        }
        Ok::<_, io::Error>(())
    });
    let status = probe.wait().map_err(|error| error.to_string())?;
    read_packets.map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!(
            "Could not measure source bitrate. ffprobe exited with {status}."
        ));
    }
    Ok(())
}

fn positive_number(value: Option<&str>) -> Option<f64> {
    value?
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite() && *value > 0.0)
}

fn aac_bitrate_limit(sample_rate: Option<&str>, channels: Option<u32>) -> Option<u64> {
    let sample_rate = sample_rate?.parse::<u64>().ok().filter(|&rate| rate > 0)?;
    let channels = u64::from(channels?.max(1));
    let supported_rates: [u64; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let encoder_rate = supported_rates
        .into_iter()
        .min_by_key(|rate| rate.abs_diff(sample_rate))?;
    // FFmpeg's AAC encoder allows 6,144 bits per channel per 1,024-sample frame.
    Some(6 * channels * encoder_rate)
}

fn probe_rates(source: &Path, source_video_index: Option<usize>) -> Result<SourceRates, String> {
    let output = run(media_command("ffprobe")
        .args([
            "-v", "error", "-show_entries",
            "stream=index,codec_type,bit_rate,duration,sample_rate,channels:stream_disposition=attached_pic:format=duration",
            "-of", "json", "-protocol_whitelist", "file", "-i",
        ])
        .arg(source))?;
    let probe: RateProbe = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Could not read source bitrates: {error}"))?;
    // Match the stream maps used by the encoder. Cover art is excluded by 0:V:0.
    let video = probe
        .streams
        .iter()
        .find(|stream| {
            stream.codec_type.as_deref() == Some("video")
                && stream.disposition.attached_pic == 0
                && source_video_index.is_none_or(|index| stream.index == index)
        })
        .ok_or("This file has no playable video track.")?;
    let audio = || {
        probe
            .streams
            .iter()
            .filter(|stream| stream.codec_type.as_deref() == Some("audio"))
    };
    let mut bytes: HashMap<_, _> = std::iter::once(video)
        .chain(audio())
        .filter(|stream| positive_number(stream.bit_rate.as_deref()).is_none())
        .map(|stream| (stream.index, 0))
        .collect();
    if !bytes.is_empty() {
        packet_bytes(source, &mut bytes)?;
    }
    let bitrate = |stream: &RateStream| {
        positive_number(stream.bit_rate.as_deref()).or_else(|| {
            let size = *bytes.get(&stream.index)?;
            let duration = positive_number(stream.duration.as_deref())
                .or_else(|| positive_number(probe.format.duration.as_deref()))?;
            (size > 0).then_some(size as f64 * 8.0 / duration)
        })
    };
    Ok(SourceRates {
        video: bitrate(video).map(|rate| rate.round() as u64),
        audio: audio()
            .map(|stream| SourceAudioRate {
                bitrate: bitrate(stream).unwrap_or(128_000.0).round() as u64,
                aac_limit: aac_bitrate_limit(stream.sample_rate.as_deref(), stream.channels),
            })
            .collect(),
    })
}

fn export_rates(file: &MediaFile, options: &ExportOptions) -> Result<ExportRates, String> {
    let mut cached = file
        .export_rates
        .lock()
        .map_err(|error| error.to_string())?;
    if cached.is_none() {
        *cached = Some(probe_rates(&file.original, file.source_video_index)?);
    }
    ExportRates::from_source(cached.as_ref().unwrap(), options)
}

fn ffmpeg_timestamp(seconds: f64) -> String {
    // Round in microseconds before formatting, like the Splicer's frame count.
    let micros = (seconds * 1_000_000.0).round() as u64;
    format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

fn range_command(source: &Path, range: &ClipRange) -> Command {
    let mut command = ffmpeg();
    command
        .args([
            "-ss",
            &ffmpeg_timestamp(range.start),
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source)
        .args([
            "-t",
            &ffmpeg_timestamp(range.end - range.start),
            "-map_chapters",
            "-1",
        ]);
    command
}

fn video_command(source: &Path, range: &ClipRange) -> Command {
    let mut command = range_command(source, range);
    command.args([
        "-map",
        "0:V:0",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-vsync",
        "vfr",
        // Use the same microsecond time base as the range and source frame timestamps.
        "-enc_time_base",
        "1:1000000",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
        "-progress",
        "pipe:1",
    ]);
    command
}

fn require_video(result: Output) -> Result<(), String> {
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

fn encode_clip(
    source: &Path,
    range: &ClipRange,
    output: &Path,
    rates: &ExportRates,
) -> Result<(), String> {
    let save = |command: &mut Command| -> Result<Output, String> {
        if !rates.audio.is_empty() {
            command.args(["-map", "0:a", "-c:a", "aac"]);
            for (index, rate) in rates.audio.iter().enumerate() {
                command.arg(format!("-b:a:{index}")).arg(rate.to_string());
            }
        }
        let format = if rates.include_video { "mp4" } else { "ipod" };
        run(command
            .args(["-movflags", "+faststart", "-f", format, "-y"])
            .arg(output))
    };
    if !rates.include_video {
        save(range_command(source, range).args(["-abort_on", "empty_output"]))?;
        return Ok(());
    }
    let Some(rate) = rates.video else {
        return require_video(save(
            video_command(source, range).args(["-crf", &rates.crf.to_string()]),
        )?);
    };
    let rate = rate.to_string();
    let stats = tempfile::tempdir().map_err(|error| error.to_string())?;
    let prefix = stats.path().join("video");
    require_video(run(video_command(source, range)
        .args(["-b:v", &rate, "-pass", "1", "-passlogfile"])
        .arg(&prefix)
        .args(["-an", "-f", "null", "-"]))?)?;

    // Short clips can need more bits than the target gives them. A single pass
    // can still encode them when x264 cannot meet the two-pass target.
    match save(
        video_command(source, range)
            .args(["-b:v", &rate, "-pass", "2", "-passlogfile"])
            .arg(&prefix),
    ) {
        Err(error) if error.contains("requested bitrate is too low") => {
            require_video(save(video_command(source, range).args(["-b:v", &rate]))?)
        }
        result => require_video(result?),
    }
}

fn encode_with_limit(
    source: &Path,
    range: &ClipRange,
    output: &Path,
    rates: &ExportRates,
    limit: Option<u64>,
) -> Result<(), String> {
    let Some(limit) = limit else {
        return encode_clip(source, range, output, rates);
    };
    let mut target = limit;
    for _ in 0..3 {
        let fitted = rates.fit_limit(range.end - range.start, target)?;
        encode_clip(source, range, output, &fitted)?;
        let actual = fs::metadata(output)
            .map_err(|error| error.to_string())?
            .len();
        if actual <= limit {
            return Ok(());
        }
        target = (target as f64 * (limit as f64 / actual as f64) * 0.92) as u64;
    }
    Err("Could not fit this clip within the size limit. Raise it or shorten the clip.".into())
}

fn save_clips(
    file: &MediaFile,
    folder: &Path,
    ranges: &[ClipRange],
    rates: &ExportRates,
    limit: Option<u64>,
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
            encode_with_limit(file.path(), range, &temporary, rates, limit)?;
            persist_copy(temporary, folder, &name, rates.extension())
                .map_err(|error| error.to_string())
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
    min_gap: f64,
    ignore_before: f64,
    ignore_lighting: bool,
) -> Result<Vec<f64>, String> {
    if !(0.01..=0.99).contains(&threshold) {
        return Err("Choose a cut threshold between 0.01 and 0.99.".into());
    }
    if ![min_gap, ignore_before]
        .iter()
        .all(|time| time.is_finite() && *time >= 0.0)
    {
        return Err("Use nonnegative seconds for the cut gap and scan start.".into());
    }
    let file = media.file(&url).ok_or("Open a video first.")?;
    let min_gap_us = (min_gap * 1_000_000.0).round() as i64;
    let ignore_before_us = (ignore_before * 1_000_000.0).round() as i64;
    tauri::async_runtime::spawn_blocking(move || {
        find_scenes(
            file.path(),
            threshold,
            min_gap_us,
            ignore_before_us,
            ignore_lighting,
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

fn validate_ranges(ranges: &[ClipRange]) -> Result<(), String> {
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
    Ok(())
}

#[tauri::command]
pub async fn estimate_export(
    media: State<'_, Media>,
    url: String,
    ranges: Vec<ClipRange>,
    options: ExportOptions,
) -> Result<ExportEstimate, String> {
    validate_ranges(&ranges)?;
    let limit = options.size_limit()?;
    let file = media.file(&url).ok_or("Open a video first.")?;
    tauri::async_runtime::spawn_blocking(move || {
        estimate_ranges(&export_rates(&file, &options)?, &ranges, limit)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn export_clips(
    media: State<'_, Media>,
    url: String,
    folder: PathBuf,
    ranges: Vec<ClipRange>,
    options: Option<ExportOptions>,
    progress: Channel<usize>,
) -> Result<Vec<PathBuf>, String> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The selected folder is unavailable.".into());
    }
    validate_ranges(&ranges)?;
    let options = options.unwrap_or_default();
    let limit = options.size_limit()?;
    let file = media.file(&url).ok_or("Open a video first.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let rates = export_rates(&file, &options)?;
        save_clips(&file, &folder, &ranges, &rates, limit, progress)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_summary_and_export_round_timestamps_the_same_way() {
        let start = 0.2000005;
        assert_eq!(ffmpeg_timestamp(start), "0.200001");
        assert_eq!(ffmpeg_timestamp(0.5 - start), "0.300000");
        assert_eq!(ffmpeg_timestamp(0.533867), "0.533867");
    }

    fn audio(bitrate: u64) -> SourceAudioRate {
        SourceAudioRate {
            bitrate,
            aac_limit: aac_bitrate_limit(Some("48000"), Some(2)),
        }
    }

    #[test]
    fn aac_limit_caps_match_source_but_keeps_custom_percentages_relative_to_the_source() {
        let source = SourceRates {
            video: Some(1_000_000),
            audio: vec![audio(1_536_000)],
        };
        let default = ExportRates::from_source(&source, &ExportOptions::default()).unwrap();
        assert_eq!(default.audio, [576_000]);
        let custom = ExportRates::from_source(
            &source,
            &ExportOptions {
                mode: ExportMode::CustomBitrate,
                audio_percent: 25,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(custom.audio, [384_000]);
        let estimate = estimate_ranges(
            &default,
            &[ClipRange {
                start: 0.0,
                end: 10.0,
            }],
            Some(25_000_000),
        )
        .unwrap();
        assert_eq!(estimate.audio_percent.unwrap().max, 37.5);
    }

    #[test]
    fn export_mode_uses_only_the_settings_for_that_mode() {
        let mut options: ExportOptions = serde_json::from_value(serde_json::json!({
            "mode": "targetSize",
            "videoPercent": 50,
            "audioPercent": 25,
            "sizeLimitMb": 25,
        }))
        .unwrap();
        assert_eq!(options.bitrate_percentages(), (100, 100));
        assert_eq!(options.size_limit().unwrap(), Some(25_000_000));

        options.mode = ExportMode::MatchSource;
        assert_eq!(options.bitrate_percentages(), (100, 100));
        assert_eq!(options.size_limit().unwrap(), None);

        options.mode = ExportMode::CustomBitrate;
        assert_eq!(options.bitrate_percentages(), (50, 25));
        assert_eq!(options.size_limit().unwrap(), None);
    }

    #[test]
    fn size_limit_reduces_only_the_rates_needed_to_fit() {
        let source = SourceRates {
            video: Some(1_010_926),
            audio: vec![audio(128_000)],
        };
        let rates = ExportRates::from_source(&source, &ExportOptions::default()).unwrap();
        let limit = 25_000_000;
        let short = rates.fit_limit(10.0, limit).unwrap();
        assert_eq!(short.video, source.video);
        assert_eq!(short.audio, [128_000]);

        let long = rates.fit_limit(200.0, limit).unwrap();
        assert!(long.video.unwrap() < source.video.unwrap());
        assert_eq!(long.audio, [128_000]);
        assert!(long.estimated_bytes(200.0).unwrap() < limit as f64);

        let estimate = estimate_ranges(
            &rates,
            &[
                ClipRange {
                    start: 0.0,
                    end: 200.0,
                },
                ClipRange {
                    start: 200.0,
                    end: 210.0,
                },
            ],
            Some(limit),
        )
        .unwrap();
        let video = estimate.video_percent.unwrap();
        assert_eq!(
            video.min,
            long.video.unwrap() as f64 / source.video.unwrap() as f64 * 100.0
        );
        assert_eq!(video.max, 100.0);
        let audio = estimate.audio_percent.unwrap();
        assert_eq!((audio.min, audio.max), (100.0, 100.0));
        assert_eq!(
            estimate.bytes,
            Some(long.estimated_bytes(200.0).unwrap() + short.estimated_bytes(10.0).unwrap())
        );
    }

    #[test]
    fn audio_only_size_limit_accounts_for_every_audio_track() {
        let source = SourceRates {
            video: Some(1_000_000),
            audio: vec![audio(64_000), audio(128_000)],
        };
        let options = ExportOptions {
            include_video: false,
            ..Default::default()
        };
        let rates = ExportRates::from_source(&source, &options).unwrap();
        let fitted = rates.fit_limit(10.0, 100_000).unwrap();
        assert_eq!(fitted.video, None);
        assert_eq!(fitted.audio.len(), 2);
        assert!(fitted.audio[0] < fitted.audio[1]);
        assert!(fitted.estimated_bytes(10.0).unwrap() < 100_000.0);
        assert!(rates.fit_limit(10.0, 10_000).is_err());
        let estimate = estimate_ranges(
            &rates,
            &[ClipRange {
                start: 0.0,
                end: 10.0,
            }],
            Some(100_000),
        )
        .unwrap();
        assert!(estimate.video_percent.is_none());
        assert!(estimate.audio_percent.unwrap().max < 100.0);
    }

    #[test]
    fn audio_can_use_the_budget_left_after_matching_low_bitrate_video() {
        let source = SourceRates {
            video: Some(100_000),
            audio: vec![audio(500_000)],
        };
        let rates = ExportRates::from_source(&source, &ExportOptions::default()).unwrap();
        let fitted = rates.fit_limit(60.0, 4_000_000).unwrap();
        assert_eq!(fitted.video, source.video);
        assert!(fitted.audio[0] > 400_000);
        assert!(fitted.estimated_bytes(60.0).unwrap() < 4_000_000.0);
    }
}
