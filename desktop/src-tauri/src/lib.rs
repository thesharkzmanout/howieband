mod audio;
mod media;
mod midi;

use audio::{AudioEvents, InputsState, StartResult, StudioBackend};
use media::{DecodedAudio, IncomingFile, PickAudioResult, PickFilesResult};
use midi::{MidiBridge, MidiDevice, MidiEvents, MidiPacket};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

struct TauriEvents {
    app: AppHandle,
}

impl AudioEvents for TauriEvents {
    fn on_live(&self, json_str: String) {
        let _ = self.app.emit("studio:live", json!({ "json": json_str }));
    }
    fn on_state(&self, reply: String) {
        let _ = self.app.emit("studio:state", json!({ "reply": reply }));
    }
    fn on_stream(&self, running: bool, reason: &str, mic: bool) {
        let _ = self.app.emit(
            "studio:stream",
            json!({ "running": running, "reason": reason, "mic": mic }),
        );
    }
    fn on_inputs(&self, inputs: InputsState) {
        let _ = self.app.emit("studio:inputs", inputs);
    }
}

impl MidiEvents for TauriEvents {
    fn on_bytes(&self, packet: MidiPacket) {
        let _ = self.app.emit("midi:bytes", json!({ "list": [packet] }));
    }
    fn on_keyboards(&self, list: Vec<MidiDevice>) {
        let _ = self.app.emit("midi:keyboards", json!({ "list": list }));
    }
}

struct AppState {
    studio: Arc<StudioBackend>,
    midi: Arc<MidiBridge>,
}

fn default_project_dir() -> PathBuf {
    dirs::data_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("HowieBand")
        .join("project")
}

#[tauri::command]
async fn studio_start(
    state: State<'_, AppState>,
    mic: bool,
    safe: bool,
) -> Result<StartResult, String> {
    let studio = state.studio.clone();
    tauri::async_runtime::spawn_blocking(move || studio.start(mic, safe))
        .await
        .map_err(|_| "audio_failed".to_string())?
}

#[tauri::command]
async fn studio_command(
    state: State<'_, AppState>,
    json: String,
) -> Result<serde_json::Value, String> {
    let studio = state.studio.clone();
    let reply = tauri::async_runtime::spawn_blocking(move || studio.command(json))
        .await
        .map_err(|_| "core_error".to_string())?;
    Ok(json!({ "reply": reply }))
}

#[tauri::command]
fn studio_touch(state: State<'_, AppState>, track: String, note: i32, vel: f32) -> bool {
    state.studio.touch(&track, note, vel)
}

#[tauri::command]
async fn studio_inputs(state: State<'_, AppState>) -> Result<InputsState, String> {
    let studio = state.studio.clone();
    tauri::async_runtime::spawn_blocking(move || studio.inputs())
        .await
        .map_err(|_| "audio_failed".to_string())
}

#[tauri::command]
async fn studio_set_input(state: State<'_, AppState>, key: String) -> Result<InputsState, String> {
    let studio = state.studio.clone();
    tauri::async_runtime::spawn_blocking(move || studio.set_input(key))
        .await
        .map_err(|_| "audio_failed".to_string())?
}

#[tauri::command]
async fn studio_set_channel(
    state: State<'_, AppState>,
    channel: i32,
) -> Result<InputsState, String> {
    let studio = state.studio.clone();
    tauri::async_runtime::spawn_blocking(move || studio.set_channel(channel))
        .await
        .map_err(|_| "audio_failed".to_string())?
}

#[tauri::command]
async fn studio_facts(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let studio = state.studio.clone();
    let text = tauri::async_runtime::spawn_blocking(move || studio.facts())
        .await
        .map_err(|_| "audio_failed".to_string())?;
    Ok(json!({ "text": text }))
}

