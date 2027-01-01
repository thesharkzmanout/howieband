//! Desktop file pickers, pure-Rust multi-codec audio decoding (`symphonia`),
//! drag-and-drop import staging, and native Save As export for HowieBand.

use crate::audio::{parse_reply_ok, StudioBackend};
use serde::Serialize;
use serde_json::json;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize)]
pub struct IncomingFile {
    pub file: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DecodedAudio {
    pub file: String,
    pub rate: u32,
    pub channels: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct PickAudioResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<IncomingFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PickFilesResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<IncomingFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
}

/// Safely resolve a relative or absolute path inside `project_dir/<sub_dir>`, preventing path traversal.
/// `studio-core` returns absolute paths for `export.render`, `project.pack`, and `file.write`,
/// while `decode_import_file` passes relative paths such as `"import/<uuid>.mp3"`.
pub fn resolve_project_file(project_dir: &Path, sub_dir: &str, raw_path: &str) -> Option<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        for comp in path.components() {
            if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
                return None;
            }
        }
        project_dir.join(path)
    };
    let base = if sub_dir.is_empty() {
        project_dir.to_path_buf()
    } else {
        project_dir.join(sub_dir)
    };
    let canon_base = fs::canonicalize(&base).ok()?;
    let canon_file = fs::canonicalize(&candidate).ok()?;
    if canon_file.starts_with(&canon_base) && canon_file.is_file() {
        Some(canon_file)
    } else {
        None
    }
}

/// Copy an external file into `<project>/import/<uuid>.<ext>` for `pickFiles` / drag-drop.
pub fn stage_import_file(project_dir: &Path, src: &Path) -> Result<IncomingFile, String> {
    let import_dir = project_dir.join("import");
    fs::create_dir_all(&import_dir).map_err(|_| "disk_error".to_string())?;
    let ext: String = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let suffix = if ext.is_empty() { "bin" } else { &ext };
    let unique = format!("{}.{}", Uuid::new_v4(), suffix);
    let dst = import_dir.join(&unique);
    fs::copy(src, &dst).map_err(|_| "disk_error".to_string())?;
    let display = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio")
        .to_string();
    Ok(IncomingFile {
        file: format!("import/{unique}"),
        name: display,
    })
}

pub fn stage_many(project_dir: &Path, paths: &[PathBuf]) -> Result<Vec<IncomingFile>, String> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        if p.is_file() {
            out.push(stage_import_file(project_dir, p)?);
        }
    }
    Ok(out)
}

/// Decode any supported audio file (MP3, M4A/AAC, FLAC, OGG, WAV, AIFF, ALAC, PCM)
/// into raw interleaved little-endian float32 at its native rate and channel count.
pub fn decode_to_raw_f32<F>(
    src: &Path,
    dst: &Path,
    mut on_progress: F,
) -> Result<(u32, usize), String>
where
    F: FnMut(f32),
{
    let file = File::open(src).map_err(|_| "not_found".to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = src.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|_| "decode_failed".to_string())?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "decode_failed".to_string())?;

    let track_id = track.id;
    let total_frames = track.codec_params.n_frames;
    let mut rate = track.codec_params.sample_rate.unwrap_or(48_000);
    let mut channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(2)
        .clamp(1, 8);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|_| "decode_failed".to_string())?;

    let out_file = File::create(dst).map_err(|_| "disk_error".to_string())?;
    let mut writer = BufWriter::with_capacity(1 << 16, out_file);
    let mut decoded_frames: u64 = 0;
    let mut last_bucket: i32 = -1;
    let mut any_samples = false;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymphError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio_buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(SymphError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *audio_buf.spec();
        rate = spec.rate;
        let src_ch = spec.channels.count().max(1);
        channels = src_ch.min(8);

        let mut sbuf = SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(audio_buf);
        let samples = sbuf.samples();
        if samples.is_empty() {
            continue;
        }
        any_samples = true;

        if src_ch == channels {
            for &s in samples {
                writer
                    .write_all(&s.to_le_bytes())
                    .map_err(|_| "disk_error".to_string())?;
            }
        } else {
            for frame in samples.chunks_exact(src_ch) {
                for &s in &frame[..channels] {
                    writer
                        .write_all(&s.to_le_bytes())
                        .map_err(|_| "disk_error".to_string())?;
                }
            }
        }

        decoded_frames += (samples.len() / src_ch) as u64;
        if let Some(total) = total_frames.filter(|&t| t > 0) {
            let part = (decoded_frames as f32 / total as f32).clamp(0.0, 1.0);
            let bucket = (part * 40.0) as i32;
            if bucket != last_bucket {
                last_bucket = bucket;
                on_progress(part);
            }
        }
    }

    writer.flush().map_err(|_| "disk_error".to_string())?;
    if !any_samples || !(8_000..=192_000).contains(&rate) {
        let _ = fs::remove_file(dst);
        return Err("decode_failed".to_string());
    }
    on_progress(1.0);
    Ok((rate, channels))
}

