use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use serde_json::{Map, Value};
use std::{collections::HashMap, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureStatus {
    pub camera_in_use: bool,
    pub microphone_in_use: bool,
    /// 正在采集摄像头/麦克风的应用名（PipeWire 节点上报的 `application.name`）。
    /// 只能拿到应用自愿上报的名字；拿不到就留空，界面不能编。
    pub camera_apps: Vec<String>,
    pub microphone_apps: Vec<String>,
}

impl CaptureStatus {
    /// 前端只用这一份去重的应用名；摄像头、麦克风都算“正在使用”。
    pub fn apps(&self) -> Vec<String> {
        let mut apps = self.camera_apps.clone();
        apps.extend(self.microphone_apps.iter().cloned());
        apps.sort();
        apps.dedup();
        apps
    }
}

#[derive(Default)]
struct CaptureObject {
    is_node: bool,
    running: bool,
    props: Map<String, Value>,
}

#[derive(Default)]
struct CaptureGraph {
    objects: HashMap<u64, CaptureObject>,
}

impl CaptureGraph {
    fn update(&mut self, changes: Vec<Value>) -> CaptureStatus {
        for change in changes {
            let Some(id) = change["id"].as_u64() else {
                continue;
            };
            if change.get("info").is_some_and(Value::is_null) {
                self.objects.remove(&id);
                continue;
            }
            let kind = change["type"].as_str();
            if !matches!(
                kind,
                Some("PipeWire:Interface:Node" | "PipeWire:Interface:Device")
            ) && !self.objects.contains_key(&id)
            {
                continue;
            }
            let object = self.objects.entry(id).or_default();
            if let Some(kind) = kind {
                object.is_node = kind == "PipeWire:Interface:Node";
            }
            if let Some(state) = change["info"]["state"].as_str() {
                object.running = state == "running";
            }
            if let Some(props) = change["info"]["props"].as_object() {
                object.props = props.clone();
            }
        }

        let mut status = CaptureStatus::default();
        for object in self
            .objects
            .values()
            .filter(|object| object.is_node && object.running)
        {
            let props = &object.props;
            let media_class = props.get("media.class").and_then(Value::as_str);
            match media_class {
                Some("Audio/Source") => {
                    if !props
                        .get("stream.monitor")
                        .is_some_and(|value| value == true || value == "true")
                        && !props
                            .get("node.name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| name.ends_with(".monitor"))
                    {
                        status.microphone_in_use = true;
                    }
                }
                // 客户端采集流才是“哪个应用”；Audio/Source 是设备节点，
                // 它的 application.name 通常是 pipewire/alsa，不能当应用名。
                Some("Stream/Input/Audio") => {
                    status.microphone_in_use = true;
                    if let Some(app) = app_name(props) {
                        status.microphone_apps.push(app);
                    }
                }
                Some("Video/Source") => {
                    let device = props
                        .get("device.id")
                        .and_then(|id| {
                            id.as_u64()
                                .or_else(|| id.as_str().and_then(|id| id.parse().ok()))
                        })
                        .and_then(|id| self.objects.get(&id));
                    let device_api = props
                        .get("device.api")
                        .or_else(|| device.and_then(|device| device.props.get("device.api")))
                        .and_then(Value::as_str);
                    let factory = props
                        .get("factory.name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    status.camera_in_use |= matches!(device_api, Some("v4l2" | "libcamera"))
                        || factory.starts_with("api.v4l2.")
                        || factory.starts_with("api.libcamera.")
                        || props.get("media.role").and_then(Value::as_str) == Some("Camera");
                }
                // 摄像头客户端流。只有显式 media.role=Camera 的才认，
                // 避免把普通视频处理/屏幕采集误报成摄像头。
                Some("Stream/Input/Video")
                    if props.get("media.role").and_then(Value::as_str) == Some("Camera") =>
                {
                    status.camera_in_use = true;
                    if let Some(app) = app_name(props) {
                        status.camera_apps.push(app);
                    }
                }
                _ => {}
            }
        }
        status.camera_apps.sort();
        status.camera_apps.dedup();
        status.microphone_apps.sort();
        status.microphone_apps.dedup();
        status
    }
}

/// PipeWire 节点上能代表“用户态应用”的字段，按可读性排序。
/// `node.name` 放最后：它常是 `alsa_input...` 这类设备名，比不上应用名。
fn app_name(props: &Map<String, Value>) -> Option<String> {
    const KEYS: [&str; 4] = [
        "application.name",
        "application.process.binary",
        "application.id",
        "node.name",
    ];
    KEYS.iter().find_map(|key| {
        let name = props.get(*key).and_then(Value::as_str)?.trim();
        if name.is_empty() {
            return None;
        }
        match name.to_ascii_lowercase().as_str() {
            "pipewire" | "pipewire-pulse" | "wireplumber" | "pulseaudio" => None,
            _ => Some(name.to_string()),
        }
    })
}

pub(super) async fn monitor(status: Arc<ArcSwap<CaptureStatus>>) {
    loop {
        let _ = monitor_connection(&status).await;
        status.store(Arc::new(CaptureStatus::default()));
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn monitor_connection(status: &ArcSwap<CaptureStatus>) -> Result<()> {
    let mut child = Command::new("pw-dump")
        .args(["--monitor", "--no-colors", "--raw"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Failed to monitor PipeWire capture devices")?;
    let stdout = child
        .stdout
        .take()
        .context("Missing PipeWire monitor output")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut graph = CaptureGraph::default();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let changes = serde_json::from_str(&line)?;
        let next = graph.update(changes);
        if **status.load() != next {
            status.store(Arc::new(next));
        }
    }
    child.wait().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: u64, props: Value) -> Vec<Value> {
        vec![json!({
            "id": id,
            "type": "PipeWire:Interface:Node",
            "info": { "state": "running", "props": props }
        })]
    }

    #[test]
    fn a_microphone_stream_reports_the_app_name() {
        let mut graph = CaptureGraph::default();
        let status = graph.update(node(
            10,
            json!({
                "media.class": "Stream/Input/Audio",
                "application.name": "Firefox"
            }),
        ));
        assert!(status.microphone_in_use);
        assert_eq!(status.microphone_apps, vec!["Firefox"]);
    }

    #[test]
    fn a_camera_stream_reports_the_app_name_only_with_the_camera_role() {
        let mut graph = CaptureGraph::default();
        let status = graph.update(node(
            11,
            json!({
                "media.class": "Stream/Input/Video",
                "media.role": "Camera",
                "application.name": "Cheese"
            }),
        ));
        assert!(status.camera_in_use);
        assert_eq!(status.camera_apps, vec!["Cheese"]);

        let mut screen = CaptureGraph::default();
        let status = screen.update(node(
            12,
            json!({
                "media.class": "Stream/Input/Video",
                "media.role": "Screen",
                "application.name": "OBS"
            }),
        ));
        assert!(!status.camera_in_use);
        assert!(status.camera_apps.is_empty());
    }

    #[test]
    fn the_source_device_alone_is_not_an_app() {
        let mut graph = CaptureGraph::default();
        let status = graph.update(node(
            13,
            json!({
                "media.class": "Audio/Source",
                "node.name": "alsa_input.pci-0000_00_1f.3.analog-stereo",
                "application.name": "pipewire"
            }),
        ));
        assert!(status.microphone_in_use);
        assert!(status.microphone_apps.is_empty());
    }

    #[test]
    fn apps_are_deduplicated_across_camera_and_microphone() {
        let status = CaptureStatus {
            camera_in_use: true,
            microphone_in_use: true,
            camera_apps: vec!["Firefox".into()],
            microphone_apps: vec!["Firefox".into(), "Audacity".into()],
        };
        assert_eq!(status.apps(), vec!["Audacity", "Firefox"]);
    }
}