#[tauri::command]
async fn studio_pick_audio(
    app: AppHandle,
    state: State<'_, AppState>,
    track: Option<bool>,
) -> Result<PickAudioResult, String> {
    let studio = state.studio.clone();
    let is_track = track.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let app_pick = app.clone();
        let app_prog = app.clone();
        media::pick_audio(
            &studio,
            is_track,
            move || {
                let _ = app_pick.emit("studio:picked", json!({}));
            },
            move |part| {
                let _ = app_prog.emit("studio:decoding", json!({ "file": "", "part": part }));
            },
        )
    })
    .await
    .map_err(|_| "decode_failed".to_string())?
}

#[tauri::command]
async fn studio_pick_files(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PickFilesResult, String> {
    let studio = state.studio.clone();
    tauri::async_runtime::spawn_blocking(move || {
        media::pick_files(&studio, move || {
            let _ = app.emit("studio:picked", json!({}));
        })
    })
    .await
    .map_err(|_| "disk_error".to_string())?
}

#[tauri::command]
async fn studio_decode(
    app: AppHandle,
    state: State<'_, AppState>,
    file: String,
) -> Result<DecodedAudio, String> {
    let dir = state.studio.project_dir().to_path_buf();
    let file_name = file.clone();
    tauri::async_runtime::spawn_blocking(move || {
        media::decode_import_file(&dir, &file, move |part| {
            let _ = app.emit("studio:decoding", json!({ "file": file_name, "part": part }));
        })
    })
    .await
    .map_err(|_| "decode_failed".to_string())?
}

#[tauri::command]
async fn studio_share(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    m4a: Option<bool>,
) -> Result<serde_json::Value, String> {
    let dir = state.studio.project_dir().to_path_buf();
    let want_m4a = m4a.unwrap_or(false);
    let saved = tauri::async_runtime::spawn_blocking(move || media::share_export(&dir, &path, want_m4a))
        .await
        .map_err(|_| "disk_error".to_string())??;
    if let Some(dst) = saved {
        let _ = app.emit("studio:saved", json!({ "fault": "" }));
        Ok(json!({ "saved": dst.to_string_lossy() }))
    } else {
        Ok(json!({ "cancelled": true }))
    }
}

#[tauri::command]
async fn midi_open(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let midi = state.midi.clone();
    let list = tauri::async_runtime::spawn_blocking(move || midi.open())
        .await
        .map_err(|_| "midi_failed".to_string())?;
    Ok(json!({ "list": list }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let events = Arc::new(TauriEvents {
                app: app.handle().clone(),
            });
            let studio = Arc::new(
                StudioBackend::new(default_project_dir(), events.clone())
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?,
            );
            let midi = Arc::new(MidiBridge::new(events));
            app.manage(AppState { studio, midi });
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                if paths.is_empty() {
                    return;
                }
                let app = window.app_handle().clone();
                let dir = app.state::<AppState>().studio.project_dir().to_path_buf();
                let dropped = paths.clone();
                std::thread::spawn(move || {
                    if let Ok(files) = media::stage_many(&dir, &dropped) {
                        if !files.is_empty() {
                            let payload: Vec<IncomingFile> = files;
                            let _ = app.emit("studio:incoming", json!({ "files": payload }));
                        }
                    }
                });
            }
            WindowEvent::CloseRequested { .. } => {
                window.app_handle().state::<AppState>().studio.shutdown();
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            studio_start,
            studio_command,
            studio_touch,
            studio_inputs,
            studio_set_input,
            studio_set_channel,
            studio_facts,
            studio_pick_audio,
            studio_pick_files,
            studio_decode,
            studio_share,
            midi_open,
        ])
        .run(tauri::generate_context!())
        .expect("error while running HowieBand");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicI32};

    struct DummyEvents;
    impl AudioEvents for DummyEvents {
        fn on_live(&self, _: String) {}
        fn on_state(&self, _: String) {}
        fn on_stream(&self, _: bool, _: &str, _: bool) {}
        fn on_inputs(&self, _: InputsState) {}
    }

    #[test]
    fn backend_core_commands_and_resampler() {
        let dir = std::env::temp_dir().join(format!("howieband-test-{}", uuid::Uuid::new_v4()));
        let backend = StudioBackend::new(dir.clone(), Arc::new(DummyEvents)).expect("open backend");

        // Verify state.get & file round-trip via serial command queue
        let st = backend.command(r#"{"cmd":"state.get"}"#.into());
        assert!(audio::parse_reply_ok(&st), "state.get failed: {st}");

        let wr = backend.command(r#"{"cmd":"file.write","name":"hello.txt","text":"howie"}"#.into());
        assert!(audio::parse_reply_ok(&wr), "file.write failed: {wr}");
        let rd = backend.command(r#"{"cmd":"file.read","name":"hello.txt"}"#.into());
        assert!(rd.contains("howie"), "file.read mismatch: {rd}");

        // Verify OutputRunner renders finite stereo samples at both 48 kHz and 44.1 kHz
        for rate in [48_000u32, 44_100u32, 96_000u32] {
            let (_prod, cons) = rtrb::RingBuffer::<f32>::new(1024);
            let mut runner = audio::OutputRunner::new(
                backend.engine.clone(),
                cons,
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicI32::new(1)),
                rate,
                2,
            );
            let mut out = vec![0.0f32; 512 * 2];
            runner.render_f32(&mut out);
            assert!(out.iter().all(|s| s.is_finite()), "non-finite audio at {rate}Hz");
        }

        // Verify path traversal safety AND absolute export paths returned by studio-core
        let wr_val: serde_json::Value = serde_json::from_str(&wr).unwrap();
        let abs_written = wr_val["result"]["path"].as_str().expect("file.write path");
        assert!(media::resolve_project_file(&dir, "", abs_written).is_some(), "absolute project path must resolve: {abs_written}");
        assert!(media::resolve_project_file(&dir, "files", "files/hello.txt").is_some());
        assert!(media::resolve_project_file(&dir, "", "../etc/passwd").is_none());
        let outside = std::env::temp_dir().join(format!("howieband-outside-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&outside, "nope").unwrap();
        assert!(media::resolve_project_file(&dir, "", &outside.to_string_lossy()).is_none(), "absolute path outside project_dir must be rejected");
        let _ = std::fs::remove_file(&outside);

        // Verify project.pack absolute path resolves cleanly for share_export
        let pk = backend.command(r#"{"cmd":"project.pack","name":"My Song","text":"{}","clips":[]}"#.into());
        assert!(audio::parse_reply_ok(&pk), "project.pack failed: {pk}");
        let pk_val: serde_json::Value = serde_json::from_str(&pk).unwrap();
        let packed_path = pk_val["result"]["path"].as_str().expect("project.pack path");
        assert!(media::resolve_project_file(&dir, "", packed_path).is_some(), "packed project path must resolve: {packed_path}");

        backend.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn symphonia_decodes_mp3_and_wav_assets() {
        let dir = std::env::temp_dir().join(format!("howieband-dec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../android/app/src/androidTest/assets/import");
        for fixture in ["pcm16.wav", "ok.mp3", "ok.m4a"] {
            let src = root.join(fixture);
            if !src.is_file() {
                continue;
            }
            let dst = dir.join(format!("{fixture}.f32"));
            let mut prog_calls = 0usize;
            let (rate, ch) = media::decode_to_raw_f32(&src, &dst, |_| prog_calls += 1)
                .unwrap_or_else(|e| panic!("failed to decode {fixture}: {e}"));
            let bytes = std::fs::metadata(&dst).unwrap().len();
            assert!((8_000..=192_000).contains(&rate), "{fixture}: bad rate {rate}");
            assert!((1..=8).contains(&ch), "{fixture}: bad ch {ch}");
            assert!(bytes > 0 && bytes % 4 == 0, "{fixture}: empty/unaligned f32 ({bytes} bytes)");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