/// Decode a staged file in `<project>/import/` into `<project>/import/<stem>.f32` and remove the source.
pub fn decode_import_file<F>(
    project_dir: &Path,
    rel_file: &str,
    on_progress: F,
) -> Result<DecodedAudio, String>
where
    F: FnMut(f32),
{
    let src = resolve_project_file(project_dir, "import", rel_file)
        .ok_or_else(|| "not_found".to_string())?;
    let target_name = format!(
        "{}.f32",
        src.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("decoded")
    );
    let dst = src.with_file_name(&target_name);
    let res = decode_to_raw_f32(&src, &dst, on_progress);
    let _ = fs::remove_file(&src);
    let (rate, channels) = res?;
    Ok(DecodedAudio {
        file: format!("import/{target_name}"),
        rate,
        channels,
    })
}

/// Native single audio picker (or ZIP / .labband project when `track == true`).
pub fn pick_audio<FPicked, FProg>(
    backend: &Arc<StudioBackend>,
    track: bool,
    on_picked: FPicked,
    mut on_progress: FProg,
) -> Result<PickAudioResult, String>
where
    FPicked: FnOnce(),
    FProg: FnMut(f32),
{
    let mut dlg = rfd::FileDialog::new().set_title("Import Audio");
    if track {
        dlg = dlg
            .add_filter(
                "Audio, Stems & Projects",
                &[
                    "wav", "mp3", "m4a", "aac", "flac", "ogg", "aiff", "aif", "zip", "labband",
                    "mid", "midi",
                ],
            )
            .add_filter("All Files", &["*"]);
    } else {
        dlg = dlg
            .add_filter(
                "Audio Files",
                &["wav", "mp3", "m4a", "aac", "flac", "ogg", "aiff", "aif"],
            )
            .add_filter("All Files", &["*"]);
    }

    let Some(path) = dlg.pick_file() else {
        return Ok(PickAudioResult {
            reply: None,
            files: None,
            cancelled: Some(true),
        });
    };
    on_picked();

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if track && matches!(ext.as_str(), "zip" | "labband" | "mid" | "midi") {
        let staged = stage_import_file(backend.project_dir(), &path)?;
        return Ok(PickAudioResult {
            reply: None,
            files: Some(vec![staged]),
            cancelled: None,
        });
    }

    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Audio")
        .to_string();

    // Fast path: let studio-core read standard WAV directly without decoding.
    if ext == "wav" {
        let cmd = json!({
            "cmd": "clip.import",
            "path": path.to_string_lossy(),
            "wav": true,
            "name": name,
        })
        .to_string();
        let reply = backend.command(cmd);
        if parse_reply_ok(&reply) {
            return Ok(PickAudioResult {
                reply: Some(reply),
                files: None,
                cancelled: None,
            });
        }
    }

    // Universal path: decode via symphonia to temporary raw f32 and hand to studio-core.
    let tmp_dir = backend.project_dir().join("import");
    let _ = fs::create_dir_all(&tmp_dir);
    let tmp_path = tmp_dir.join(format!("pick-{}.f32", Uuid::new_v4()));
    let (rate, channels) = decode_to_raw_f32(&path, &tmp_path, |p| on_progress(p))?;
    let cmd = json!({
        "cmd": "clip.import",
        "path": tmp_path.to_string_lossy(),
        "rate": rate,
        "channels": channels,
        "name": name,
    })
    .to_string();
    let reply = backend.command(cmd);
    let _ = fs::remove_file(&tmp_path);
    if !parse_reply_ok(&reply) {
        return Err("decode_failed".into());
    }
    Ok(PickAudioResult {
        reply: Some(reply),
        files: None,
        cancelled: None,
    })
}

