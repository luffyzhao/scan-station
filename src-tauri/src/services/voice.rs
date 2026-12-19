//! TTS 播报：独立有界队列 + 独立线程，绝不在 upload-worker 内同步调用；
//! 队列满直接丢（播报不是可靠链路），引擎挂掉静默降级为不播报。
//!
//! 全平台统一 sherpa-onnx 离线 TTS（VITS 中文模型）生成 f32 采样，
//! rodio 经系统音频设备播放；模型目录由 config.json 的 ttsModelDir 指定。

use crossbeam_channel::{Receiver, Sender, bounded};

use crate::data::config::AppConfig;

/// 播报队列容量：积压说明说得没有识别快，新的顶掉等待的即可。
const VOICE_QUEUE_CAP: usize = 8;

/// 默认模型目录（多说话人 VITS 中文模型，ttsSid 选音色）。
const DEFAULT_TTS_DIR: &str = "models/sherpa-onnx-vits-zh-ll";

#[derive(Clone)]
pub struct VoiceSink {
    tx: Option<Sender<String>>,
}

impl VoiceSink {
    pub fn disabled() -> Self {
        Self { tx: None }
    }

    /// 非阻塞投递；未启用或队列满都直接丢。
    pub fn speak(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(text.to_string());
        }
    }

    /// 测试用：不起 TTS 线程，接收端可断言实际投递的播报文本。
    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, Receiver<String>) {
        let (tx, rx) = bounded(VOICE_QUEUE_CAP);
        (Self { tx: Some(tx) }, rx)
    }
}

pub fn start(config: &AppConfig) -> VoiceSink {
    if !config.voice_enabled {
        return VoiceSink::disabled();
    }
    let model_dir = config.tts_model_dir.clone();
    let sid = config.tts_sid;
    let speed = config.tts_speed;
    let (tx, rx) = bounded::<String>(VOICE_QUEUE_CAP);
    match std::thread::Builder::new()
        .name("voice-tts".into())
        .spawn(move || run_sherpa(rx, model_dir, sid, speed))
    {
        Ok(_) => VoiceSink { tx: Some(tx) },
        Err(error) => {
            tracing::error!("启动 TTS 线程失败：{error}（播报已禁用）");
            VoiceSink::disabled()
        }
    }
}

fn run_sherpa(rx: Receiver<String>, model_dir: String, sid: i32, speed: f32) {
    use rodio::{OutputStream, Sink, buffer::SamplesBuffer};
    use sherpa_onnx::{
        GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig,
        OfflineTtsVitsModelConfig,
    };
    use std::path::Path;

    // 模型目录解析与 resolve_model_path 同口径：绝对路径/存在即用，
    // 否则依次尝试项目根、cargo manifest 目录，都找不到时回退项目根（报错信息可读）。
    let dir = {
        let input = Path::new(if model_dir.trim().is_empty() {
            DEFAULT_TTS_DIR
        } else {
            model_dir.trim()
        });
        if input.is_absolute() || input.is_dir() {
            input.to_path_buf()
        } else {
            let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
            let project_dir = manifest_dir.parent().unwrap_or(manifest_dir);
            [project_dir.join(input), manifest_dir.join(input)]
                .into_iter()
                .find(|candidate| candidate.is_dir())
                .unwrap_or_else(|| project_dir.join(input))
        }
    };
    let join = |name: &str| dir.join(name).to_string_lossy().into_owned();

    let config = OfflineTtsConfig {
        model: OfflineTtsModelConfig {
            vits: OfflineTtsVitsModelConfig {
                model: Some(join("model.onnx")),
                tokens: Some(join("tokens.txt")),
                lexicon: Some(join("lexicon.txt")),
                // jieba 分词字典（多音字消歧）。
                dict_dir: Some(join("dict")),
                ..Default::default()
            },
            num_threads: 2,
            ..Default::default()
        },
        ..Default::default()
    };

    // 引擎懒加载：创建失败直接让本线程退出（VoiceSink 仍在，speak 只管往队列丢，满则丢）。
    let tts = match OfflineTts::create(&config) {
        Some(tts) => tts,
        None => {
            tracing::error!(
                "初始化 sherpa-onnx TTS 失败（播报已禁用）：检查模型目录 {}",
                dir.display()
            );
            return;
        }
    };

    // 音频输出设备：拿不到就静默降级。
    let Ok((_stream, handle)) = OutputStream::try_default() else {
        tracing::error!("打开音频输出设备失败（播报已禁用）");
        return;
    };
    let Ok(sink) = Sink::try_new(&handle) else {
        tracing::error!("创建音频 Sink 失败（播报已禁用）");
        return;
    };

    let generation = GenerationConfig {
        sid,
        speed,
        ..Default::default()
    };
    for text in rx {
        let Some(audio) =
            tts.generate_with_config(&text, &generation, None::<fn(&[f32], f32) -> bool>)
        else {
            tracing::error!("TTS 合成失败，跳过本次播报");
            continue;
        };
        let sample_rate = audio.sample_rate();
        if sample_rate <= 0 {
            continue;
        }
        let samples = audio.samples().to_vec();
        if samples.is_empty() {
            continue;
        }
        sink.append(SamplesBuffer::new(1, sample_rate as u32, samples));
        // 串行播报：这条说完才取下一条。
        sink.sleep_until_end();
    }
}