/// Native multi-file picker for stems, audio, MIDI, ZIPs, and .labband project archives.
pub fn pick_files<FPicked>(
    backend: &Arc<StudioBackend>,
    on_picked: FPicked,
) -> Result<PickFilesResult, String>
where
    FPicked: FnOnce(),
{
    let Some(paths) = rfd::FileDialog::new()
        .set_title("Import Audio, Stems, MIDI or BandLab ZIP")
        .add_filter(
            "Audio, MIDI & Projects",
            &[
                "wav", "mp3", "m4a", "aac", "flac", "ogg", "aiff", "aif", "mid", "midi", "zip",
                "labband",
            ],
        )
        .add_filter("All Files", &["*"])
        .pick_files()
    else {
        return Ok(PickFilesResult {
            files: None,
            cancelled: Some(true),
        });
    };
    on_picked();
    let files = stage_many(backend.project_dir(), &paths)?;
    Ok(PickFilesResult {
        files: Some(files),
        cancelled: None,
    })
}

/// Native desktop export ("Share" in LabBand): optional WAV->M4A conversion + native Save As dialog.
pub fn share_export(project_dir: &Path, rel_path: &str, m4a: bool) -> Result<Option<PathBuf>, String> {
    let src = resolve_project_file(project_dir, "", rel_path)
        .ok_or_else(|| "not_found".to_string())?;

    let mut temp_m4a: Option<PathBuf> = None;
    let export_src = if m4a {
        let m4a_path = src.with_extension("m4a");
        encode_wav_to_m4a(&src, &m4a_path)?;
        temp_m4a = Some(m4a_path.clone());
        m4a_path
    } else {
        src.clone()
    };

    let default_name = export_src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("HowieBand-Export.wav")
        .to_string();
    let ext = export_src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut dlg = rfd::FileDialog::new()
        .set_title("Export from HowieBand")
        .set_file_name(&default_name);
    if !ext.is_empty() {
        let label = match ext.as_str() {
            "wav" => "WAV Audio",
            "mp3" => "MP3 Audio",
            "m4a" => "M4A Audio",
            "flac" => "FLAC Audio",
            "ogg" => "OGG Vorbis Audio",
            "mid" | "midi" => "MIDI File",
            "labband" => "HowieBand Project",
            _ => "Exported File",
        };
        dlg = dlg.add_filter(label, &[ext.as_str()]).add_filter("All Files", &["*"]);
    }
    if let Some(dir) = dirs::download_dir().or_else(dirs::audio_dir).or_else(dirs::home_dir) {
        dlg = dlg.set_directory(dir);
    }

    let chosen = dlg.save_file();
    let copy_res = match chosen {
        Some(mut dst) => {
            if dst.extension().is_none() && !ext.is_empty() {
                dst.set_extension(&ext);
            }
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::copy(&export_src, &dst)
                .map(|_| Some(dst))
                .map_err(|_| "disk_error".to_string())
        }
        None => Ok(None),
    };

    if let Some(tmp) = temp_m4a {
        let _ = fs::remove_file(tmp);
    }
    copy_res
}

fn encode_wav_to_m4a(wav: &Path, out: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/afconvert")
            .args(["-f", "m4af", "-d", "aac", "-b", "256000"])
            .arg(wav)
            .arg(out)
            .status()
            .map_err(|_| "encode_failed".to_string())?;
        if status.success() && out.is_file() {
            return Ok(());
        }
        return Err("encode_failed".into());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let status = std::process::Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(wav)
            .args(["-c:a", "aac", "-b:a", "256k"])
            .arg(out)
            .status();
        if let Ok(s) = status {
            if s.success() && out.is_file() {
                return Ok(());
            }
        }
        Err("encode_failed".into())
    }
}
