use crate::theme::{
    self, IconKind, Palette, RADIUS_CARD, RADIUS_CONTROL, RADIUS_PILL, SPACE_LG, SPACE_MD,
    SPACE_SM, SPACE_XL, SPACE_XS,
};
use dub_adapters::EngineCapability;
use dub_core::{NodeId, ProjectStatus, QcMode, Stage};
use dubd::{start_coordinator, CoordinatorHandle, DaemonConfig};
use egui::{
    Align, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea, Stroke, Vec2,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    io::{BufRead, BufReader},
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const ALL_TASK_CAPS: &[(&str, &str, &str)] = &[
    ("asr", "Konuşma tanıma (ASR)", "Ses kanalından zaman damgalı konuşma metni çıkarır."),
    ("diarize", "Konuşmacı ayrıştırma", "Sahnelerdeki konuşmacıları kimlik kümelerine ayırır."),
    ("separate", "Ses ayrıştırma", "Diyalog ile müzik ve arka plan efektlerini ayırır."),
    ("context", "Bağlam analizi", "Sahne özeti ve karakter ilişkilerini çıkarır."),
    ("translate", "Türkçe çeviri", "Bağlam, sözlük ve bellek kullanarak çevirir."),
    ("qc", "Çeviri kalite kontrolü (QC)", "İkinci model ile anlam ve tutarlılık denetimi yapar."),
    ("tts", "Yapay zekâ ses üretimi (TTS)", "Her karakter için Türkçe ses sentezler."),
    ("enhance", "Ses iyileştirme", "Loudness, EQ ve ortam uyumunu dengeler."),
    ("sync_mix", "Senkronizasyon ve miks", "Yeni sesleri arka planla hizalar ve miksler."),
    ("mux", "Video ve ses birleştirme", "Sonucu MKV veya MP4 olarak dışa aktarır."),
];

const LANGUAGES: &[(&str, &str)] = &[
    ("ar", "Arapça"), ("de", "Almanca"), ("zh", "Çince"), ("ko", "Korece"),
    ("fa", "Farsça"), ("fr", "Fransızca"), ("hi", "Hintçe"), ("nl", "Hollandaca"),
    ("en", "İngilizce"), ("es", "İspanyolca"), ("it", "İtalyanca"), ("ja", "Japonca"),
    ("pt", "Portekizce"), ("ru", "Rusça"), ("tr", "Türkçe"), ("uk", "Ukraynaca"),
];

fn language_label(code: &str) -> &str {
    if code == "auto" {
        "Otomatik algıla"
    } else {
        LANGUAGES.iter().find(|(id, _)| *id == code).map(|(_, name)| *name).unwrap_or(code)
    }
}

fn language_combo(ui: &mut egui::Ui, id: &str, selected: &mut String, width: f32, allow_auto: bool) {
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(language_label(selected))
        .show_ui(ui, |ui| {
            if allow_auto {
                ui.selectable_value(selected, "auto".to_string(), "Otomatik algıla");
            }
            for (code, name) in LANGUAGES {
                ui.selectable_value(selected, (*code).to_string(), *name);
            }
        });
}

fn validate_comfyui(endpoint: &str, workflow: &Value) -> Result<(), String> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let address = endpoint.strip_prefix("http://")
        .ok_or_else(|| "Adres http:// ile başlamalı (ör. http://127.0.0.1:8188).".to_string())?;
    let authority = address.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err("ComfyUI adresi geçersiz.".into());
    }
    let socket_addr = if authority.starts_with('[') {
        let end = authority.find(']').ok_or_else(|| "IPv6 adresi geçersiz.".to_string())?;
        let host = &authority[..=end];
        let port = authority[end + 1..].strip_prefix(':').unwrap_or("80");
        format!("{host}:{port}")
    } else if authority.matches(':').count() == 1 {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    let addr = socket_addr.to_socket_addrs().map_err(|e| format!("Adres çözümlenemedi: {e}"))?
        .next().ok_or_else(|| "Adres çözümlenemedi.".to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("Sunucuya bağlanılamadı: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    use std::io::Write;
    write!(stream, "GET /system_stats HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n")
        .map_err(|e| format!("ComfyUI isteği gönderilemedi: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).map_err(|e| format!("ComfyUI yanıt vermedi: {e}"))?;
    if !status.contains(" 200 ") {
        return Err(format!("ComfyUI /system_stats kontrolü başarısız: {}", status.trim()));
    }

    let nodes = workflow.as_object().ok_or_else(|| "İş akışı bir JSON nesnesi olmalı.".to_string())?;
    if nodes.is_empty() {
        return Err("İş akışı boş.".into());
    }
    let mut has_prompt = false;
    let mut has_output = false;
    for node in nodes.values() {
        let class_type = node.get("class_type").and_then(Value::as_str).unwrap_or("");
        if class_type.is_empty() || !node.get("inputs").is_some_and(Value::is_object) {
            return Err("İş akışındaki her düğüm class_type ve inputs içermeli.".into());
        }
        has_prompt |= class_type.contains("TextEncode") && node["inputs"].get("text").is_some();
        has_output |= class_type.contains("SaveVideo")
            || class_type.contains("VideoCombine")
            || class_type.contains("SaveAnimated")
            || class_type == "SaveImage";
    }
    if !has_prompt {
        return Err("İş akışında senaryonun aktarılabileceği bir TextEncode düğümü bulunamadı.".into());
    }
    if !has_output {
        return Err("İş akışında SaveVideo, VideoCombine veya SaveImage çıktı düğümü bulunamadı.".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectFilter {
    All,
    Processing,
    Review,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranslationFilter {
    All,
    NeedsAttention,
    Approved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelFilter {
    All,
    Asr,
    Diarize,
    Separate,
    Llm,
    Tts,
    Enhance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Projects,
    VideoGeneration,
    NewMovie,
    Progress,
    SavedWork,
    Characters,
    Translations,
    Models,
    Nodes,
    NodeSettings,
    Monitoring,
    Settings,
}

#[derive(Clone, Debug)]
enum RemediationAction {
    InstallPythonRuntime {
        capability: String,
        packages: Vec<String>,
    },
    DownloadCatalogModel {
        model_id: String,
    },
}

#[derive(Clone, Debug)]
struct RemediationOffer {
    key: String,
    title: String,
    description: String,
    permission_prompt: String,
    action_label: String,
    action: RemediationAction,
}

#[derive(Clone, Debug, Default)]
struct InstallJobState {
    title: String,
    capability: String,
    running: bool,
    done_ok: Option<bool>,
    logs: Vec<String>,
    retry_project_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct DownloadJobState {
    model_id: String,
    model_name: String,
    downloaded_bytes: u64,
    total_bytes: u64,
    running: bool,
    done_ok: Option<bool>,
    error: Option<String>,
    retry_project_id: Option<String>,
}

impl Page {
    fn groups() -> &'static [(&'static str, &'static [(Page, &'static str, IconKind)])] {
        &[
            (
                "Genel Bakış",
                &[
                    (Page::Dashboard, "Dashboard", IconKind::Dashboard),
                    (Page::Projects, "Film Projeleri", IconKind::Film),
                    (Page::VideoGeneration, "Senaryodan Video Üret", IconKind::Sparkles),
                    (Page::NewMovie, "Yeni Film Yükle", IconKind::PlusCircle),
                ],
            ),
            (
                "Dublaj Hattı",
                &[
                    (Page::Progress, "İşlem Takibi", IconKind::Activity),
                    (Page::SavedWork, "Kayıtlı İşlemler", IconKind::Bookmark),
                    (Page::Characters, "Karakter Yönetimi", IconKind::Users),
                    (Page::Translations, "Çeviri Düzenleyicisi", IconKind::Languages),
                ],
            ),
            (
                "Küme ve Modeller",
                &[
                    (Page::Models, "AI Modelleri", IconKind::Cpu),
                    (Page::Nodes, "Çalışan Bilgisayarlar", IconKind::Server),
                    (Page::NodeSettings, "İstemci Ayarları", IconKind::Sliders),
                    (Page::Monitoring, "Sistem İzleme", IconKind::Pulse),
                ],
            ),
            (
                "Tercihler",
                &[(Page::Settings, "Genel Ayarlar", IconKind::Settings)],
            ),
        ]
    }

    fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Projects => "Film Projeleri",
            Page::VideoGeneration => "Senaryodan Video Üret",
            Page::NewMovie => "Yeni Film Yükle",
            Page::Progress => "İşlem Takibi",
            Page::SavedWork => "Kayıtlı İşlemler",
            Page::Characters => "Karakter Yönetimi",
            Page::Translations => "Çeviri Düzenleyicisi",
            Page::Models => "AI Modelleri",
            Page::Nodes => "Çalışan Bilgisayarlar",
            Page::NodeSettings => "İstemci Ayarları",
            Page::Monitoring => "Sistem İzleme",
            Page::Settings => "Genel Ayarlar",
        }
    }
}

pub struct DubApp {
    rt: tokio::runtime::Runtime,
    handle: CoordinatorHandle,
    theme_mode: ThemeMode,
    resolved_dark: bool,
    reduce_motion: bool,
    sidebar_visible: bool,
    page: Page,
    page_anim_start: Instant,
    state: Value,
    loaded_models: Vec<Value>,
    last_refresh: Instant,
    status_msg: Option<(String, bool)>,
    status_msg_last: Option<(String, bool)>,
    status_msg_since: Instant,
    video_scenario: String,
    video_model_id: String,
    video_width: i64,
    video_height: i64,
    video_duration_seconds: i64,
    video_comfyui_url: String,
    video_comfyui_workflow: String,
    selected_project_id: Option<String>,
    selected_node_id: Option<String>,
    // Projeler
    project_search: String,
    project_filter: ProjectFilter,
    confirm_delete_project: Option<String>,
    // Yeni Film Yükle
    new_title: String,
    new_media_path: String,
    new_source_lang: String,
    new_target_lang: String,
    new_qc_mode: QcMode,
    new_speaker_count: i32,
    picked_file_slot: Arc<Mutex<Option<Result<String, String>>>>,
    // Kayıtlı İşlemler
    saved_loaded_pid: Option<String>,
    rerun_speaker_count: i32,
    saved_title: String,
    saved_source_lang: String,
    saved_target_lang: String,
    saved_qc_mode: QcMode,
    saved_status: ProjectStatus,
    saved_preset: String,
    saved_notes: String,
    saved_snapshot_label: String,
    // Çeviri Düzenleyicisi & Sözlük
    translation_drafts: BTreeMap<String, String>,
    translation_filter: TranslationFilter,
    glossary_src: String,
    glossary_dst: String,
    // Karakter Düzenleyici
    char_name_drafts: BTreeMap<String, String>,
    char_voice_drafts: BTreeMap<String, String>,
    char_gender_drafts: BTreeMap<String, String>,
    // Modeller & Düğümler
    model_filter: ModelFilter,
    show_custom_model_form: bool,
    custom_model_id: String,
    custom_model_name: String,
    custom_model_cap: String,
    custom_model_url: String,
    custom_model_license: String,
    custom_model_tr: String,
    custom_model_vram: i64,
    custom_model_notes: String,
    active_pairing: Option<(String, i64)>,
    confirm_promote_node: Option<String>,
    // İzinli Kurulum & Model İndirme
    dismissed_remediations: HashSet<String>,
    install_job: Arc<Mutex<InstallJobState>>,
    download_job: Arc<Mutex<DownloadJobState>>,
}

impl DubApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let data_dir = std::env::var("DUBSTUDIO_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(".dubstudio"));
        let sidecars_dir = {
            let local = PathBuf::from("sidecars");
            let beside_exe = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("sidecars")));
            [local, beside_exe.unwrap_or_default()]
                .into_iter()
                .find(|p| p.join("asr").join("main.py").is_file())
                .unwrap_or_else(|| PathBuf::from("sidecars"))
        };
        let mut cfg = DaemonConfig::single_node(data_dir, sidecars_dir);
        cfg.bind_addr = "127.0.0.1:0".into();
        cfg.advertise_addr = "127.0.0.1:0".into();
        cfg.enable_mdns = true;

        let handle = rt.block_on(start_coordinator(cfg)).expect("dubd coordinator");
        let resolved_dark = cc.egui_ctx.theme() == egui::Theme::Dark;
        theme::apply_theme(&cc.egui_ctx, resolved_dark);
        let state = handle.coord.state_json().unwrap_or(json!({}));

        Self {
            rt,
            handle,
            theme_mode: ThemeMode::System,
            resolved_dark,
            reduce_motion: false,
            sidebar_visible: true,
            page: Page::Dashboard,
            page_anim_start: Instant::now() - Duration::from_secs(1),
            state,
            loaded_models: Vec::new(),
            last_refresh: Instant::now(),
            status_msg: None,
            status_msg_last: None,
            status_msg_since: Instant::now(),
            video_scenario: String::new(),
            video_model_id: "videogen-cinematic-ffmpeg".into(),
            video_width: 1280,
            video_height: 720,
            video_duration_seconds: 30,
            video_comfyui_url: "http://127.0.0.1:8188".into(),
            video_comfyui_workflow: String::new(),
            selected_project_id: None,
            selected_node_id: None,
            project_search: String::new(),
            project_filter: ProjectFilter::All,
            confirm_delete_project: None,
            new_title: String::new(),
            new_media_path: String::new(),
            new_source_lang: "auto".into(),
            new_target_lang: "tr".into(),
            new_qc_mode: QcMode::Balanced,
            new_speaker_count: 0,
            picked_file_slot: Arc::new(Mutex::new(None)),
            saved_loaded_pid: None,
            rerun_speaker_count: 0,
            saved_title: String::new(),
            saved_source_lang: "auto".into(),
            saved_target_lang: "tr".into(),
            saved_qc_mode: QcMode::Balanced,
            saved_status: ProjectStatus::Draft,
            saved_preset: "Doğal Stüdyo".into(),
            saved_notes: String::new(),
            saved_snapshot_label: String::new(),
            translation_drafts: BTreeMap::new(),
            translation_filter: TranslationFilter::All,
            glossary_src: String::new(),
            glossary_dst: String::new(),
            char_name_drafts: BTreeMap::new(),
            char_voice_drafts: BTreeMap::new(),
            char_gender_drafts: BTreeMap::new(),
            model_filter: ModelFilter::All,
            show_custom_model_form: false,
            custom_model_id: String::new(),
            custom_model_name: String::new(),
            custom_model_cap: "tts".into(),
            custom_model_url: String::new(),
            custom_model_license: "MIT / Açık".into(),
            custom_model_tr: "native".into(),
            custom_model_vram: 0,
            custom_model_notes: String::new(),
            active_pairing: None,
            confirm_promote_node: None,
            dismissed_remediations: HashSet::new(),
            install_job: Arc::new(Mutex::new(InstallJobState::default())),
            download_job: Arc::new(Mutex::new(DownloadJobState::default())),
        }
    }

    fn set_page(&mut self, next: Page) {
        if self.page != next {
            self.page = next;
            self.page_anim_start = Instant::now();
            if next == Page::Models {
                self.last_refresh = Instant::now() - Duration::from_secs(2);
            }
        }
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let target_dark = match self.theme_mode {
            ThemeMode::System => {
                ctx.system_theme().unwrap_or_else(|| ctx.theme()) == egui::Theme::Dark
            }
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        };
        if target_dark != self.resolved_dark {
            self.resolved_dark = target_dark;
            theme::apply_theme(ctx, target_dark);
        }
    }

    fn refresh(&mut self) {
        if let Ok(s) = self.handle.coord.state_json() {
            self.state = s;
        }
        if self.page == Page::Models {
            self.loaded_models = self.rt.block_on(self.handle.sidecars.loaded_models());
        }
        if self.selected_project_id.is_none() {
            self.selected_project_id = self.state["projects"]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|p| p["project"]["id"].as_str())
                .map(str::to_string);
        }
        if self.selected_node_id.is_none() {
            self.selected_node_id = self.state["nodes"]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|n| n["id"].as_str())
                .map(str::to_string);
        }
        self.last_refresh = Instant::now();
    }

    fn run_cmd(&mut self, kind: &str, payload: Value) {
        match self.handle.coord.command(kind, &payload) {
            Ok(_) => {
                self.status_msg = Some((if kind == "generate_video" {
                    "Senaryoya bağlı video üretimi kuyruğa eklendi.".into()
                } else {
                    "Değişiklik kaydedildi.".into()
                }, false));
                self.refresh();
            }
            Err(e) => {
                self.status_msg = Some((format!("İşlem tamamlanamadı: {e}"), true));
            }
        }
    }

    fn active_project(&self) -> Option<&Value> {
        let arr = self.state["projects"].as_array()?;
        if let Some(pid) = &self.selected_project_id {
            arr.iter()
                .find(|p| p["project"]["id"].as_str() == Some(pid))
                .or_else(|| arr.first())
        } else {
            arr.first()
        }
    }

    fn page_header(&self, ui: &mut egui::Ui, p: Palette, title: &str, subtitle: &str) {
        ui.label(RichText::new(title).size(24.0).strong().color(p.label));
        ui.add_space(2.0);
        ui.label(RichText::new(subtitle).size(13.0).color(p.label_2));
        ui.add_space(SPACE_LG);
    }

    fn spawn_native_file_picker(&self) {
        let slot = self.picked_file_slot.clone();
        std::thread::spawn(move || {
            let pick = std::process::Command::new("zenity")
                .args([
                    "--file-selection",
                    "--title=Film Dosyası Seç",
                    "--file-filter=Video dosyaları (*.mkv *.mp4 *.mov *.avi)|*.mkv *.mp4 *.mov *.avi",
                ])
                .output()
                .or_else(|_| {
                    std::process::Command::new("kdialog")
                        .args(["--getopenfilename", ".", "*.mkv *.mp4 *.mov *.avi|Video Dosyaları"])
                        .output()
                });
            let result = match pick {
                Ok(out) if out.status.success() => {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if s.is_empty() {
                        Err("Dosya seçilmedi.".into())
                    } else {
                        Ok(s)
                    }
                }
                Ok(_) => Err("Dosya seçimi iptal edildi.".into()),
                Err(_) => Err("Sistem dosya seçici bulunamadı; yolu yapıştırabilir veya dosyayı sürükleyebilirsiniz.".into()),
            };
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(result);
            }
        });
    }

    fn poll_file_picker(&mut self) {
        let picked = self.picked_file_slot.lock().ok().and_then(|mut g| g.take());
        if let Some(res) = picked {
            match res {
                Ok(path_str) => {
                    let pb = PathBuf::from(&path_str);
                    if self.new_title.trim().is_empty() {
                        self.new_title = pb
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default();
                    }
                    self.new_media_path = path_str;
                }
                Err(msg) => {
                    self.status_msg = Some((msg, false));
                }
            }
        }
    }

    fn is_python_runtime_ready(&self, cap: &str) -> bool {
        for py in ["python3", "python"] {
            let p = self.handle.data_dir.join("venvs").join(cap).join("bin").join(py);
            if p.exists() {
                return true;
            }
        }
        false
    }

    fn start_runtime_install(&self, capability: &str, packages: Vec<String>, retry_project_id: Option<String>) {
        if let Ok(g) = self.install_job.lock() {
            if g.running {
                return;
            }
        }
        let venv_dir = self.handle.data_dir.join("venvs").join(capability);
        let title = format!("'{capability}' Python ortamı kuruluyor ({})", packages.join(", "));
        if let Ok(mut g) = self.install_job.lock() {
            *g = InstallJobState {
                title,
                capability: capability.to_string(),
                running: true,
                done_ok: None,
                logs: vec![format!("Sanal ortam hazırlanıyor: {}", venv_dir.display())],
                retry_project_id,
            };
        }
        let slot = self.install_job.clone();
        std::thread::spawn(move || {
            let push_log = |line: String| {
                if let Ok(mut g) = slot.lock() {
                    g.logs.push(line);
                    if g.logs.len() > 35 {
                        let extra = g.logs.len() - 35;
                        g.logs.drain(..extra);
                    }
                }
            };
            if let Some(parent) = venv_dir.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !venv_dir.join("bin").join("python").exists() {
                let out = Command::new("python3")
                    .args(["-m", "venv", &venv_dir.to_string_lossy()])
                    .output();
                match out {
                    Ok(o) if o.status.success() => {
                        push_log("Python venv oluşturuldu.".into());
                    }
                    Ok(o) => {
                        push_log(String::from_utf8_lossy(&o.stderr).trim().to_string());
                        if let Ok(mut g) = slot.lock() {
                            g.running = false;
                            g.done_ok = Some(false);
                        }
                        return;
                    }
                    Err(e) => {
                        push_log(format!("venv başlatılamadı: {e}"));
                        if let Ok(mut g) = slot.lock() {
                            g.running = false;
                            g.done_ok = Some(false);
                        }
                        return;
                    }
                }
            }
            let pip_py = venv_dir.join("bin").join("python");
            let mut cmd = Command::new(&pip_py);
            cmd.args(["-m", "pip", "install", "--no-input"])
                .args(&packages)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match cmd.spawn() {
                Ok(mut child) => {
                    let stderr_handle = child.stderr.take().map(|stderr| {
                        let slot_err = slot.clone();
                        std::thread::spawn(move || {
                            for line in BufReader::new(stderr).lines().map_while(|r| r.ok()) {
                                let trimmed = line.trim().to_string();
                                if !trimmed.is_empty() {
                                    if let Ok(mut g) = slot_err.lock() {
                                        g.logs.push(trimmed);
                                        if g.logs.len() > 35 {
                                            let extra = g.logs.len() - 35;
                                            g.logs.drain(..extra);
                                        }
                                    }
                                }
                            }
                        })
                    });
                    if let Some(stdout) = child.stdout.take() {
                        for line in BufReader::new(stdout).lines().map_while(|r| r.ok()) {
                            let trimmed = line.trim().to_string();
                            if !trimmed.is_empty() {
                                push_log(trimmed);
                            }
                        }
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
                    if ok {
                        push_log("Kurulum başarıyla tamamlandı.".into());
                    } else {
                        push_log("Kurulum hata ile sonlandı.".into());
                    }
                    if let Ok(mut g) = slot.lock() {
                        g.running = false;
                        g.done_ok = Some(ok);
                    }
                }
                Err(e) => {
                    push_log(format!("pip çalıştırılamadı: {e}"));
                    if let Ok(mut g) = slot.lock() {
                        g.running = false;
                        g.done_ok = Some(false);
                    }
                }
            }
        });
    }

    fn start_model_download(&self, model_id: &str, retry_project_id: Option<String>) {
        if let Ok(g) = self.download_job.lock() {
            if g.running {
                return;
            }
        }
        let Ok(Some(model)) = self.handle.coord.db.get_model(model_id) else {
            return;
        };
        let node_id_str = self
            .selected_node_id
            .clone()
            .unwrap_or_else(|| self.handle.coord.node_id.to_string());
        let node_id = NodeId::parse(&node_id_str).unwrap_or(self.handle.coord.node_id);
        let models_mgr = self.handle.models.clone();
        let slot = self.download_job.clone();
        if let Ok(mut g) = slot.lock() {
            *g = DownloadJobState {
                model_id: model.id.clone(),
                model_name: model.name.clone(),
                downloaded_bytes: 0,
                total_bytes: model.size_bytes,
                running: true,
                done_ok: None,
                error: None,
                retry_project_id,
            };
        }
        let slot_cb = slot.clone();
        self.rt.spawn(async move {
            let res = models_mgr
                .download(&model, &node_id, |got, total| {
                    if let Ok(mut g) = slot_cb.lock() {
                        g.downloaded_bytes = got;
                        if total > 0 {
                            g.total_bytes = total;
                        }
                    }
                })
                .await;
            if let Ok(mut g) = slot.lock() {
                g.running = false;
                match res {
                    Ok(_) => g.done_ok = Some(true),
                    Err(e) => {
                        g.done_ok = Some(false);
                        g.error = Some(e.to_string());
                    }
                }
            }
        });
    }

    fn poll_bg_jobs(&mut self) {
        let install_done = self.install_job.lock().ok().and_then(|mut g| {
            if !g.running && g.done_ok.is_some() {
                let outcome = g.done_ok.take();
                let cap = g.capability.clone();
                let pid = g.retry_project_id.take();
                Some((outcome, cap, pid))
            } else {
                None
            }
        });
        if let Some((Some(ok), cap, pid)) = install_done {
            if ok {
                if let Some(engine) = match cap.as_str() {
                    "asr" => Some(EngineCapability::Asr),
                    "diarize" => Some(EngineCapability::Diarize),
                    "separate" => Some(EngineCapability::Separate),
                    "llm" => Some(EngineCapability::Llm),
                    "tts" => Some(EngineCapability::Tts),
                    "enhance" => Some(EngineCapability::Enhance),
                    _ => None,
                } {
                    self.rt.block_on(self.handle.sidecars.restart(engine));
                }
                if let Some(project_id) = pid {
                    self.run_cmd("retry_failed_tasks", json!({"project_id": project_id}));
                    self.status_msg = Some((
                        format!("'{cap}' ortamı kuruldu ve duran görevler yeniden başlatıldı."),
                        false,
                    ));
                } else {
                    self.status_msg = Some((format!("'{cap}' Python ortamı kuruldu."), false));
                }
            } else {
                self.status_msg = Some((format!("'{cap}' ortamı kurulurken hata oluştu; günlüğü kontrol edin."), true));
            }
        }

        let dl_done = self.download_job.lock().ok().and_then(|mut g| {
            if !g.running && g.done_ok.is_some() {
                let outcome = g.done_ok.take();
                let name = g.model_name.clone();
                let err = g.error.clone();
                let pid = g.retry_project_id.take();
                Some((outcome, name, err, pid))
            } else {
                None
            }
        });
        if let Some((Some(ok), name, err, pid)) = dl_done {
            if ok {
                self.refresh();
                if let Some(project_id) = pid {
                    self.run_cmd("retry_failed_tasks", json!({"project_id": project_id}));
                    self.status_msg = Some((format!("'{name}' indirildi ve görev yeniden başlatıldı."), false));
                } else {
                    self.status_msg = Some((format!("'{name}' modeli başarıyla indirildi."), false));
                }
            } else {
                self.status_msg = Some((
                    format!("'{name}' indirilemedi: {}", err.unwrap_or_else(|| "bilinmeyen hata".into())),
                    true,
                ));
            }
        }
    }

    fn diagnose_remediations(&self, failed_tasks: &[Value]) -> Vec<RemediationOffer> {
        let mut offers = Vec::new();
        let mut seen = HashSet::new();
        let models = self.state["models"].as_array().cloned().unwrap_or_default();

        for ft in failed_tasks {
            let stage = ft["stage"].as_str().unwrap_or("");
            let err = ft["error"].as_str().unwrap_or("");
            let low = err.to_lowercase();

            let offer = if low.contains("demucs kurulu değil") {
                Some(RemediationOffer {
                    key: "install_separate_demucs".into(),
                    title: "Demucs ses ayrıştırma paketi eksik".into(),
                    description: "Diyalog ve arka plan müziğini ayırmak için Demucs paketi gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/separate içine izole Python ortamı oluşturup 'demucs', 'numpy', 'torch', 'torchaudio' kurmamı ve görevi yeniden denememi onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "separate".into(),
                        packages: vec!["demucs".into(), "numpy".into(), "torch".into(), "torchaudio".into()],
                    },
                })
            } else if low.contains("faster-whisper kurulu değil") {
                Some(RemediationOffer {
                    key: "install_asr_whisper".into(),
                    title: "Whisper (faster-whisper) paketi eksik".into(),
                    description: "Konuşma tanıma (ASR) aşaması için faster-whisper Python paketi gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/asr içine 'faster-whisper' kurup görevi yeniden denememi onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "asr".into(),
                        packages: vec!["faster-whisper".into()],
                    },
                })
            } else if low.contains("pyannote.audio kurulu değil") {
                Some(RemediationOffer {
                    key: "install_diarize_pyannote".into(),
                    title: "pyannote.audio paketi eksik".into(),
                    description: "Konuşmacı ayrıştırma için pyannote.audio ve PyTorch gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/diarize içine 'pyannote.audio' ve 'torch' kurmamı onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "diarize".into(),
                        packages: vec!["pyannote.audio".into(), "torch".into()],
                    },
                })
            } else if low.contains("piper-tts paketi kurulu değil") {
                Some(RemediationOffer {
                    key: "install_tts_piper".into(),
                    title: "Piper TTS paketi eksik".into(),
                    description: "Türkçe Piper ses modellerini çalıştırmak için piper-tts paketi gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/tts içine 'piper-tts' kurup ses sentezlemeyi yeniden denememi onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "tts".into(),
                        packages: vec!["piper-tts".into()],
                    },
                })
            } else if low.contains("coqui tts paketi kurulu değil") {
                Some(RemediationOffer {
                    key: "install_tts_coqui".into(),
                    title: "Coqui TTS (XTTS-v2) paketi eksik".into(),
                    description: "XTTS-v2 ses sentezi için Coqui TTS paketi gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/tts içine 'TTS' kurup görevi yeniden denememi onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "tts".into(),
                        packages: vec!["TTS".into()],
                    },
                })
            } else if low.contains("llama_cpp kurulu değil") {
                Some(RemediationOffer {
                    key: "install_llm_llamacpp".into(),
                    title: "llama-cpp-python paketi eksik".into(),
                    description: "Yerel GGUF çeviri/QC modellerini çalıştırmak için llama-cpp-python gerekiyor.".into(),
                    permission_prompt: ".dubstudio/venvs/llm içine 'llama-cpp-python' kurmamı onaylıyor musunuz?".into(),
                    action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                    action: RemediationAction::InstallPythonRuntime {
                        capability: "llm".into(),
                        packages: vec!["llama-cpp-python".into()],
                    },
                })
            } else if let Some(missing_mod) = extract_missing_python_module(err) {
                let target_cap = match stage {
                    "asr" => Some("asr"),
                    "diarize" => Some("diarize"),
                    "separate" => Some("separate"),
                    "tts" => Some("tts"),
                    "video_gen" | "videogen" => Some("videogen"),
                    "context" | "translate" | "qc" => Some("llm"),
                    _ => None,
                };
                target_cap.map(|cap| {
                    let pkgs = if cap == "videogen" {
                        vec!["diffusers".into(), "transformers".into(), "accelerate".into(), "torch".into()]
                    } else {
                        vec![map_import_to_pip_package(&missing_mod)]
                    };
                    let pkg = pkgs.join(", ");
                    RemediationOffer {
                        key: format!("install_{cap}_{pkg}"),
                        title: format!("Eksik Python paketi: {pkg}"),
                        description: format!("'{stage}' aşaması için '{pkg}' Python bağımlılığı gerekiyor."),
                        permission_prompt: format!(".dubstudio/venvs/{cap} içine '{pkg}' paketini kurup görevi yeniden denememi onaylıyor musunuz?"),
                        action_label: "İzin Ver, Kur ve Yeniden Dene".into(),
                        action: RemediationAction::InstallPythonRuntime {
                            capability: cap.into(),
                            packages: pkgs,
                        },
                    }
                })
            } else if low.contains("indirilmemiş") || low.contains("model dosyası yok") || low.contains("model yüklenemedi") {
                let target_cap = match stage {
                    "asr" => "asr",
                    "diarize" => "diarize",
                    "separate" => "separate",
                    "tts" => "tts",
                    "context" | "translate" | "qc" => "llm",
                    _ => "",
                };
                let found_model = models
                    .iter()
                    .find(|m| {
                        let id = m["id"].as_str().unwrap_or("");
                        err.contains(id)
                            || (m["capability"].as_str() == Some(target_cap)
                                && !m["source_url"].as_str().unwrap_or("").is_empty())
                    })
                    .and_then(|m| m["id"].as_str().map(str::to_string));

                found_model.map(|mid| RemediationOffer {
                    key: format!("download_{mid}"),
                    title: format!("Model dosyası eksik: {mid}"),
                    description: "Seçili model yerel diskte bulunamadı; katalogdan indirilebilir.".into(),
                    permission_prompt: format!("'{mid}' modelini yerel model deposuna indirip görevi yeniden denememi onaylıyor musunuz?"),
                    action_label: "İzin Ver, Modeli İndir ve Yeniden Dene".into(),
                    action: RemediationAction::DownloadCatalogModel { model_id: mid },
                })
            } else {
                None
            };

            if let Some(o) = offer {
                if seen.insert(o.key.clone()) && !self.dismissed_remediations.contains(&o.key) {
                    offers.push(o);
                }
            }
        }
        offers
    }

    fn sync_saved_drafts(&mut self) {
        let Some(entry) = self.active_project().cloned() else { return; };
        let pid = entry["project"]["id"].as_str().unwrap_or("").to_string();
        if self.saved_loaded_pid.as_deref() == Some(&pid) {
            return;
        }
        let proj = &entry["project"];
        self.saved_loaded_pid = Some(pid);
        self.saved_title = proj["title"].as_str().unwrap_or("").to_string();
        self.saved_source_lang = proj["source_lang"].as_str().unwrap_or("auto").to_string();
        self.saved_target_lang = proj["target_lang"].as_str().unwrap_or("tr").to_string();
        self.saved_qc_mode = dub_store::parse_qc(proj["qc_mode"].as_str().unwrap_or("balanced"));
        self.saved_status = dub_store::parse_status(proj["status"].as_str().unwrap_or("draft"));
        self.saved_preset = proj["settings"]["dub_preset"]
            .as_str()
            .unwrap_or("Doğal Stüdyo")
            .to_string();
        self.saved_notes = proj["settings"]["notes"]
            .as_str()
            .unwrap_or("")
            .to_string();
    }

    fn export_project_file(&mut self, entry: &Value, as_srt: bool) {
        let proj = &entry["project"];
        let title = proj["title"].as_str().unwrap_or("proje");
        let safe_name: String = title
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let export_dir = self.handle.data_dir.join("exports");
        if let Err(e) = std::fs::create_dir_all(&export_dir) {
            self.status_msg = Some((format!("Dışa aktarma klasörü oluşturulamadı: {e}"), true));
            return;
        }
        if as_srt {
            let segs = entry["segments"].as_array().cloned().unwrap_or_default();
            let trs = entry["translations"].as_array().cloned().unwrap_or_default();
            let mut out = String::new();
            for (idx, seg) in segs.iter().enumerate() {
                let sid = seg["id"].as_str().unwrap_or("");
                let start = format_srt_ms(seg["start_ms"].as_i64().unwrap_or(0));
                let end = format_srt_ms(seg["end_ms"].as_i64().unwrap_or(0));
                let text = trs
                    .iter()
                    .find(|p| p[0]["id"].as_str() == Some(sid))
                    .and_then(|p| p.get(1))
                    .and_then(|t| t["text"].as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| seg["source_text"].as_str().unwrap_or(""));
                out.push_str(&format!("{}\n{} --> {}\n{}\n\n", idx + 1, start, end, text));
            }
            let path = export_dir.join(format!("{safe_name}.srt"));
            match std::fs::write(&path, out) {
                Ok(_) => self.status_msg = Some((format!("SRT kaydedildi: {}", path.display()), false)),
                Err(e) => self.status_msg = Some((format!("SRT yazılamadı: {e}"), true)),
            }
        } else {
            let path = export_dir.join(format!("{safe_name}.json"));
            match serde_json::to_string_pretty(entry).map(|s| std::fs::write(&path, s)) {
                Ok(Ok(_)) => self.status_msg = Some((format!("Proje JSON kaydedildi: {}", path.display()), false)),
                Ok(Err(e)) => self.status_msg = Some((format!("JSON yazılamadı: {e}"), true)),
                Err(e) => self.status_msg = Some((format!("JSON serileştirilemedi: {e}"), true)),
            }
        }
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui, p: Palette) {
        let nodes = self.state["nodes"].as_array().cloned().unwrap_or_default();
        let online = nodes.iter().filter(|n| n["status"] == "online").count();
        let projects = self.state["projects"].as_array().cloned().unwrap_or_default();
        let active_title = self
            .active_project()
            .and_then(|e| e["project"]["title"].as_str())
            .map(str::to_string);

        ui.horizontal(|ui| {
            let toggle_tip = if self.sidebar_visible {
                "Kenar çubuğunu gizle (Ctrl+B)"
            } else {
                "Kenar çubuğunu göster (Ctrl+B)"
            };
            if theme::icon_button(ui, p, IconKind::SidebarToggle, toggle_tip).clicked() {
                self.sidebar_visible = !self.sidebar_visible;
            }
            ui.label(RichText::new(self.page.title()).size(14.5).strong().color(p.label));

            if let Some(title) = active_title {
                ui.label(RichText::new("·").color(p.label_2));
                egui::ComboBox::from_id_salt("toolbar_project_picker")
                    .selected_text(RichText::new(title).size(12.5).color(p.label))
                    .width((ui.available_width() - 280.0).clamp(110.0, 240.0))
                    .show_ui(ui, |ui| {
                        for entry in &projects {
                            let pid = entry["project"]["id"].as_str().unwrap_or("");
                            let ptitle = entry["project"]["title"].as_str().unwrap_or("Başlıksız");
                            let selected = self.selected_project_id.as_deref() == Some(pid);
                            if ui.selectable_label(selected, ptitle).clicked() {
                                self.selected_project_id = Some(pid.to_string());
                                self.saved_loaded_pid = None;
                            }
                        }
                    });
            }

            let (pill_icon, pill_color) = if online > 0 {
                (IconKind::CheckCircle, p.success)
            } else {
                (IconKind::AlertTriangle, p.warning)
            };
            theme::status_pill(
                ui,
                Some(pill_icon),
                &format!("{online}/{} Düğüm", nodes.len()),
                pill_color,
            );
            if !matches!(self.page, Page::NewMovie)
                && ui.available_width() > 160.0
                && theme::primary_button(ui, p, "Yeni Film").clicked()
            {
                self.set_page(Page::NewMovie);
            }

            // Boş araç çubuğu alanından pencereyi sürükleme ve sağ üstte kapat/küçült simgeleri
            let drag_w = (ui.available_width() - 68.0).max(8.0);
            let (_, drag_resp) = ui.allocate_exact_size(Vec2::new(drag_w, 28.0), egui::Sense::drag());
            if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::window_close_button(ui, p, "Uygulamayı Kapat").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if theme::icon_button(ui, p, IconKind::Minimize, "Küçült").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
        });
    }

    fn ui_dashboard(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Dashboard",
            "Küme kapasitesi, aktif dublaj projeleri ve son sistem olayları",
        );
        let projects = self.state["projects"].as_array().cloned().unwrap_or_default();
        let nodes = self.state["nodes"].as_array().cloned().unwrap_or_default();
        let online = nodes.iter().filter(|n| n["status"] == "online").count();
        let models = self.state["models"].as_array().map(|v| v.len()).unwrap_or(0);
        let tele = self.state["telemetry"].as_array().cloned().unwrap_or_default();
        let total_vram_gb: f64 = tele
            .iter()
            .map(|t| t["vram_total_mb"].as_i64().unwrap_or(0) as f64 / 1024.0)
            .sum();

        theme::metric_grid(
            ui,
            p,
            &[
                (
                    IconKind::Server,
                    "Aktif Bilgisayar",
                    format!("{online}/{}", nodes.len()),
                    if total_vram_gb > 0.1 {
                        format!("Toplam {total_vram_gb:.1} GB VRAM")
                    } else {
                        "CPU / Yerel küme".into()
                    },
                ),
                (
                    IconKind::Film,
                    "Film Projeleri",
                    projects.len().to_string(),
                    "Yerel SQLite deposu".into(),
                ),
                (
                    IconKind::Cpu,
                    "Model Kataloğu",
                    models.to_string(),
                    "Doğrulanmış adaptörler".into(),
                ),
                (
                    IconKind::Pulse,
                    "Küme Epoch",
                    self.state["epoch"].as_i64().unwrap_or(1).to_string(),
                    format!("LSN #{}", self.state["lsn"].as_i64().unwrap_or(0)),
                ),
            ],
        );

        ui.add_space(SPACE_XL);

        if let Some(entry) = self.active_project().cloned() {
            let proj = &entry["project"];
            let prog = &entry["progress"];
            let title = proj["title"].as_str().unwrap_or("Başlıksız");
            let status = proj["status"].as_str().unwrap_or("draft");
            let (st_label, st_icon, st_color) = project_status_meta(p, status);
            let total_ms = prog["total_ms"].as_i64().unwrap_or(0);
            let proc_ms = prog["processed_ms"].as_i64().unwrap_or(0);

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Aktif Proje").size(12.0).strong().color(p.label_2));
                    theme::status_pill(ui, Some(st_icon), st_label, st_color);
                });
                ui.add_space(SPACE_XS);
                ui.add(egui::Label::new(RichText::new(title).size(18.0).strong().color(p.label)).wrap());
                ui.label(
                    RichText::new(format!(
                        "{} → {}   ·   QC: {}",
                        proj["source_lang"].as_str().unwrap_or("auto"),
                        proj["target_lang"].as_str().unwrap_or("tr"),
                        qc_mode_label(proj["qc_mode"].as_str().unwrap_or("balanced"))
                    ))
                    .size(12.5)
                    .color(p.label_2),
                );
                ui.add_space(SPACE_MD);
                let progress_rows = prog["stages"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                if let Some(row) = current_stage_row(progress_rows) {
                    let st_name = row["stage"]
                        .as_str()
                        .and_then(Stage::parse)
                        .map(stage_label)
                        .unwrap_or("Aktif Aşama");
                    let (d_val, t_val, txt, note) = stage_bar_metrics(Some(row));
                    theme::real_progress_bar_with_text(ui, p, d_val, t_val, st_name, Some(txt));
                    if let Some(n) = note {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(n).size(11.5).color(p.label_2)).wrap());
                    }
                } else {
                    theme::real_progress_bar(
                        ui,
                        p,
                        proc_ms / 1000,
                        total_ms / 1000,
                        "İşlenen film süresi (sn)",
                    );
                }
                ui.add_space(SPACE_MD);
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, p, "İşlem Takibini Aç").clicked() {
                        self.set_page(Page::Progress);
                    }
                    if theme::secondary_button(ui, p, "Kayıtlı İşlemler").clicked() {
                        self.set_page(Page::SavedWork);
                    }
                    if theme::secondary_button(ui, p, "Çeviri Düzenleyicisi").clicked() {
                        self.set_page(Page::Translations);
                    }
                    if theme::secondary_button(ui, p, "Karakterler").clicked() {
                        self.set_page(Page::Characters);
                    }
                });
            });
        } else if theme::empty_state(
            ui,
            p,
            IconKind::Film,
            "Henüz dublaj projesi yok",
            "Türkçe dublaj oluşturmak için yerel diskteki bir MKV veya MP4 film dosyasını ekleyin.",
            Some("Yeni Film Yükle"),
        ) {
            self.set_page(Page::NewMovie);
        }

        ui.add_space(SPACE_XL);

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Son Küme Olayları").size(15.0).strong().color(p.label));
                if theme::secondary_button(ui, p, "Sistem İzleme").clicked() {
                    self.set_page(Page::Monitoring);
                }
            });
            ui.add_space(SPACE_SM);
            let events = self.state["events"].as_array().cloned().unwrap_or_default();
            if events.is_empty() {
                ui.label(
                    RichText::new("Henüz kayıtlı olay yok; bir proje başlattığınızda akış burada görünür.")
                        .size(13.0)
                        .color(p.label_2),
                );
            } else {
                for (idx, ev) in events.iter().rev().take(8).enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        let ev_type = ev["type"].as_str().unwrap_or("event");
                        theme::status_pill(ui, Some(IconKind::Activity), event_label(ev_type), p.accent_text);
                        ui.label(
                            RichText::new(format!("LSN #{}", ev["lsn"].as_i64().unwrap_or(0)))
                                .size(12.0)
                                .monospace()
                                .color(p.label_2),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let origin = ev["origin"].as_str().unwrap_or("");
                            let short_origin = if origin.len() > 12 { &origin[..12] } else { origin };
                            ui.label(RichText::new(short_origin).size(11.5).monospace().color(p.label_2));
                        });
                    });
                }
            }
        });
    }

    fn ui_projects(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(ui, p, "Film Projeleri", "Yerel olarak saklanan dublaj projelerini yönetin");
        ui.horizontal_wrapped(|ui| {
            theme::card_frame(p)
                .inner_margin(Margin::symmetric(10, 4))
                .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        theme::icon(ui, IconKind::Search, 14.0, p.label_2);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.project_search)
                                .hint_text("Proje ara...")
                                .frame(Frame::NONE)
                                .desired_width(220.0),
                        );
                    });
                });
            theme::segmented_control(
                ui,
                p,
                &mut self.project_filter,
                &[
                    (ProjectFilter::All, "Tümü"),
                    (ProjectFilter::Processing, "İşleniyor"),
                    (ProjectFilter::Review, "Onay Bekleyen"),
                    (ProjectFilter::Completed, "Tamamlanan"),
                ],
            );
        });
        ui.add_space(SPACE_MD);

        let projects = self.state["projects"].as_array().cloned().unwrap_or_default();
        let needle = self.project_search.to_lowercase();
        let filtered: Vec<Value> = projects
            .into_iter()
            .filter(|entry| {
                let proj = &entry["project"];
                let title = proj["title"].as_str().unwrap_or("Başlıksız");
                if !needle.is_empty() && !title.to_lowercase().contains(&needle) {
                    return false;
                }
                let status = proj["status"].as_str().unwrap_or("draft");
                match self.project_filter {
                    ProjectFilter::All => true,
                    ProjectFilter::Processing => status == "processing",
                    ProjectFilter::Review => status == "awaiting_review",
                    ProjectFilter::Completed => status == "completed",
                }
            })
            .collect();

        if filtered.is_empty() {
            if theme::empty_state(
                ui,
                p,
                IconKind::Film,
                "Eşleşen film projesi bulunamadı",
                "Filtreyi temizleyebilir veya yeni bir film dosyası yükleyebilirsiniz.",
                Some("Yeni Film Yükle"),
            ) {
                self.set_page(Page::NewMovie);
            }
            return;
        }

        let mut to_delete = None;
        for entry in filtered {
            let proj = &entry["project"];
            let title = proj["title"].as_str().unwrap_or("Başlıksız");
            let pid = proj["id"].as_str().unwrap_or("").to_string();
            let status = proj["status"].as_str().unwrap_or("draft");
            let (st_label, st_icon, st_color) = project_status_meta(p, status);
            let qc_mode = proj["qc_mode"].as_str().unwrap_or("balanced");
            let lang = format!(
                "{} → {}",
                proj["source_lang"].as_str().unwrap_or("auto"),
                proj["target_lang"].as_str().unwrap_or("tr")
            );
            let prog = &entry["progress"];
            let total_ms = prog["total_ms"].as_i64().unwrap_or(0);
            let proc_ms = prog["processed_ms"].as_i64().unwrap_or(0);

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(title).size(16.0).strong().color(p.label));
                    theme::status_pill(ui, Some(st_icon), st_label, st_color);
                    theme::badge(ui, qc_mode_label(qc_mode), p.label_2);
                });
                ui.add_space(SPACE_XS);
                ui.label(
                    RichText::new(format!("Dil: {lang}   ·   Süre: {}", format_duration_ms(total_ms)))
                        .size(12.0)
                        .color(p.label_2),
                );
                ui.add_space(SPACE_SM);
                theme::real_progress_bar(ui, p, proc_ms / 1000, total_ms / 1000, "İşlenen süre (sn)");
                ui.add_space(SPACE_SM);
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, p, "İşlem Takibi").clicked() {
                        self.selected_project_id = Some(pid.clone());
                        self.saved_loaded_pid = None;
                        self.set_page(Page::Progress);
                    }
                    if theme::secondary_button(ui, p, "Kaydet / Düzenle").clicked() {
                        self.selected_project_id = Some(pid.clone());
                        self.saved_loaded_pid = None;
                        self.set_page(Page::SavedWork);
                    }
                    if theme::secondary_button(ui, p, "Çeviriler").clicked() {
                        self.selected_project_id = Some(pid.clone());
                        self.saved_loaded_pid = None;
                        self.set_page(Page::Translations);
                    }
                    if self.confirm_delete_project.as_deref() == Some(&pid) {
                        if theme::destructive_button(ui, p, "Silmeyi Onayla").clicked() {
                            to_delete = Some(pid.clone());
                        }
                        if theme::secondary_button(ui, p, "Vazgeç").clicked() {
                            self.confirm_delete_project = None;
                        }
                    } else if theme::secondary_icon_button(ui, p, IconKind::Trash, "Sil").clicked() {
                        self.confirm_delete_project = Some(pid.clone());
                    }
                });
            });
            ui.add_space(SPACE_SM);
        }

        if let Some(pid) = to_delete {
            self.confirm_delete_project = None;
            self.run_cmd("delete_project", json!({"project_id": pid}));
            if self.selected_project_id.as_deref() == Some(&pid) {
                self.selected_project_id = None;
            }
        }
    }

    fn ui_new_movie(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Yeni Film Yükle",
            "Film dosyasını sürükleyip bırakın, seçin veya yerel yolunu girin",
        );

        let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
        if let Some(file) = dropped.first() {
            let path = file.path();
            self.new_media_path = path.to_string_lossy().to_string();
            if self.new_title.is_empty() {
                self.new_title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
        }

        let compact = ui.available_width() < 560.0;

        // Pencere genişliğine uyumlu sürükle-bırak alanı
        Frame::NONE
            .fill(p.bg_well)
            .stroke(Stroke::new(1.5, p.accent))
            .corner_radius(CornerRadius::same(RADIUS_CARD))
            .inner_margin(Margin::same(SPACE_LG as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if compact {
                    ui.horizontal(|ui| {
                        theme::icon(ui, IconKind::Film, 24.0, p.accent_text);
                        ui.add(
                            egui::Label::new(
                                RichText::new("MKV veya MP4 dosyasını pencereye sürükleyin")
                                    .size(14.0)
                                    .strong()
                                    .color(p.label),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(SPACE_XS);
                    ui.add(
                        egui::Label::new(
                            RichText::new("Tüm medya analizi ve dublaj işlemleri tamamen yerel olarak yürütülür.")
                                .size(12.0)
                                .color(p.label_2),
                        )
                        .wrap(),
                    );
                    ui.add_space(SPACE_SM);
                    if theme::secondary_button(ui, p, "Dosya Seç...").clicked() {
                        self.spawn_native_file_picker();
                    }
                } else {
                    ui.horizontal(|ui| {
                        theme::icon(ui, IconKind::Film, 28.0, p.accent_text);
                        ui.add_space(SPACE_SM);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("MKV veya MP4 dosyasını bu pencereye sürükleyin")
                                        .size(14.0)
                                        .strong()
                                        .color(p.label),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Tüm medya analizi ve dublaj işlemleri tamamen yerel olarak yürütülür.")
                                        .size(12.0)
                                        .color(p.label_2),
                                )
                                .wrap(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::secondary_button(ui, p, "Dosya Seç...").clicked() {
                                self.spawn_native_file_picker();
                            }
                        });
                    });
                }
            });

        ui.add_space(SPACE_MD);

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let qc_hint = match self.new_qc_mode {
                QcMode::Strict => "Şüpheli bulunan tüm çeviriler seslendirilmeden önce onayınızı bekler.",
                QcMode::Balanced => "Yüksek güvenli çeviriler geçer; şüpheli replikler incelemeye ayrılır.",
                QcMode::Auto => "İkinci AI modeli hatalı çevirileri düzeltmeyi dener, çözemezse durur.",
            };

            if compact {
                ui.label(RichText::new("Film başlığı").strong().color(p.label));
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_title)
                        .hint_text("Örn. Belgesel / Kısa Film")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(SPACE_SM);

                ui.label(RichText::new("Medya dosyası yolu").strong().color(p.label));
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_media_path)
                        .hint_text("/home/.../film.mkv")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(SPACE_SM);

                ui.label(RichText::new("Kaynak / Hedef dil").strong().color(p.label));
                ui.horizontal_wrapped(|ui| {
                    language_combo(ui, "new_source_language_compact", &mut self.new_source_lang, 150.0, true);
                    ui.label(RichText::new("→").color(p.label_2));
                    language_combo(ui, "new_target_language_compact", &mut self.new_target_lang, 150.0, false);
                });
                ui.add_space(SPACE_SM);

                ui.label(RichText::new("Kalite kontrol modu").strong().color(p.label));
                theme::segmented_control(
                    ui,
                    p,
                    &mut self.new_qc_mode,
                    &[
                        (QcMode::Strict, "Katı Denetim"),
                        (QcMode::Balanced, "Dengeli"),
                        (QcMode::Auto, "Otomatik"),
                    ],
                );
                ui.add(egui::Label::new(RichText::new(qc_hint).size(12.0).color(p.label_2)).wrap());
            } else {
                let field_w = (ui.available_width() - 210.0).clamp(180.0, 540.0);
                egui::Grid::new("new_movie_form")
                    .num_columns(2)
                    .spacing([18.0, 14.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Film başlığı").strong().color(p.label));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_title)
                                .hint_text("Örn. Belgesel / Kısa Film")
                                .desired_width(field_w),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Medya dosyası yolu").strong().color(p.label));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_media_path)
                                .hint_text("/home/.../film.mkv")
                                .desired_width(field_w),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Kaynak / Hedef dil").strong().color(p.label));
                        ui.horizontal(|ui| {
                            language_combo(ui, "new_source_language", &mut self.new_source_lang, 170.0, true);
                            ui.label(RichText::new("→").color(p.label_2));
                            language_combo(ui, "new_target_language", &mut self.new_target_lang, 170.0, false);
                        });
                        ui.end_row();

                        ui.label(RichText::new("Kalite kontrol modu").strong().color(p.label));
                        ui.vertical(|ui| {
                            theme::segmented_control(
                                ui,
                                p,
                                &mut self.new_qc_mode,
                                &[
                                    (QcMode::Strict, "Katı Denetim"),
                                    (QcMode::Balanced, "Dengeli"),
                                    (QcMode::Auto, "Otomatik"),
                                ],
                            );
                            ui.add_space(SPACE_XS);
                            ui.add(egui::Label::new(RichText::new(qc_hint).size(12.0).color(p.label_2)).wrap());
                        });
                        ui.end_row();

                        ui.label(RichText::new("Konuşmacı sayısı").strong().color(p.label));
                        ui.vertical(|ui| {
                            ui.add(egui::DragValue::new(&mut self.new_speaker_count).range(0..=20).speed(1));
                            ui.add(
                                egui::Label::new(RichText::new("0 = otomatik algıla. Konuşmacı sayısını biliyorsanız sabitleyin; ayrıştırma tüm filmde tek seferde çalışır.")
                                    .size(12.0).color(p.label_2)).wrap(),
                            );
                        });
                        ui.end_row();
                    });
            }

            ui.add_space(SPACE_LG);
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, p, "Projeyi Oluştur ve Başlat").clicked() {
                    let title = if self.new_title.trim().is_empty() {
                        "Yeni Film"
                    } else {
                        self.new_title.trim()
                    }
                    .to_string();
                    match self.handle.coord.create_project(
                        &title,
                        &self.new_source_lang,
                        &self.new_target_lang,
                        self.new_qc_mode.clone(),
                    ) {
                        Ok(mut project) => {
                            if self.new_speaker_count > 0 {
                                if !project.settings.is_object() { project.settings = json!({}); }
                                project.settings.as_object_mut().unwrap()
                                    .insert("speaker_count".into(), json!(self.new_speaker_count));
                                if let Err(e) = self.handle.coord.db.update_project(&project) {
                                    self.status_msg = Some((format!("Konuşmacı sayısı kaydedilemedi: {e}"), true));
                                }
                            }
                            let media = self.new_media_path.trim().to_string();
                            if !media.is_empty() {
                                let path = PathBuf::from(&media);
                                match self.rt.block_on(self.handle.coord.ingest_media(project.id, &path)) {
                                    Ok(_) => {
                                        self.status_msg = Some(("Proje oluşturuldu ve medya hattı başlatıldı.".into(), false));
                                    }
                                    Err(e) => {
                                        self.status_msg = Some((format!("Proje oluştu ancak medya okunamadı: {e}"), true));
                                    }
                                }
                            } else {
                                self.status_msg = Some(("Taslak proje oluşturuldu.".into(), false));
                            }
                            self.selected_project_id = Some(project.id.to_string());
                            self.saved_loaded_pid = None;
                            self.new_title.clear();
                            self.new_media_path.clear();
                            self.refresh();
                            self.set_page(Page::Progress);
                        }
                        Err(e) => {
                            self.status_msg = Some((format!("Proje oluşturulamadı: {e}"), true));
                        }
                    }
                }
                if theme::secondary_button(ui, p, "Formu Temizle").clicked() {
                    self.new_title.clear();
                    self.new_media_path.clear();
                }
            });
        });
    }

    fn ui_progress(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "İşlem Takibi",
            "11 aşamalı gerçek ilerleme (yalnızca tamamlanan birimlerden hesaplanır)",
        );
        let Some(entry) = self.active_project().cloned() else {
            if theme::empty_state(
                ui,
                p,
                IconKind::Activity,
                "Takip edilecek proje seçili değil",
                "Üst çubuktan bir proje seçin veya yeni bir film yükleyin.",
                Some("Yeni Film Yükle"),
            ) {
                self.set_page(Page::NewMovie);
            }
            return;
        };
        let prog = &entry["progress"];
        let total_ms = prog["total_ms"].as_i64().unwrap_or(0);
        let processed_ms = prog["processed_ms"].as_i64().unwrap_or(0);
        let mixed_ms = prog["mixed_ms"].as_i64().unwrap_or(0);
        let eta_text = prog["eta_ms"]
            .as_i64()
            .filter(|v| *v > 0)
            .map(|ms| format!("Tahmini kalan: ~{}", format_duration_ms(ms)))
            .unwrap_or_else(|| "Tahmini kalan: —".into());

        theme::metric_grid(
            ui,
            p,
            &[
                (
                    IconKind::Film,
                    "Film Süresi",
                    format_duration_ms(total_ms),
                    format!("İşlenen: {}", format_duration_ms(processed_ms)),
                ),
                (
                    IconKind::Languages,
                    "Konuşma / Çeviri",
                    format!(
                        "{} / {}",
                        prog["recognized_segments"].as_i64().unwrap_or(0),
                        prog["translated_segments"].as_i64().unwrap_or(0)
                    ),
                    "Tespit edilen / Çevrilen".into(),
                ),
                (
                    IconKind::CheckCircle,
                    "QC / TTS",
                    format!(
                        "{} / {}",
                        prog["qc_passed_segments"].as_i64().unwrap_or(0),
                        prog["tts_segments"].as_i64().unwrap_or(0)
                    ),
                    "Denetim geçen / Sentezlenen".into(),
                ),
                (
                    IconKind::Pulse,
                    "Birleştirilen Süre",
                    format_duration_ms(mixed_ms),
                    eta_text,
                ),
            ],
        );
        ui.add_space(SPACE_MD);

        let pid = entry["project"]["id"].as_str().unwrap_or("").to_string();
        let tasks = entry["tasks"].as_array().cloned().unwrap_or_default();
        let failed_tasks: Vec<Value> = tasks
            .iter()
            .filter(|t| t["state"].as_str() == Some("failed"))
            .cloned()
            .collect();

        // Canlı kurulum / indirme ilerlemesi varsa göster
        self.ui_active_bg_job_card(ui, p);

        if !failed_tasks.is_empty() {
            let offers = self.diagnose_remediations(&failed_tasks);
            for offer in offers {
                Frame::NONE
                    .fill(p.bg_cell)
                    .stroke(Stroke::new(1.5, p.warning))
                    .corner_radius(CornerRadius::same(RADIUS_CARD))
                    .inner_margin(Margin::same(SPACE_LG as i8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            theme::icon(ui, IconKind::Download, 17.0, p.warning);
                            ui.label(
                                RichText::new(format!("Otomatik Düzeltme İzni: {}", offer.title))
                                    .size(14.5)
                                    .strong()
                                    .color(p.label),
                            );
                        });
                        ui.add_space(SPACE_XS);
                        ui.add(egui::Label::new(RichText::new(&offer.description).size(12.5).color(p.label_2)).wrap());
                        ui.add_space(SPACE_XS);
                        ui.add(egui::Label::new(RichText::new(&offer.permission_prompt).size(13.0).strong().color(p.label)).wrap());
                        ui.add_space(SPACE_SM);
                        ui.horizontal_wrapped(|ui| {
                            let busy = self.install_job.lock().map(|g| g.running).unwrap_or(false)
                                || self.download_job.lock().map(|g| g.running).unwrap_or(false);
                            if !busy && theme::primary_button(ui, p, &offer.action_label).clicked() {
                                match &offer.action {
                                    RemediationAction::InstallPythonRuntime { capability, packages } => {
                                        self.start_runtime_install(capability, packages.clone(), Some(pid.clone()));
                                    }
                                    RemediationAction::DownloadCatalogModel { model_id } => {
                                        self.start_model_download(model_id, Some(pid.clone()));
                                    }
                                }
                            }
                            if theme::secondary_button(ui, p, "Şimdilik Kurma").clicked() {
                                self.dismissed_remediations.insert(offer.key.clone());
                            }
                        });
                    });
                ui.add_space(SPACE_SM);
            }

            Frame::NONE
                .fill(p.bg_cell)
                .stroke(Stroke::new(1.0, p.danger))
                .corner_radius(CornerRadius::same(RADIUS_CARD))
                .inner_margin(Margin::same(SPACE_LG as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        theme::icon(ui, IconKind::AlertTriangle, 18.0, p.danger);
                        ui.label(
                            RichText::new(format!("{} görev hata nedeniyle durdu", failed_tasks.len()))
                                .size(14.5)
                                .strong()
                                .color(p.danger),
                        );
                    });
                    ui.add_space(SPACE_XS);
                    for ft in failed_tasks.iter().take(4) {
                        let st = ft["stage"].as_str().unwrap_or("");
                        let err = ft["error"].as_str().unwrap_or("Bilinmeyen hata");
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("• {st}: {err}"))
                                    .size(12.5)
                                    .color(p.label_2),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(SPACE_SM);
                    ui.horizontal_wrapped(|ui| {
                        if theme::primary_button(ui, p, "Başarısız Görevleri Yeniden Dene").clicked() {
                            self.run_cmd("retry_failed_tasks", json!({"project_id": pid}));
                        }
                        if !self.dismissed_remediations.is_empty()
                            && theme::secondary_button(ui, p, "Kurulum Önerilerini Göster").clicked()
                        {
                            self.dismissed_remediations.clear();
                        }
                    });
                });
            ui.add_space(SPACE_MD);
        }

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Aşama İlerlemesi").size(15.0).strong().color(p.label));
            ui.add_space(SPACE_SM);
            let stages = prog["stages"].as_array().cloned().unwrap_or_default();
            for (idx, st) in Stage::all().iter().enumerate() {
                if idx > 0 {
                    ui.add_space(SPACE_XS);
                    ui.separator();
                    ui.add_space(SPACE_XS);
                }
                let row = stages.iter().find(|r| r["stage"].as_str() == Some(st.as_str()));
                let done = row.and_then(|r| r["done_units"].as_i64()).unwrap_or(0);
                let total = row.and_then(|r| r["total_units"].as_i64()).unwrap_or(0);
                let active = row.and_then(|r| r["active_units"].as_i64()).unwrap_or(0);
                let failed = row.and_then(|r| r["failed_units"].as_i64()).unwrap_or(0);
                let skipped = row.and_then(|r| r["skipped"].as_bool()).unwrap_or(false);
                let blocked_by_previous = Stage::all().iter().take(idx).rev().find_map(|previous| {
                    let previous_row = stages.iter().find(|r| r["stage"].as_str() == Some(previous.as_str()))?;
                    let previous_total = previous_row["total_units"].as_i64().unwrap_or(0);
                    if previous_total == 0 || previous_row["skipped"].as_bool() == Some(true) {
                        return None;
                    }
                    let previous_done = previous_row["done_units"].as_i64().unwrap_or(0);
                    let previous_failed = previous_row["failed_units"].as_i64().unwrap_or(0);
                    Some(previous_failed > 0 || previous_done < previous_total)
                }).unwrap_or(false);

                if !skipped && failed == 0 && total > 0 && done >= total {
                    ui.label(RichText::new(stage_label(*st)).size(12.5).strong().color(p.label_2));
                    continue;
                }

                let (st_text, st_icon, st_color) = if skipped {
                    ("Atlandı", IconKind::Play, p.label_2)
                } else if failed > 0 {
                    ("Hata", IconKind::XCircle, p.danger)
                } else if total > 0 && done >= total {
                    ("Tamamlandı", IconKind::CheckCircle, p.success)
                } else if active > 0 && !blocked_by_previous {
                    ("Çalışıyor", IconKind::Sparkles, p.accent_text)
                } else {
                    ("Bekliyor", IconKind::Activity, p.label_2)
                };

                ui.horizontal_wrapped(|ui| {
                    theme::status_pill(ui, Some(st_icon), st_text, st_color);
                    ui.label(RichText::new(stage_label(*st)).size(13.0).strong().color(p.label));
                });
                ui.add_space(2.0);
                let (d_val, t_val, count_txt, note) = if skipped {
                    (0, 0, "Atlandı".to_string(), None)
                } else {
                    stage_bar_metrics(row)
                };
                theme::real_progress_bar_with_text(ui, p, d_val, t_val, "İlerleme", Some(count_txt));
                if blocked_by_previous {
                    if let Some(previous) = Stage::all().iter().take(idx).rev().find(|previous| {
                        stages.iter().find(|r| r["stage"].as_str() == Some(previous.as_str()))
                            .is_some_and(|r| {
                                let total = r["total_units"].as_i64().unwrap_or(0);
                                total > 0 && r["done_units"].as_i64().unwrap_or(0) < total
                            })
                    }) {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(
                            RichText::new(format!("{} tamamlanınca bu aşamaya geçilecek.", stage_label(*previous)))
                                .size(11.5)
                                .color(p.label_2),
                        ).wrap());
                    }
                } else if let Some(n) = note {
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(n).size(11.5).color(p.label_2)).wrap());
                }
                if failed > 0 {
                    if let Some(err) = failed_tasks
                        .iter()
                        .find(|t| t["stage"].as_str() == Some(st.as_str()))
                        .and_then(|t| t["error"].as_str())
                    {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(err).size(12.0).color(p.danger)).wrap());
                    }
                }
            }
        });
    }

    fn ui_active_bg_job_card(&self, ui: &mut egui::Ui, p: Palette) {
        if let Ok(g) = self.install_job.lock() {
            if g.running || (!g.logs.is_empty() && g.done_ok.is_some()) {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        theme::status_pill(
                            ui,
                            Some(if g.running { IconKind::Sparkles } else { IconKind::CheckCircle }),
                            if g.running { "Kuruluyor" } else { "Kurulum Günlüğü" },
                            if g.running { p.accent_text } else { p.success },
                        );
                        ui.label(RichText::new(&g.title).size(13.5).strong().color(p.label));
                    });
                    ui.add_space(SPACE_XS);
                    theme::well_frame(p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for line in g.logs.iter().rev().take(6).rev() {
                            ui.add(egui::Label::new(RichText::new(line).size(11.5).monospace().color(p.label_2)).wrap());
                        }
                    });
                });
                ui.add_space(SPACE_MD);
            }
        }
        if let Ok(g) = self.download_job.lock() {
            if g.running {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        theme::status_pill(ui, Some(IconKind::Download), "İndiriliyor", p.accent_text);
                        ui.label(RichText::new(&g.model_name).size(13.5).strong().color(p.label));
                        theme::badge(ui, &g.model_id, p.label_2);
                    });
                    ui.add_space(SPACE_XS);
                    let got_mb = (g.downloaded_bytes / (1024 * 1024)) as i64;
                    let tot_mb = (g.total_bytes / (1024 * 1024)) as i64;
                    theme::real_progress_bar(ui, p, got_mb, tot_mb, "İndirilen (MB)");
                });
                ui.add_space(SPACE_MD);
            }
        }
    }

    fn ui_saved_work(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Kayıtlı İşlemler",
            "Eski projelerinizi ve işlem kayıtlarını düzenleyin, anlık yedek alın veya aşamaları yeniden çalıştırın",
        );

        let projects = self.state["projects"].as_array().cloned().unwrap_or_default();
        if projects.is_empty() {
            if theme::empty_state(
                ui,
                p,
                IconKind::Bookmark,
                "Kayıtlı işlem bulunamadı",
                "Bir film projesi oluşturduğunuzda burada düzenleyebilir ve kayıt noktaları alabilirsiniz.",
                Some("Yeni Film Yükle"),
            ) {
                self.set_page(Page::NewMovie);
            }
            return;
        }

        // Kayıtlı projeler seçici
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Kayıtlı Projeler").size(13.5).strong().color(p.label));
            ui.add_space(SPACE_XS);
            ui.horizontal_wrapped(|ui| {
                for entry in &projects {
                    let pid = entry["project"]["id"].as_str().unwrap_or("");
                    let title = entry["project"]["title"].as_str().unwrap_or("Başlıksız");
                    let selected = self.selected_project_id.as_deref() == Some(pid);
                    let resp = if selected {
                        theme::primary_button(ui, p, title)
                    } else {
                        theme::secondary_button(ui, p, title)
                    };
                    if resp.clicked() {
                        self.selected_project_id = Some(pid.to_string());
                        self.saved_loaded_pid = None;
                    }
                }
            });
        });
        ui.add_space(SPACE_MD);

        self.sync_saved_drafts();
        let Some(entry) = self.active_project().cloned() else { return; };
        let pid = entry["project"]["id"].as_str().unwrap_or("").to_string();

        // Proje Bilgileri ve Stüdyo Ayarları Düzenleyicisi
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Proje Bilgileri ve Ayarlar").size(15.0).strong().color(p.label));
            ui.add_space(SPACE_SM);

            ui.label(RichText::new("Proje başlığı").size(12.5).strong().color(p.label_2));
            ui.add(egui::TextEdit::singleline(&mut self.saved_title).desired_width(f32::INFINITY));
            ui.add_space(SPACE_SM);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Kaynak / Hedef dil:").size(12.5).strong().color(p.label_2));
                language_combo(ui, "saved_source_language", &mut self.saved_source_lang, 140.0, true);
                ui.label(RichText::new("→").color(p.label_2));
                language_combo(ui, "saved_target_language", &mut self.saved_target_lang, 140.0, false);

                ui.add_space(SPACE_MD);
                ui.label(RichText::new("Dublaj üslubu:").size(12.5).strong().color(p.label_2));
                egui::ComboBox::from_id_salt("saved_dub_preset")
                    .selected_text(&self.saved_preset)
                    .show_ui(ui, |ui| {
                        for preset in ["Doğal Stüdyo", "Belgesel Anlatımı", "Dramatik Sinema", "Hızlı Özet"] {
                            ui.selectable_value(&mut self.saved_preset, preset.to_string(), preset);
                        }
                    });
            });
            ui.add_space(SPACE_SM);

            ui.label(RichText::new("Kalite Kontrol Modu").size(12.5).strong().color(p.label_2));
            theme::segmented_control(
                ui,
                p,
                &mut self.saved_qc_mode,
                &[
                    (QcMode::Strict, "Katı"),
                    (QcMode::Balanced, "Dengeli"),
                    (QcMode::Auto, "Otomatik"),
                ],
            );
            ui.add_space(SPACE_SM);

            ui.label(RichText::new("Proje Durumu").size(12.5).strong().color(p.label_2));
            theme::segmented_control(
                ui,
                p,
                &mut self.saved_status,
                &[
                    (ProjectStatus::Draft, "Taslak"),
                    (ProjectStatus::Processing, "İşleniyor"),
                    (ProjectStatus::AwaitingReview, "Onay Bekliyor"),
                    (ProjectStatus::Completed, "Tamamlandı"),
                    (ProjectStatus::Archived, "Arşiv"),
                ],
            );
            ui.add_space(SPACE_SM);

            ui.label(RichText::new("Stüdyo Notları / Özel Yönergeler").size(12.5).strong().color(p.label_2));
            ui.add(
                egui::TextEdit::multiline(&mut self.saved_notes)
                    .hint_text("Örn. Karakter tonu, terim tercihleri, ses miks notları...")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(SPACE_MD);

            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, p, "Değişiklikleri Kaydet").clicked() {
                    let qc_s = match self.saved_qc_mode {
                        QcMode::Strict => "strict",
                        QcMode::Balanced => "balanced",
                        QcMode::Auto => "auto",
                    };
                    let st_s = match self.saved_status {
                        ProjectStatus::Draft => "draft",
                        ProjectStatus::Processing => "processing",
                        ProjectStatus::AwaitingReview => "awaiting_review",
                        ProjectStatus::Completed => "completed",
                        ProjectStatus::Failed => "failed",
                        ProjectStatus::Archived => "archived",
                    };
                    self.run_cmd(
                        "update_project",
                        json!({
                            "project_id": pid,
                            "title": self.saved_title.trim(),
                            "source_lang": self.saved_source_lang.trim(),
                            "target_lang": self.saved_target_lang.trim(),
                            "qc_mode": qc_s,
                            "status": st_s,
                            "dub_preset": self.saved_preset,
                            "notes": self.saved_notes,
                        }),
                    );
                }
                if theme::secondary_button(ui, p, "Çevirileri Düzenle").clicked() {
                    self.set_page(Page::Translations);
                }
                if theme::secondary_button(ui, p, "Karakterleri Düzenle").clicked() {
                    self.set_page(Page::Characters);
                }
                if theme::secondary_button(ui, p, "SRT Dışa Aktar").clicked() {
                    self.export_project_file(&entry, true);
                }
                if theme::secondary_button(ui, p, "JSON Yedeği Al").clicked() {
                    self.export_project_file(&entry, false);
                }
            });
        });

        ui.add_space(SPACE_MD);

        // Kayıt Noktaları (Snapshots)
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Kayıt Noktaları (Sürüm Anlık Görüntüleri)").size(15.0).strong().color(p.label));
            ui.add_space(SPACE_XS);
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.saved_snapshot_label)
                        .hint_text("Örn. Çeviri revizyonu v1")
                        .desired_width(240.0),
                );
                if theme::primary_button(ui, p, "Anlık Kayıt Oluştur").clicked() {
                    let lbl = self.saved_snapshot_label.trim().to_string();
                    self.saved_snapshot_label.clear();
                    self.run_cmd(
                        "save_project_snapshot",
                        json!({"project_id": pid, "label": lbl}),
                    );
                }
            });
            ui.add_space(SPACE_SM);

            let snapshots = entry["project"]["settings"]["saved_snapshots"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if snapshots.is_empty() {
                ui.label(
                    RichText::new("Henüz kayıt noktası oluşturulmadı. İstediğiniz anda yukarıdan anlık kayıt alabilirsiniz.")
                        .size(12.5)
                        .color(p.label_2),
                );
            } else {
                let mut restore_id = None;
                let mut delete_snap_id = None;
                for snap in snapshots.iter().rev() {
                    let sid = snap["id"].as_str().unwrap_or("").to_string();
                    let label = snap["label"].as_str().unwrap_or("Kayıt");
                    let s_title = snap["title"].as_str().unwrap_or("");
                    let rec = snap["recognized_segments"].as_i64().unwrap_or(0);
                    let trc = snap["translated_segments"].as_i64().unwrap_or(0);
                    let ttsc = snap["tts_segments"].as_i64().unwrap_or(0);

                    theme::well_frame(p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(label).size(13.5).strong().color(p.label));
                            theme::badge(ui, s_title, p.accent_text);
                            ui.label(
                                RichText::new(format!("ASR {rec} · Çeviri {trc} · TTS {ttsc}"))
                                    .size(12.0)
                                    .color(p.label_2),
                            );
                        });
                        ui.add_space(SPACE_XS);
                        ui.horizontal_wrapped(|ui| {
                            if theme::secondary_button(ui, p, "Ayarları Geri Yükle").clicked() {
                                restore_id = Some(sid.clone());
                            }
                            if theme::destructive_button(ui, p, "Kaydı Sil").clicked() {
                                delete_snap_id = Some(sid);
                            }
                        });
                    });
                    ui.add_space(SPACE_XS);
                }
                if let Some(sid) = restore_id {
                    self.saved_loaded_pid = None;
                    self.run_cmd("restore_project_snapshot", json!({"project_id": pid, "snapshot_id": sid}));
                }
                if let Some(sid) = delete_snap_id {
                    self.run_cmd("delete_project_snapshot", json!({"project_id": pid, "snapshot_id": sid}));
                }
            }
        });

        ui.add_space(SPACE_MD);

        // Eski Projede Aşamadan Yeniden Çalıştırma
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Düzenleme Sonrası Aşamayı Yeniden Çalıştır").size(15.0).strong().color(p.label));
            ui.add(
                egui::Label::new(
                    RichText::new("Çeviri, karakter sesi veya model değiştirdikten sonra seçilen aşamadan itibaren hattı yeniden başlatabilirsiniz.")
                        .size(12.5)
                        .color(p.label_2),
                )
                .wrap(),
            );
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                for (st_key, st_btn) in [
                    ("separate", "2. Ayrıştırmadan"),
                    ("diarize", "4. Konuşmacı Tespitinden"),
                    ("translate", "6. Çeviriden"),
                    ("qc", "7. Kalite Kontrolden"),
                    ("tts", "8. Seslendirmeden"),
                    ("sync_mix", "10. Miks/Video'dan"),
                ] {
                    if theme::secondary_button(ui, p, st_btn).clicked() {
                        if st_key == "diarize" {
                            self.run_cmd("rerun_diarization", json!({
                                "project_id": pid,
                                "speaker_count": self.rerun_speaker_count,
                            }));
                        } else {
                            self.run_cmd("rerun_from_stage", json!({"project_id": pid, "stage": st_key}));
                        }
                        self.set_page(Page::Progress);
                    }
                }
            });
            ui.add_space(SPACE_XS);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Konuşmacı sayısı").size(12.5).color(p.label_2));
                ui.add(egui::DragValue::new(&mut self.rerun_speaker_count).range(0..=20).speed(1));
                ui.add(
                    egui::Label::new(RichText::new("0 = otomatik. Bu sayıyı değiştirip '4. Konuşmacı Tespitinden' düğmesine basın.")
                        .size(11.5).color(p.label_2)).wrap(),
                );
            });
        });
    }

    fn ui_video_generation(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Senaryodan Video Üretimi",
            "Film projelerinden bağımsız video üretin; üretim yalnızca bu sayfadaki senaryoya dayanır",
        );

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Model").size(12.5).strong().color(p.label_2));
                egui::ComboBox::from_id_salt("video_generation_model")
                    .selected_text(match self.video_model_id.as_str() {
                        "videogen-cinematic-ffmpeg" => "Sinematik hareket · FFmpeg",
                        "videogen-comfyui" => "ComfyUI · özel iş akışı",
                        _ => "SDXL-Turbo görseli + kamera hareketi",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.video_model_id, "videogen-cinematic-ffmpeg".into(), "Sinematik hareket · FFmpeg (ek model yok)");
                        ui.selectable_value(&mut self.video_model_id, "videogen-diffusers-sdxl-turbo".into(), "SDXL-Turbo görseli + kamera hareketi");
                        ui.selectable_value(&mut self.video_model_id, "videogen-comfyui".into(), "ComfyUI · özel iş akışı");
                    });
                ui.add_space(SPACE_SM);
                ui.label(RichText::new("Çıktı boyutu").size(12.5).strong().color(p.label_2));
                ui.add(egui::DragValue::new(&mut self.video_width).range(320..=3840).speed(2).suffix(" px"));
                ui.label(RichText::new("×").color(p.label_2));
                ui.add(egui::DragValue::new(&mut self.video_height).range(240..=2160).speed(2).suffix(" px"));
                ui.add_space(SPACE_SM);
                ui.label(RichText::new("Süre").size(12.5).strong().color(p.label_2));
                ui.add(egui::DragValue::new(&mut self.video_duration_seconds).range(1..=3600).speed(1).suffix(" sn"));
            });
            self.video_width = (self.video_width.clamp(320, 3840) / 2) * 2;
            self.video_height = (self.video_height.clamp(240, 2160) / 2) * 2;
            self.video_duration_seconds = self.video_duration_seconds.clamp(1, 3600);
            ui.add_space(SPACE_XS);
            let model_info = match self.video_model_id.as_str() {
                "videogen-comfyui" => "ComfyUI API iş akışı kullanılır; gerçek video modeli ve sampler ayarları iş akışına bağlıdır. Sıcaklık bu üretim türünde kullanılmaz.",
                "videogen-cinematic-ffmpeg" => "FFmpeg ile animasyonlu sinematik arka plan oluşturur; indirilecek AI modeli ve GPU gerektirmez.",
                _ => "SDXL-Turbo · stabilityai/sdxl-turbo · 4 çıkarım adımı · guidance scale 0.0. Önce tek bir görsel üretir; sıcaklık ayarı yoktur.",
            };
            ui.add(egui::Label::new(RichText::new(model_info).size(12.0).color(p.label_2)).wrap());
            let output_info = match self.video_model_id.as_str() {
                "videogen-comfyui" => "İş akışı video verirse bu video kullanılır; yalnızca görsel verirse animasyon uygulanır. Çıktı sessiz H.264 videodur.",
                "videogen-cinematic-ffmpeg" => "Senaryo metni sinematik arka planı yönlendirir; görsel üretimi içermez. Çıktı sessiz H.264 videodur.",
                _ => "Senaryodan tek AI görseli üretilir ve FFmpeg ile yakınlaştırma/kaydırma hareketi eklenir. Çıktı sessiz H.264 videodur.",
            };
            ui.add(egui::Label::new(RichText::new(output_info).size(12.0).color(p.label_2)).wrap());
            if self.video_model_id == "videogen-comfyui" {
                ui.add_space(SPACE_SM);
                ui.label(RichText::new("ComfyUI adresi").size(12.5).strong().color(p.label_2));
                ui.add(egui::TextEdit::singleline(&mut self.video_comfyui_url).desired_width(f32::INFINITY));
                ui.add_space(SPACE_XS);
                ui.label(RichText::new("İş akışı JSON").size(12.5).strong().color(p.label_2));
                ui.add(egui::TextEdit::multiline(&mut self.video_comfyui_workflow)
                    .hint_text("ComfyUI API formatındaki workflow JSON'u buraya yapıştırın")
                    .desired_rows(5)
                    .desired_width(f32::INFINITY));
            }
            ui.add_space(SPACE_MD);
            ui.label(RichText::new("Senaryo").size(13.0).strong().color(p.label));
            ui.add(
                egui::TextEdit::multiline(&mut self.video_scenario)
                    .hint_text("Videoda görmek istediğiniz olayları ve görsel ayrıntıları yazın…")
                    .char_limit(12_000)
                    .desired_rows(12)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} / 12000", self.video_scenario.chars().count())).size(11.5).color(p.label_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let workflow = if self.video_model_id == "videogen-comfyui" {
                        serde_json::from_str::<Value>(&self.video_comfyui_workflow).ok()
                            .filter(Value::is_object)
                    } else {
                        Some(json!({}))
                    };
                    let can_generate = !self.video_scenario.trim().is_empty()
                        && (self.video_model_id != "videogen-comfyui" || workflow.is_some());
                    ui.add_enabled_ui(can_generate, |ui| {
                        if theme::primary_button(ui, p, "Üret").clicked() {
                            if self.video_model_id == "videogen-comfyui" {
                                match validate_comfyui(&self.video_comfyui_url, workflow.as_ref().unwrap()) {
                                    Ok(()) => {}
                                    Err(error) => {
                                        self.status_msg = Some((format!("ComfyUI kontrolü başarısız: {error}"), true));
                                        return;
                                    }
                                }
                            }
                            let mut options = json!({});
                            if let (Some(obj), Some(workflow_json)) = (options.as_object_mut(), workflow) {
                                if self.video_model_id == "videogen-comfyui" {
                                    obj.insert("comfyui_url".into(), json!(self.video_comfyui_url.trim()));
                                    obj.insert("workflow_json".into(), workflow_json);
                                }
                            }
                            self.run_cmd("generate_video", json!({
                                "scenario": self.video_scenario.trim(),
                                "model_id": self.video_model_id,
                                "duration_seconds": self.video_duration_seconds,
                                "width": self.video_width,
                                "height": self.video_height,
                                "options": options,
                            }));
                        }
                    });
                });
            });
            ui.add_space(SPACE_SM);
        });

        let standalone_jobs: Vec<Value> = self.state["projects"].as_array().into_iter().flatten()
            .filter(|item| item["project"]["settings"]["standalone_video"].as_bool() == Some(true))
            .cloned()
            .collect();
        if !standalone_jobs.is_empty() {
            ui.add_space(SPACE_MD);
            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Bağımsız üretimler").size(15.0).strong().color(p.label));
                ui.add_space(SPACE_SM);
                for job in standalone_jobs.iter().rev().take(5) {
                    let title = job["project"]["title"].as_str().unwrap_or("Senaryo videosu");
                    let task = job["tasks"].as_array().and_then(|tasks| tasks.iter().find(|t| t["stage"] == "video_gen"));
                    let settings = &job["project"]["settings"]["video_generation"];
                    let state = task.and_then(|task| task["state"].as_str()).unwrap_or("ready");
                    let (label, icon, color) = match state {
                        "done" => ("Tamamlandı", IconKind::CheckCircle, p.success),
                        "failed" => ("Hata", IconKind::XCircle, p.danger),
                        "running" | "leased" => ("Üretiliyor", IconKind::Sparkles, p.accent_text),
                        _ => ("Kuyrukta", IconKind::Activity, p.label_2),
                    };
                    ui.horizontal_wrapped(|ui| {
                        theme::status_pill(ui, Some(icon), label, color);
                        ui.label(RichText::new(title).size(12.5).color(p.label));
                    });
                    if settings.is_object() {
                        let model_name = match settings["model_id"].as_str().unwrap_or("") {
                            "videogen-cinematic-ffmpeg" => "Sinematik FFmpeg",
                            "videogen-comfyui" => "ComfyUI",
                            "videogen-diffusers-sdxl-turbo" => "SDXL-Turbo görsel + hareket",
                            _ => "Video modeli",
                        };
                        ui.label(RichText::new(format!(
                            "{model_name} · {}×{} · {} sn",
                            settings["width"].as_i64().unwrap_or(0),
                            settings["height"].as_i64().unwrap_or(0),
                            settings["duration_seconds"].as_i64().unwrap_or(0),
                        )).size(11.5).color(p.label_2));
                        if let Some(scenario) = settings["scenario"].as_str() {
                            ui.add(egui::Label::new(RichText::new(format!("Senaryo: {scenario}")).size(11.5).color(p.label_2)).wrap());
                        }
                    }
                    if let Some(progress) = job["progress"]["stages"].as_array().and_then(|stages| stages.iter().find(|s| s["stage"] == "video_gen")) {
                        let done = progress["done_units"].as_i64().unwrap_or(0);
                        let total = progress["total_units"].as_i64().unwrap_or(0);
                        if total > 0 {
                            ui.add(egui::ProgressBar::new((done as f32 / total as f32).clamp(0.0, 1.0))
                                .text(format!("%{}", (done * 100 / total).clamp(0, 100))));
                        }
                    }
                    if let Some(path) = task.and_then(|task| task["result"]["video_path"].as_str()) {
                        ui.add(egui::Label::new(RichText::new(format!("Çıktı: {path}")).size(11.5).color(p.label_2)).wrap());
                    }
                    if let Some(error) = task.and_then(|task| task["error"].as_str()) {
                        ui.add(egui::Label::new(RichText::new(error).size(11.5).color(p.danger)).wrap());
                    }
                    ui.add_space(SPACE_XS);
                }
            });
        }
    }

    fn ui_characters(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Karakter Yönetimi",
            "Her tespit edilen konuşmacıya ayrı Türkçe ses profili, ton ve açık kullanım izni",
        );
        let Some(entry) = self.active_project().cloned() else {
            if theme::empty_state(
                ui,
                p,
                IconKind::Users,
                "Seçili proje yok",
                "Karakterleri görmek için bir proje seçin.",
                None,
            ) {}
            return;
        };
        let chars = entry["characters"].as_array().cloned().unwrap_or_default();
        if chars.is_empty() {
            theme::empty_state(
                ui,
                p,
                IconKind::Users,
                "Henüz karakter tespit edilmedi",
                "Konuşma tanıma ve konuşmacı ayrıştırma aşamaları tamamlandığında karakter kartları burada oluşur.",
                None,
            );
            return;
        }

        for ch in chars {
            let cid = ch["id"].as_str().unwrap_or("").to_string();
            let name_buf = self
                .char_name_drafts
                .entry(cid.clone())
                .or_insert_with(|| ch["name"].as_str().unwrap_or("").to_string())
                .clone();
            let voice_buf = self
                .char_voice_drafts
                .entry(cid.clone())
                .or_insert_with(|| ch["voice_id"].as_str().unwrap_or("piper-tr-dfki-medium").to_string())
                .clone();
            let gender_buf = self
                .char_gender_drafts
                .entry(cid.clone())
                .or_insert_with(|| ch["gender"].as_str().unwrap_or("unknown").to_string())
                .clone();
            let mut new_consent = ch["consent_confirmed"].as_bool().unwrap_or(false);
            let tone = ch["emotional_tone"].as_str().unwrap_or("Doğal");
            let style = ch["speech_style"].as_str().unwrap_or("Standart");

            let mut updated_name = name_buf.clone();
            let mut updated_voice = voice_buf.clone();
            let mut updated_gender = gender_buf.clone();
            let mut save = false;
            let mut preview = false;

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let initial = updated_name.chars().next().unwrap_or('K').to_uppercase().to_string();
                    let (avatar_r, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
                    ui.painter().circle_filled(avatar_r.center(), 17.0, p.accent_fill);
                    ui.painter().text(
                        avatar_r.center(),
                        egui::Align2::CENTER_CENTER,
                        initial,
                        egui::FontId::proportional(14.0),
                        Color32::WHITE,
                    );
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&updated_name).size(15.0).strong().color(p.label));
                        ui.label(
                            RichText::new(format!("Üslup: {style}   ·   Duygu: {tone}"))
                                .size(12.0)
                                .color(p.label_2),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::primary_button(ui, p, "Kaydet").clicked() {
                            save = true;
                        }
                        if theme::secondary_icon_button(ui, p, IconKind::Play, "Sesi Önizle").clicked() {
                            preview = true;
                        }
                    });
                });

                ui.add_space(SPACE_SM);
                ui.separator();
                ui.add_space(SPACE_SM);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Ad:").size(12.5).color(p.label_2));
                    ui.add(egui::TextEdit::singleline(&mut updated_name).desired_width(170.0));
                    ui.label(RichText::new("Türkçe Ses:").size(12.5).color(p.label_2));
                    ui.add(egui::TextEdit::singleline(&mut updated_voice).desired_width(140.0));
                    ui.label(RichText::new("Cinsiyet:").size(12.5).color(p.label_2));
                    let mut g_idx = match updated_gender.as_str() {
                        "female" => 1,
                        "male" => 2,
                        "neutral" => 3,
                        _ => 0,
                    };
                    if theme::segmented_control(
                        ui,
                        p,
                        &mut g_idx,
                        &[(0, "Belirsiz"), (1, "Kadın"), (2, "Erkek"), (3, "Nötr")],
                    ) {
                        updated_gender = match g_idx {
                            1 => "female",
                            2 => "male",
                            3 => "neutral",
                            _ => "unknown",
                        }
                        .to_string();
                    }
                });

                ui.add_space(SPACE_SM);
                ui.horizontal(|ui| {
                    theme::toggle_switch(ui, p, &mut new_consent);
                    ui.label(
                        RichText::new("Bu ses örneği için kullanım hakkı / izin onayını veriyorum.")
                            .size(12.5)
                            .color(if new_consent { p.label } else { p.warning }),
                    );
                });
            });
            ui.add_space(SPACE_SM);

            self.char_name_drafts.insert(cid.clone(), updated_name.clone());
            self.char_voice_drafts.insert(cid.clone(), updated_voice.clone());
            self.char_gender_drafts.insert(cid.clone(), updated_gender.clone());

            if preview {
                self.status_msg = Some((
                    format!("'{}' için '{}' ses önizlemesi TTS motoru kurulu olduğunda çalınır.", updated_name, updated_voice),
                    false,
                ));
            }
            if save || new_consent != ch["consent_confirmed"].as_bool().unwrap_or(false) {
                let payload = json!({
                    "character_id": cid,
                    "name": updated_name,
                    "gender": updated_gender,
                    "voice_id": updated_voice,
                    "consent_confirmed": new_consent,
                });
                self.run_cmd("update_character", payload);
            }
        }
    }

    fn ui_translations(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Çeviri Düzenleyicisi",
            "Kaynak konuşma ile Türkçe çeviriyi bağlam ve sözlükle yan yana düzenleyin",
        );
        let Some(entry) = self.active_project().cloned() else {
            if theme::empty_state(
                ui,
                p,
                IconKind::Languages,
                "Seçili proje yok",
                "Çevirileri düzenlemek için önce bir proje seçin.",
                None,
            ) {}
            return;
        };
        let pid = entry["project"]["id"].as_str().unwrap_or("").to_string();

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::icon(ui, IconKind::Lock, 15.0, p.accent_text);
                ui.label(RichText::new("Sözlüğe Kalıcı Terim Ekle").size(13.0).strong().color(p.label));
                ui.add(
                    egui::TextEdit::singleline(&mut self.glossary_src)
                        .hint_text("Kaynak terim / özel isim")
                        .desired_width(180.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.glossary_dst)
                        .hint_text("Türkçe karşılık")
                        .desired_width(180.0),
                );
                if theme::secondary_button(ui, p, "Kilitle ve Ekle").clicked()
                    && !self.glossary_src.trim().is_empty()
                    && !self.glossary_dst.trim().is_empty()
                {
                    let payload = json!({
                        "project_id": pid,
                        "source": self.glossary_src.trim(),
                        "target": self.glossary_dst.trim(),
                        "term_type": "proper_name",
                        "locked": true,
                    });
                    self.glossary_src.clear();
                    self.glossary_dst.clear();
                    self.run_cmd("add_glossary", payload);
                }
            });
        });
        ui.add_space(SPACE_MD);

        ui.horizontal(|ui| {
            theme::segmented_control(
                ui,
                p,
                &mut self.translation_filter,
                &[
                    (TranslationFilter::All, "Tümü"),
                    (TranslationFilter::NeedsAttention, "Onay / İnceleme Bekleyen"),
                    (TranslationFilter::Approved, "Onaylanan"),
                ],
            );
        });
        ui.add_space(SPACE_MD);

        let segs = entry["segments"].as_array().cloned().unwrap_or_default();
        let trs = entry["translations"].as_array().cloned().unwrap_or_default();
        if segs.is_empty() {
            theme::empty_state(
                ui,
                p,
                IconKind::Languages,
                "Henüz tanınmış konuşma repliği yok",
                "Konuşma tanıma (ASR) tamamlandığında kaynak replikler ve Türkçe çeviriler burada yan yana listelenir.",
                None,
            );
            return;
        }

        let mut pending_cmd: Option<Value> = None;
        for seg in segs {
            let sid = seg["id"].as_str().unwrap_or("").to_string();
            let src = seg["source_text"].as_str().unwrap_or("");
            let existing_tr = trs
                .iter()
                .find(|pair| pair[0]["id"].as_str() == Some(&sid))
                .and_then(|pair| pair.get(1));
            let tr_text = existing_tr
                .and_then(|t| t["text"].as_str())
                .unwrap_or("")
                .to_string();
            let tr_status = existing_tr
                .and_then(|t| t["status"].as_str())
                .unwrap_or("draft");

            let include = match self.translation_filter {
                TranslationFilter::All => true,
                TranslationFilter::NeedsAttention => {
                    matches!(tr_status, "draft" | "qc_pending" | "qc_flagged" | "needs_review" | "rejected")
                }
                TranslationFilter::Approved => matches!(tr_status, "approved" | "qc_passed"),
            };
            if !include {
                continue;
            }

            let draft = self.translation_drafts.entry(sid.clone()).or_insert(tr_text);
            let (st_label, st_icon, st_color) = translation_status_meta(p, tr_status);

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let start = format_duration_ms(seg["start_ms"].as_i64().unwrap_or(0));
                    let end = format_duration_ms(seg["end_ms"].as_i64().unwrap_or(0));
                    ui.label(
                        RichText::new(format!("{start} → {end}"))
                            .size(12.0)
                            .monospace()
                            .color(p.label_2),
                    );
                    theme::status_pill(ui, Some(st_icon), st_label, st_color);
                });
                ui.add_space(SPACE_SM);
                ui.columns(2, |cols| {
                    theme::well_frame(p).show(&mut cols[0], |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(src).color(p.label));
                    });
                    cols[1].add(
                        egui::TextEdit::multiline(draft)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    );
                });
                ui.add_space(SPACE_SM);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::primary_button(ui, p, "Onayla ve Belleğe Yaz").clicked() {
                            pending_cmd = Some(json!({
                                "segment_id": sid,
                                "text": draft.clone(),
                                "approve": true
                            }));
                        }
                        if theme::secondary_button(ui, p, "Taslak Kaydet").clicked() {
                            pending_cmd = Some(json!({
                                "segment_id": sid,
                                "text": draft.clone(),
                                "approve": false
                            }));
                        }
                    });
                });
            });
            ui.add_space(SPACE_SM);
        }

        if let Some(payload) = pending_cmd {
            self.run_cmd("update_translation", payload);
        }
    }

    fn ui_models(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "AI Modelleri",
            "Uygulama kurulu uyumlu modeli otomatik seçer; Türkçe ses modelleri konuşmacılara ayrı atanır",
        );

        self.ui_active_bg_job_card(ui, p);

        let mut unload_model_req: Option<(EngineCapability, String)> = None;
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Bellekteki Modeller").size(14.5).strong().color(p.label));
            ui.add_space(SPACE_XS);
            if self.loaded_models.is_empty() {
                ui.label(RichText::new("Şu anda bellekte yüklü model yok.").size(12.5).color(p.label_2));
            } else {
                for loaded in &self.loaded_models {
                    let model_id = loaded["model_id"].as_str().unwrap_or("Bilinmeyen model");
                    let engine = loaded["engine"].as_str().unwrap_or("");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(model_id).size(12.5).strong().color(p.label));
                        ui.label(RichText::new(engine).size(11.5).color(p.label_2));
                        if theme::secondary_button(ui, p, "Bellekten Çıkar").clicked() {
                            let cap = match engine {
                                "asr" => Some(EngineCapability::Asr),
                                "diarize" => Some(EngineCapability::Diarize),
                                "separate" => Some(EngineCapability::Separate),
                                "llm" => Some(EngineCapability::Llm),
                                "tts" => Some(EngineCapability::Tts),
                                "enhance" => Some(EngineCapability::Enhance),
                                "videogen" => Some(EngineCapability::VideoGen),
                                _ => None,
                            };
                            if let Some(cap) = cap {
                                unload_model_req = Some((cap, model_id.to_string()));
                            }
                        }
                    });
                }
            }
        });
        if let Some((cap, model_id)) = unload_model_req {
            match self.rt.block_on(self.handle.sidecars.unload_model(cap, &model_id)) {
                Ok(true) => self.status_msg = Some((format!("'{model_id}' bellekten çıkarıldı."), false)),
                Ok(false) => self.status_msg = Some((format!("'{model_id}' bellekte bulunamadı."), true)),
                Err(error) => self.status_msg = Some((format!("Model bellekten çıkarılamadı: {error}"), true)),
            }
            self.refresh();
        }
        ui.add_space(SPACE_MD);

        let nodes = self.state["nodes"].as_array().cloned().unwrap_or_default();
        let active_node_id = self
            .selected_node_id
            .clone()
            .or_else(|| nodes.first().and_then(|n| n["id"].as_str()).map(str::to_string))
            .unwrap_or_else(|| self.handle.coord.node_id.to_string());
        let active_node = nodes.iter().find(|n| n["id"].as_str() == Some(&active_node_id));
        let node_caps = active_node
            .and_then(|n| n["capabilities"].as_array())
            .cloned()
            .unwrap_or_default();
        let node_models = self.state["node_models"][&active_node_id]
            .as_array()
            .cloned()
            .unwrap_or_default();

        let assigned_for = |cap_key: &str| -> String {
            node_caps
                .iter()
                .find(|c| c["capability"].as_str() == Some(cap_key))
                .and_then(|c| c["model_overrides"][cap_key].as_str())
                .unwrap_or("Otomatik")
                .to_string()
        };

        // Seçili Düğüm ve Aktif Model Özeti + Ek Özel Model Formu
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Aktif Model Atamaları").size(14.5).strong().color(p.label));
                if !nodes.is_empty() {
                    egui::ComboBox::from_id_salt("models_node_picker")
                        .selected_text(
                            active_node
                                .and_then(|n| n["display_name"].as_str())
                                .unwrap_or("Düğüm"),
                        )
                        .show_ui(ui, |ui| {
                            for n in &nodes {
                                let nid = n["id"].as_str().unwrap_or("");
                                let name = n["display_name"].as_str().unwrap_or("Düğüm");
                                if ui.selectable_label(nid == active_node_id, name).clicked() {
                                    self.selected_node_id = Some(nid.to_string());
                                }
                            }
                        });
                }
                if theme::secondary_icon_button(
                    ui,
                    p,
                    IconKind::PlusCircle,
                    if self.show_custom_model_form { "Özel Model Formunu Gizle" } else { "Ek / Özel Model Ekle" },
                )
                .clicked()
                {
                    self.show_custom_model_form = !self.show_custom_model_form;
                }
            });
            ui.add_space(SPACE_XS);
            ui.horizontal_wrapped(|ui| {
                for (lbl, key) in [
                    ("ASR", "asr"),
                    ("Diarize", "diarize"),
                    ("Ayrıştırma", "separate"),
                    ("Çeviri LLM", "llm"),
                    ("QC Modeli", "qc"),
                    ("Seslendirme (TTS)", "tts"),
                ] {
                    theme::badge(ui, &format!("{lbl}: {}", assigned_for(key)), p.accent_text);
                }
            });

            if self.show_custom_model_form {
                ui.add_space(SPACE_MD);
                ui.separator();
                ui.add_space(SPACE_SM);
                ui.label(RichText::new("Ek AI veya Seslendirme (TTS) Modeli Ekle").size(14.0).strong().color(p.label));
                ui.add_space(SPACE_XS);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Yetenek:").size(12.5).color(p.label_2));
                    for (cap_id, cap_lbl) in [
                        ("tts", "Seslendirme (TTS)"),
                        ("llm", "Çeviri / QC (LLM)"),
                        ("asr", "Konuşma Tanıma"),
                        ("separate", "Ses Ayrıştırma"),
                        ("diarize", "Konuşmacı"),
                    ] {
                        let sel = self.custom_model_cap == cap_id;
                        let b = if sel {
                            theme::primary_button(ui, p, cap_lbl)
                        } else {
                            theme::secondary_button(ui, p, cap_lbl)
                        };
                        if b.clicked() {
                            self.custom_model_cap = cap_id.to_string();
                        }
                    }
                });
                ui.add_space(SPACE_XS);
                ui.label(RichText::new("Model Kimliği (ör. piper-tr-ozel, ollama:llama3.2, xtts-ozel)").size(12.0).color(p.label_2));
                ui.add(egui::TextEdit::singleline(&mut self.custom_model_id).desired_width(f32::INFINITY));
                ui.add_space(SPACE_XS);
                ui.label(RichText::new("Görünen Ad").size(12.0).color(p.label_2));
                ui.add(egui::TextEdit::singleline(&mut self.custom_model_name).desired_width(f32::INFINITY));
                ui.add_space(SPACE_XS);
                ui.label(RichText::new("İndirme URL'si (GGUF / .onnx / .bin, isteğe bağlı)").size(12.0).color(p.label_2));
                ui.add(egui::TextEdit::singleline(&mut self.custom_model_url).hint_text("https://...").desired_width(f32::INFINITY));
                ui.add_space(SPACE_XS);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Türkçe desteği:").size(12.0).color(p.label_2));
                    for (val, lbl) in [("native", "Doğal Türkçe"), ("adapter", "Adaptör")] {
                        let sel = self.custom_model_tr == val;
                        let b = if sel { theme::primary_button(ui, p, lbl) } else { theme::secondary_button(ui, p, lbl) };
                        if b.clicked() {
                            self.custom_model_tr = val.to_string();
                        }
                    }
                    ui.label(RichText::new("Min VRAM (MB):").size(12.0).color(p.label_2));
                    ui.add(egui::DragValue::new(&mut self.custom_model_vram).range(0..=49152));
                });
                ui.add_space(SPACE_XS);
                ui.label(RichText::new("Not / Lisans").size(12.0).color(p.label_2));
                ui.add(egui::TextEdit::singleline(&mut self.custom_model_notes).desired_width(f32::INFINITY));
                ui.add_space(SPACE_SM);
                if theme::primary_button(ui, p, "Kataloğa Ekle").clicked() && !self.custom_model_id.trim().is_empty() {
                    let payload = json!({
                        "id": self.custom_model_id.trim(),
                        "name": if self.custom_model_name.trim().is_empty() { self.custom_model_id.trim() } else { self.custom_model_name.trim() },
                        "capability": self.custom_model_cap,
                        "source_url": self.custom_model_url.trim(),
                        "license": self.custom_model_license.trim(),
                        "turkish_support": self.custom_model_tr,
                        "min_vram_mb": self.custom_model_vram,
                        "notes": self.custom_model_notes.trim(),
                    });
                    self.custom_model_id.clear();
                    self.custom_model_name.clear();
                    self.custom_model_url.clear();
                    self.custom_model_notes.clear();
                    self.show_custom_model_form = false;
                    self.run_cmd("add_custom_model", payload);
                }
            }
        });
        ui.add_space(SPACE_MD);

        ui.horizontal_wrapped(|ui| {
            theme::segmented_control(
                ui,
                p,
                &mut self.model_filter,
                &[
                    (ModelFilter::All, "Tümü"),
                    (ModelFilter::Tts, "Seslendirme (TTS)"),
                    (ModelFilter::Llm, "Çeviri / QC (LLM)"),
                    (ModelFilter::Asr, "ASR"),
                    (ModelFilter::Diarize, "Diarizasyon"),
                    (ModelFilter::Separate, "Ayrıştırma"),
                    (ModelFilter::Enhance, "İyileştirme"),
                ],
            );
        });
        ui.add_space(SPACE_MD);

        let models = self.state["models"].as_array().cloned().unwrap_or_default();
        let mut download_req: Option<String> = None;
        let mut remove_req: Option<String> = None;
        let mut assign_req: Option<(String, String)> = None;
        let mut runtime_req: Option<(String, Vec<String>)> = None;

        for m in models {
            let mid = m["id"].as_str().unwrap_or("").to_string();
            let cap = m["capability"].as_str().unwrap_or("").to_string();
            let matches_filter = match self.model_filter {
                ModelFilter::All => true,
                ModelFilter::Asr => cap == "asr",
                ModelFilter::Diarize => cap == "diarize",
                ModelFilter::Separate => cap == "separate",
                ModelFilter::Llm => cap == "llm",
                ModelFilter::Tts => cap == "tts",
                ModelFilter::Enhance => cap == "enhance",
            };
            if !matches_filter {
                continue;
            }

            let tr_support = m["turkish_support"].as_str().unwrap_or("unknown");
            let (tr_label, tr_icon, tr_color) = match tr_support {
                "native" => ("Doğal Türkçe", IconKind::CheckCircle, p.success),
                "adapter" => ("Adaptör Desteği", IconKind::AlertTriangle, p.warning),
                _ => ("Doğrulanmadı", IconKind::XCircle, p.danger),
            };
            let size_bytes = m["size_bytes"].as_i64().unwrap_or(0);
            let size_label = if size_bytes >= 1_000_000_000 {
                format!("{:.1} GB", size_bytes as f64 / 1_000_000_000.0)
            } else if size_bytes >= 1_000_000 {
                format!("{:.0} MB", size_bytes as f64 / 1_000_000.0)
            } else {
                String::new()
            };
            let is_installed = node_models
                .iter()
                .any(|nm| nm["model_id"].as_str() == Some(&mid) && nm["state"].as_str() == Some("installed"));
            let has_url = !m["source_url"].as_str().unwrap_or("").trim().is_empty();
            let is_assigned = assigned_for(&cap) == mid;
            let is_qc_assigned = cap == "llm" && assigned_for("qc") == mid;
            let runtime_str = m["runtime"].as_str().unwrap_or("");
            let needs_py_pkgs: Option<(&str, Vec<&str>)> = match runtime_str {
                "python/piper-tts" => Some(("tts", vec!["piper-tts"])),
                "python/TTS" => Some(("tts", vec!["TTS"])),
                "python/faster-whisper" => Some(("asr", vec!["faster-whisper"])),
                "python/demucs" => Some(("separate", vec!["demucs", "numpy", "torch", "torchaudio"])),
                "python/pyannote" => Some(("diarize", vec!["pyannote.audio", "torch"])),
                "llama.cpp" => Some(("llm", vec!["llama-cpp-python"])),
                _ => None,
            };

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(m["name"].as_str().unwrap_or("")).size(15.0).strong().color(p.label));
                    theme::badge(ui, &cap.to_uppercase(), p.accent_text);
                    theme::status_pill(ui, Some(tr_icon), tr_label, tr_color);
                    if is_installed {
                        theme::status_pill(ui, Some(IconKind::CheckCircle), "İndirildi / Kurulu", p.success);
                    }
                    if is_assigned {
                        theme::badge(ui, "Aktif Model", p.success);
                    }
                    if is_qc_assigned {
                        theme::badge(ui, "Aktif QC", p.warning);
                    }
                    if !size_label.is_empty() {
                        ui.label(RichText::new(size_label).size(12.0).monospace().color(p.label_2));
                    }
                });
                ui.add_space(SPACE_XS);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Kimlik: {}   ·   Lisans: {}   ·   Min VRAM: {} MB   ·   Min RAM: {} MB   ·   Runtime: {}",
                            mid,
                            m["license"].as_str().unwrap_or("—"),
                            m["min_vram_mb"].as_i64().unwrap_or(0),
                            m["min_ram_mb"].as_i64().unwrap_or(0),
                            runtime_str,
                        ))
                        .size(12.0)
                        .color(p.label_2),
                    )
                    .wrap(),
                );
                if let Some(notes) = m["notes"].as_str() {
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(notes).size(12.5).color(p.label_2)).wrap());
                }
                ui.add_space(SPACE_SM);
                ui.horizontal_wrapped(|ui| {
                    let dl_busy = self.download_job.lock().map(|g| g.running).unwrap_or(false);
                    if has_url && !is_installed && !dl_busy && theme::primary_button(ui, p, "İndir / Kur").clicked() {
                        download_req = Some(mid.clone());
                    }
                    if is_installed && has_url && theme::destructive_button(ui, p, "Dosyayı Kaldır").clicked() {
                        remove_req = Some(mid.clone());
                    }
                    if cap == "llm" && !is_qc_assigned && theme::secondary_button(ui, p, "QC Modeli Yap").clicked() {
                        assign_req = Some(("qc".into(), mid.clone()));
                    }
                    if let Some((rt_cap, pkgs)) = needs_py_pkgs {
                        if !self.is_python_runtime_ready(rt_cap) {
                            let inst_busy = self.install_job.lock().map(|g| g.running).unwrap_or(false);
                            if !inst_busy && theme::secondary_button(ui, p, &format!("Python Ortamı Kur ({})", pkgs[0])).clicked() {
                                runtime_req = Some((rt_cap.to_string(), pkgs.into_iter().map(str::to_string).collect()));
                            }
                        }
                    }
                });
            });
            ui.add_space(SPACE_SM);
        }

        if let Some(mid) = download_req {
            self.start_model_download(&mid, None);
        }
        if let Some(mid) = remove_req {
            let nid = NodeId::parse(&active_node_id).unwrap_or(self.handle.coord.node_id);
            match self.handle.models.remove(&nid, &mid) {
                Ok(_) => {
                    self.status_msg = Some((format!("'{mid}' modeli kaldırıldı."), false));
                    self.refresh();
                }
                Err(e) => {
                    self.status_msg = Some((format!("Model kaldırılamadı: {e}"), true));
                }
            }
        }
        if let Some((cap, mid)) = assign_req {
            self.run_cmd(
                "set_model",
                json!({"node_id": active_node_id, "capability": cap, "model_id": mid}),
            );
        }
        if let Some((cap, pkgs)) = runtime_req {
            self.start_runtime_install(&cap, pkgs, None);
        }
    }

    fn ui_nodes(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Çalışan Bilgisayarlar",
            "Yerel ağdaki düğümler, anlık donanım kapasitesi ve güvenli eşleştirme",
        );

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, p, "Eşleştirme Kodu Üret").clicked() {
                    let c = self.handle.issue_pairing_code();
                    self.active_pairing = Some((c.code, c.expires_at));
                }
                if let Some((code, _)) = &self.active_pairing {
                    Frame::NONE
                        .fill(p.bg_well)
                        .stroke(Stroke::new(1.0, p.accent))
                        .corner_radius(CornerRadius::same(RADIUS_PILL))
                        .inner_margin(Margin::symmetric(12, 5))
                        .show(ui, |ui| {
                            ui.label(RichText::new(code).size(17.0).monospace().strong().color(p.accent_text));
                        });
                    ui.label(
                        RichText::new("Yeni bilgisayarda '--token' veya eşleştirme akışına girin (tek kullanımlık).")
                            .size(12.0)
                            .color(p.label_2),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("gRPC: {}", self.handle.grpc_addr))
                            .size(12.0)
                            .monospace()
                            .color(p.label_2),
                    );
                });
            });
        });
        ui.add_space(SPACE_MD);

        let nodes = self.state["nodes"].as_array().cloned().unwrap_or_default();
        let tele = self.state["telemetry"].as_array().cloned().unwrap_or_default();
        let mut action: Option<(&'static str, Value)> = None;

        for n in nodes {
            let nid = n["id"].as_str().unwrap_or("").to_string();
            let status = n["status"].as_str().unwrap_or("offline");
            let role = n["role"].as_str().unwrap_or("worker");
            let t = tele.iter().find(|x| x["node_id"].as_str() == Some(&nid));
            let cpu = t.and_then(|x| x["cpu_pct"].as_f64()).unwrap_or(0.0);
            let gpu = t.and_then(|x| x["gpu_pct"].as_f64()).unwrap_or(0.0);
            let vram_u = t.and_then(|x| x["vram_used_mb"].as_i64()).unwrap_or(0);
            let vram_t = t.and_then(|x| x["vram_total_mb"].as_i64()).unwrap_or(0);
            let ram_u = t.and_then(|x| x["ram_used_mb"].as_i64()).unwrap_or(0);
            let ram_t = t.and_then(|x| x["ram_total_mb"].as_i64()).unwrap_or(0);
            let temp = t.and_then(|x| x["gpu_temp_c"].as_f64()).unwrap_or(0.0);
            let model = t.and_then(|x| x["active_model"].as_str()).unwrap_or("Yok");
            let active_tasks = t.and_then(|x| x["active_tasks"].as_i64()).unwrap_or(0);

            let (st_label, st_icon, st_color) = match status {
                "online" => ("Çevrimiçi", IconKind::CheckCircle, p.success),
                "disabled" => ("Devre Dışı", IconKind::XCircle, p.danger),
                _ => ("Çevrimdışı", IconKind::AlertTriangle, p.warning),
            };

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(n["display_name"].as_str().unwrap_or("Düğüm"))
                            .size(16.0)
                            .strong()
                            .color(p.label),
                    );
                    theme::status_pill(ui, Some(st_icon), st_label, st_color);
                    theme::badge(
                        ui,
                        if role == "coordinator" { "Koordinatör" } else { "Çalışan" },
                        p.accent_text,
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if role != "coordinator" {
                            if self.confirm_promote_node.as_deref() == Some(&nid) {
                                if theme::primary_button(ui, p, "Devri Onayla").clicked() {
                                    action = Some(("promote", json!({"node_id": nid})));
                                    self.confirm_promote_node = None;
                                }
                                if theme::secondary_button(ui, p, "Vazgeç").clicked() {
                                    self.confirm_promote_node = None;
                                }
                            } else if theme::secondary_button(ui, p, "Koordinatör Yap").clicked() {
                                self.confirm_promote_node = Some(nid.clone());
                            }
                        }
                        if status == "disabled" {
                            if theme::secondary_button(ui, p, "Yeniden Bağla").clicked() {
                                action = Some(("set_node_status", json!({"node_id": nid, "status": "online"})));
                            }
                        } else if theme::secondary_button(ui, p, "Devre Dışı").clicked() {
                            action = Some(("set_node_status", json!({"node_id": nid, "status": "disabled"})));
                        }
                        if theme::secondary_button(ui, p, "Ayarlar").clicked() {
                            self.selected_node_id = Some(nid.clone());
                            self.set_page(Page::NodeSettings);
                        }
                    });
                });

                ui.add_space(SPACE_SM);
                ui.columns(4, |cols| {
                    theme::telemetry_meter(&mut cols[0], p, "CPU", (cpu / 100.0) as f32, &format!("%{cpu:.0}"), p.accent_fill);
                    theme::telemetry_meter(&mut cols[1], p, "GPU", (gpu / 100.0) as f32, &format!("%{gpu:.0}"), p.accent_fill);
                    let vram_ratio = if vram_t > 0 { vram_u as f32 / vram_t as f32 } else { 0.0 };
                    theme::telemetry_meter(&mut cols[2], p, "VRAM", vram_ratio, &format!("{vram_u}/{vram_t} MB"), p.success);
                    let ram_ratio = if ram_t > 0 { ram_u as f32 / ram_t as f32 } else { 0.0 };
                    theme::telemetry_meter(&mut cols[3], p, "RAM", ram_ratio, &format!("{ram_u}/{ram_t} MB"), p.accent_text);
                });
                ui.add_space(SPACE_SM);
                ui.label(
                    RichText::new(format!(
                        "Sıcaklık: {temp:.1}°C   ·   Aktif Model: {model}   ·   Aktif Görev: {active_tasks}"
                    ))
                    .size(12.0)
                    .color(p.label_2),
                );
            });
            ui.add_space(SPACE_SM);
        }

        if let Some((kind, payload)) = action {
            self.run_cmd(kind, payload);
        }
    }

    fn ui_node_settings(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "İstemci Ayarları",
            "Seçili bilgisayarın gerçekleştirebileceği görevleri ve önceliklerini yönetin",
        );
        let nodes = self.state["nodes"].as_array().cloned().unwrap_or_default();
        if nodes.is_empty() {
            theme::empty_state(
                ui,
                p,
                IconKind::Sliders,
                "Kayıtlı bilgisayar bulunamadı",
                "Bir düğüm bağlandığında görev yetenekleri burada özelleştirilebilir.",
                None,
            );
            return;
        }
        let selected_id = self
            .selected_node_id
            .clone()
            .unwrap_or_else(|| nodes[0]["id"].as_str().unwrap_or("").to_string());

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Bilgisayar:").size(13.0).strong().color(p.label_2));
            for n in &nodes {
                let id = n["id"].as_str().unwrap_or("");
                let name = n["display_name"].as_str().unwrap_or("Düğüm");
                let active = selected_id == id;
                let resp = if active {
                    theme::primary_button(ui, p, name)
                } else {
                    theme::secondary_button(ui, p, name)
                };
                if resp.clicked() {
                    self.selected_node_id = Some(id.to_string());
                }
            }
        });
        ui.add_space(SPACE_MD);

        let Some(node) = nodes.iter().find(|n| n["id"].as_str() == Some(&selected_id)) else {
            return;
        };
        let caps = node["capabilities"].as_array().cloned().unwrap_or_default();
        let mut updates: Vec<Value> = Vec::new();

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (idx, (cap_key, cap_label, cap_desc)) in ALL_TASK_CAPS.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(SPACE_XS);
                    ui.separator();
                    ui.add_space(SPACE_XS);
                }
                let current = caps.iter().find(|c| c["capability"].as_str() == Some(*cap_key));
                let mut enabled = current.and_then(|c| c["enabled"].as_bool()).unwrap_or(false);
                let prev = enabled;
                let mut priority_offset = current.and_then(|c| c["priority_offset"].as_i64()).unwrap_or(0);
                let prev_pri = priority_offset;

                ui.horizontal(|ui| {
                    theme::toggle_switch(ui, p, &mut enabled);
                    ui.add_space(SPACE_XS);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(*cap_label).size(13.5).strong().color(p.label));
                        ui.label(RichText::new(*cap_desc).size(11.5).color(p.label_2));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            egui::DragValue::new(&mut priority_offset)
                                .range(-10..=10)
                                .prefix("Öncelik: "),
                        );
                    });
                });

                if enabled != prev || priority_offset != prev_pri {
                    updates.push(json!({
                        "node_id": selected_id,
                        "capability": *cap_key,
                        "enabled": enabled,
                        "priority_offset": priority_offset,
                    }));
                }
            }
        });

        for payload in updates {
            self.run_cmd("set_node_capability", payload);
        }
    }

    fn ui_monitoring(&self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Sistem İzleme",
            "Gerçek zamanlı donanım telemetrisi, bellek doluluğu ve termal durum",
        );
        let tele = self.state["telemetry"].as_array().cloned().unwrap_or_default();
        if tele.is_empty() {
            theme::empty_state(
                ui,
                p,
                IconKind::Pulse,
                "Telemetri örneği bekleniyor",
                "Çalışan düğümler saniyede bir donanım verisi gönderir.",
                None,
            );
            return;
        }
        for t in tele {
            let cpu = t["cpu_pct"].as_f64().unwrap_or(0.0);
            let gpu = t["gpu_pct"].as_f64().unwrap_or(0.0);
            let vram_u = t["vram_used_mb"].as_i64().unwrap_or(0);
            let vram_t = t["vram_total_mb"].as_i64().unwrap_or(0);
            let ram_u = t["ram_used_mb"].as_i64().unwrap_or(0);
            let ram_t = t["ram_total_mb"].as_i64().unwrap_or(0);
            let temp = t["gpu_temp_c"].as_f64().unwrap_or(0.0);
            let active_tasks = t["active_tasks"].as_i64().unwrap_or(0);

            let (temp_label, temp_icon, temp_color) = if temp > 82.0 {
                ("Yüksek Sıcaklık", IconKind::AlertTriangle, p.danger)
            } else if temp > 70.0 {
                ("Ilık", IconKind::AlertTriangle, p.warning)
            } else {
                ("Normal", IconKind::CheckCircle, p.success)
            };

            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Düğüm: {}", t["node_id"].as_str().unwrap_or("")))
                            .size(14.0)
                            .strong()
                            .monospace()
                            .color(p.label),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::status_pill(
                            ui,
                            Some(temp_icon),
                            &format!("{temp:.1}°C · {temp_label}"),
                            temp_color,
                        );
                        theme::badge(ui, &format!("{active_tasks} Aktif Görev"), p.accent_text);
                    });
                });
                ui.add_space(SPACE_SM);
                ui.columns(2, |cols| {
                    theme::telemetry_meter(&mut cols[0], p, "CPU Kullanımı", (cpu / 100.0) as f32, &format!("%{cpu:.1}"), p.accent_fill);
                    cols[0].add_space(SPACE_SM);
                    let vram_ratio = if vram_t > 0 { vram_u as f32 / vram_t as f32 } else { 0.0 };
                    theme::telemetry_meter(&mut cols[0], p, "VRAM", vram_ratio, &format!("{vram_u} / {vram_t} MB"), p.success);

                    theme::telemetry_meter(&mut cols[1], p, "GPU Kullanımı", (gpu / 100.0) as f32, &format!("%{gpu:.1}"), p.accent_fill);
                    cols[1].add_space(SPACE_SM);
                    let ram_ratio = if ram_t > 0 { ram_u as f32 / ram_t as f32 } else { 0.0 };
                    theme::telemetry_meter(&mut cols[1], p, "RAM", ram_ratio, &format!("{ram_u} / {ram_t} MB"), p.accent_text);
                });
            });
            ui.add_space(SPACE_SM);
        }
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui, p: Palette) {
        self.page_header(
            ui,
            p,
            "Genel Ayarlar",
            "Görünüm, ağ uç noktası ve çevrimdışı çalışma ilkeleri",
        );

        theme::section_label(ui, p, "GÖRÜNÜM");
        ui.add_space(SPACE_XS);
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Tema Tercihi").size(13.5).strong().color(p.label));
                    ui.label(
                        RichText::new("Varsayılan olarak sistem görünümünü (Açık / Koyu) otomatik izler.")
                            .size(12.0)
                            .color(p.label_2),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::segmented_control(
                        ui,
                        p,
                        &mut self.theme_mode,
                        &[
                            (ThemeMode::System, "Sistem"),
                            (ThemeMode::Light, "Açık"),
                            (ThemeMode::Dark, "Koyu"),
                        ],
                    ) {
                        self.sync_theme(ui.ctx());
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Hareketi Azalt").size(13.5).strong().color(p.label));
                    ui.label(
                        RichText::new("Sekme geçişlerindeki kayma ve yumuşak solma animasyonlarını kapatır.")
                            .size(12.0)
                            .color(p.label_2),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::toggle_switch(ui, p, &mut self.reduce_motion);
                });
            });
        });

        ui.add_space(SPACE_LG);
        theme::section_label(ui, p, "KÜME VE GÜVENLİK");
        ui.add_space(SPACE_XS);
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("gRPC Dinleme Adresi").color(p.label_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(self.handle.grpc_addr.to_string()).monospace().color(p.label));
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Küme Epoch / LSN").color(p.label_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Epoch {} · LSN #{}",
                            self.state["epoch"].as_i64().unwrap_or(1),
                            self.state["lsn"].as_i64().unwrap_or(0)
                        ))
                        .monospace()
                        .color(p.label),
                    );
                });
            });
            ui.separator();
            ui.label(
                RichText::new("Bu uygulama yalnızca kişisel kullanım için tamamen çevrimdışı (offline-first) çalışacak şekilde tasarlanmıştır.")
                    .size(12.5)
                    .color(p.label_2),
            );
        });
    }
}

impl eframe::App for DubApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.sync_theme(ui.ctx());
        self.poll_file_picker();
        self.poll_bg_jobs();

        if ui.ctx().input(|i| i.modifiers.command && i.key_pressed(Key::B)) {
            self.sidebar_visible = !self.sidebar_visible;
        }

        let any_processing = self.state["projects"]
            .as_array()
            .map(|arr| arr.iter().any(|p| p["project"]["status"] == "processing"))
            .unwrap_or(false);
        let refresh_every = if any_processing {
            // state_json loads every project's segments, translations and tasks.
            // Keep processing progress visible while avoiding a full database
            // snapshot twice a second during long translation jobs.
            Duration::from_secs(2)
        } else {
            Duration::from_secs(5)
        };
        if self.last_refresh.elapsed() >= refresh_every {
            self.refresh();
        }
        let bg_running = self.install_job.lock().map(|g| g.running).unwrap_or(false)
            || self.download_job.lock().map(|g| g.running).unwrap_or(false);
        ui.ctx().request_repaint_after(if bg_running {
            Duration::from_millis(120)
        } else if any_processing {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(5)
        });

        let anim_t = if self.reduce_motion {
            1.0
        } else {
            let raw = (self.page_anim_start.elapsed().as_secs_f32() / 0.24).clamp(0.0, 1.0);
            if raw < 1.0 {
                ui.ctx().request_repaint();
            }
            theme::ease_out_cubic(raw)
        };

        let p = Palette::for_mode(self.resolved_dark);

        if self.sidebar_visible {
            let sidebar_w = if ui.available_width() < 780.0 { 196.0 } else { 236.0 };
            egui::Panel::left("nav_sidebar")
                .default_size(sidebar_w)
                .resizable(false)
                .frame(
                    Frame::NONE
                        .fill(p.bg_cell)
                        .stroke(Stroke::NONE)
                        .inner_margin(Margin::symmetric(12, 14)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        theme::icon(ui, IconKind::Film, 20.0, p.accent_text);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Local Dub Studio").size(15.5).strong().color(p.label));
                            ui.label(RichText::new("Yerel · Dağıtık Stüdyo").size(11.5).color(p.label_2));
                        });
                    });
                    ui.add_space(SPACE_LG);

                    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        for (g_idx, (group_title, items)) in Page::groups().iter().enumerate() {
                            if g_idx > 0 {
                                ui.add_space(SPACE_MD);
                            }
                            theme::section_label(ui, p, group_title);
                            ui.add_space(SPACE_XS);
                            for &(page, title, icon_kind) in *items {
                                if theme::sidebar_item(ui, p, icon_kind, title, self.page == page).clicked() {
                                    self.set_page(page);
                                }
                                ui.add_space(2.0);
                            }
                        }
                    });
                });
        }

        // Üst işlevsel araç çubuğu (yüzen cam/yarı saydam katman; içerik katmanından ayırıcıyla ayrılır)
        egui::Panel::top("top_toolbar")
            .frame(
                Frame::NONE
                    .fill(p.glass_bg)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                self.ui_toolbar(ui, p);
            });

        let panel_margin = if ui.available_width() < 700.0 { 14 } else { 24 };
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(p.bg_grouped).inner_margin(Margin::same(panel_margin)))
            .show(ui, |ui| {
                if let Some((msg, is_err)) = self.status_msg.clone() {
                    let current = (msg.clone(), is_err);
                    if self.status_msg_last.as_ref() != Some(&current) {
                        self.status_msg_last = Some(current);
                        self.status_msg_since = Instant::now();
                    }
                    let (icon_kind, color) = if is_err {
                        (IconKind::AlertTriangle, p.danger)
                    } else {
                        (IconKind::CheckCircle, p.success)
                    };
                    let toast = Frame::NONE
                        .fill(p.bg_cell)
                        .stroke(Stroke::new(1.0, color))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                theme::icon(ui, icon_kind, 15.0, color);
                                ui.add(egui::Label::new(RichText::new(&msg).size(13.0).color(p.label)).wrap());
                                if theme::secondary_button(ui, p, "Kapat").clicked() {
                                    self.status_msg = None;
                                    self.status_msg_last = None;
                                }
                            });
                        });
                    if toast.response.hovered() {
                        self.status_msg_since = Instant::now();
                    } else if self.status_msg_since.elapsed() >= Duration::from_secs(5) {
                        self.status_msg = None;
                        self.status_msg_last = None;
                    }
                    ui.ctx().request_repaint_after(Duration::from_secs(5));
                    ui.add_space(SPACE_MD);
                }

                // Her sekme değişiminde akıcı giriş animasyonu (kayma + yumuşak opaklık)
                ui.set_opacity(0.28 + 0.72 * anim_t);
                ui.add_space((1.0 - anim_t) * 14.0);

                ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.page {
                    Page::Dashboard => self.ui_dashboard(ui, p),
                    Page::Projects => self.ui_projects(ui, p),
                    Page::VideoGeneration => self.ui_video_generation(ui, p),
                    Page::NewMovie => self.ui_new_movie(ui, p),
                    Page::Progress => self.ui_progress(ui, p),
                    Page::SavedWork => self.ui_saved_work(ui, p),
                    Page::Characters => self.ui_characters(ui, p),
                    Page::Translations => self.ui_translations(ui, p),
                    Page::Models => self.ui_models(ui, p),
                    Page::Nodes => self.ui_nodes(ui, p),
                    Page::NodeSettings => self.ui_node_settings(ui, p),
                    Page::Monitoring => self.ui_monitoring(ui, p),
                    Page::Settings => self.ui_settings(ui, p),
                });
            });
    }
}

fn project_status_meta(p: Palette, status: &str) -> (&'static str, IconKind, Color32) {
    match status {
        "processing" => ("İşleniyor", IconKind::Sparkles, p.accent_text),
        "awaiting_review" => ("Onay Bekliyor", IconKind::AlertTriangle, p.warning),
        "completed" => ("Tamamlandı", IconKind::CheckCircle, p.success),
        "failed" => ("Başarısız", IconKind::XCircle, p.danger),
        "archived" => ("Arşivlendi", IconKind::Film, p.label_2),
        _ => ("Taslak", IconKind::Film, p.label_2),
    }
}

fn translation_status_meta(p: Palette, status: &str) -> (&'static str, IconKind, Color32) {
    match status {
        "approved" => ("Onaylandı", IconKind::CheckCircle, p.success),
        "qc_passed" => ("QC Geçti", IconKind::CheckCircle, p.success),
        "qc_flagged" => ("QC İşaretli", IconKind::AlertTriangle, p.warning),
        "needs_review" => ("İnceleme Bekliyor", IconKind::AlertTriangle, p.warning),
        "rejected" => ("Reddedildi", IconKind::XCircle, p.danger),
        "qc_pending" => ("QC Bekliyor", IconKind::Sparkles, p.accent_text),
        _ => ("Taslak", IconKind::Languages, p.label_2),
    }
}

fn qc_mode_label(mode: &str) -> &'static str {
    match mode {
        "strict" => "Katı Denetim",
        "auto" => "Otomatik Denetim",
        _ => "Dengeli Denetim",
    }
}

fn stage_label(st: Stage) -> &'static str {
    match st {
        Stage::MediaProbe => "1. Medya analizi",
        Stage::Separate => "2. Ses ayrıştırma",
        Stage::Asr => "3. Konuşma tanıma",
        Stage::Diarize => "4. Konuşmacı tespiti",
        Stage::Context => "5. Bağlam analizi",
        Stage::Translate => "6. Türkçe çeviri",
        Stage::Qc => "7. Kalite kontrolü",
        Stage::Tts => "8. Ses üretimi",
        Stage::Enhance => "9. Ses iyileştirme",
        Stage::VideoGen => "Bağımsız video üretimi",
        Stage::SyncMix => "10. Senkronizasyon ve miks",
        Stage::Mux => "11. Video ve ses birleştirme",
    }
}

fn current_stage_row<'a>(rows: &'a [Value]) -> Option<&'a Value> {
    for (index, stage) in Stage::all().iter().enumerate() {
        let row = rows.iter().find(|row| row["stage"].as_str() == Some(stage.as_str()))?;
        if row["skipped"].as_bool() == Some(true) {
            continue;
        }
        let total = row["total_units"].as_i64().unwrap_or(0);
        if total == 0 {
            continue;
        }
        let blocked = Stage::all().iter().take(index).rev().find_map(|previous| {
            let prior = rows.iter().find(|candidate| candidate["stage"].as_str() == Some(previous.as_str()))?;
            if prior["skipped"].as_bool() == Some(true) || prior["total_units"].as_i64().unwrap_or(0) == 0 {
                return None;
            }
            Some(
                prior["failed_units"].as_i64().unwrap_or(0) > 0
                    || prior["done_units"].as_i64().unwrap_or(0) < prior["total_units"].as_i64().unwrap_or(0),
            )
        }).unwrap_or(false);
        if row["failed_units"].as_i64().unwrap_or(0) > 0
            || row["done_units"].as_i64().unwrap_or(0) < total
        {
            return if blocked { None } else { Some(row) };
        }
    }
    None
}

fn event_label(ev_type: &str) -> &'static str {
    match ev_type {
        "project_created" => "Proje Oluşturuldu",
        "task_state_changed" => "Görev Durumu",
        "task_progress" => "Görev İlerlemesi",
        "segment_recognized" => "Konuşma Tanındı",
        "translation_updated" => "Çeviri Güncellendi",
        "qc_completed" => "Kalite Kontrolü",
        "character_updated" => "Karakter Güncellendi",
        "node_changed" => "Düğüm Değişikliği",
        "model_changed" => "Model Değişikliği",
        _ => "Sistem Olayı",
    }
}

fn format_duration_ms(ms: i64) -> String {
    if ms <= 0 {
        return "00:00".into();
    }
    let total_secs = ms / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn stage_bar_metrics(row: Option<&Value>) -> (i64, i64, String, Option<String>) {
    let Some(r) = row else {
        return (0, 0, "Bekliyor / Bilinmiyor".into(), None);
    };
    let done = r["done_units"].as_i64().unwrap_or(0);
    let total = r["total_units"].as_i64().unwrap_or(0);
    let sub_done = r["sub_done"].as_i64().unwrap_or(0);
    let sub_total = r["sub_total"].as_i64().unwrap_or(0);
    let sub_unit = r["sub_unit"].as_str().unwrap_or("");
    let note = r["active_note"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if sub_total > 0 && sub_unit == "ms" {
        let ratio = (sub_done as f64 / sub_total as f64).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as i64;
        let text = if total > 1 {
            format!(
                "{} / {} (%{pct}) · {done}/{total} dilim",
                format_duration_ms(sub_done),
                format_duration_ms(sub_total)
            )
        } else {
            format!(
                "{} / {} (%{pct})",
                format_duration_ms(sub_done),
                format_duration_ms(sub_total)
            )
        };
        return (sub_done, sub_total, text, note);
    }
    if sub_total > 0 && matches!(sub_unit, "steps" | "scenes" | "segments") {
        let ratio = (sub_done as f64 / sub_total as f64).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as i64;
        let unit_tr = match sub_unit {
            "scenes" => "sahne",
            "segments" => "replik",
            _ => "adım",
        };
        return (sub_done, sub_total, format!("{sub_done}/{sub_total} {unit_tr} (%{pct})"), note);
    }
    if total <= 0 {
        (0, 0, "Bekliyor / Bilinmiyor".into(), note)
    } else {
        let ratio = (done as f64 / total as f64).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as i64;
        (done, total, format!("{done}/{total} (%{pct})"), note)
    }
}

fn format_srt_ms(ms: i64) -> String {
    let clamped = ms.max(0);
    let h = clamped / 3_600_000;
    let m = (clamped % 3_600_000) / 60_000;
    let s = (clamped % 60_000) / 1_000;
    let rem = clamped % 1_000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

fn extract_missing_python_module(err: &str) -> Option<String> {
    let low = err.to_lowercase();
    for marker in ["no module named '", "bağımlılığı eksik: '"] {
        if let Some(pos) = low.find(marker) {
            let start = pos + marker.len();
            if let Some(rest) = err.get(start..) {
                if let Some(end) = rest.find('\'') {
                    let raw = rest[..end].trim();
                    let root = raw.split('.').next().unwrap_or("").trim();
                    if !root.is_empty() {
                        return Some(root.to_string());
                    }
                }
            }
        }
    }
    None
}

fn map_import_to_pip_package(module: &str) -> String {
    match module {
        "faster_whisper" => "faster-whisper".into(),
        "llama_cpp" => "llama-cpp-python".into(),
        "piper" => "piper-tts".into(),
        "cv2" => "opencv-python".into(),
        "PIL" => "pillow".into(),
        "yaml" => "pyyaml".into(),
        "sklearn" => "scikit-learn".into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_missing_python_module_from_sidecar_error() {
        let err = "harici motor hatası: motor hatası: MODEL_UNAVAILABLE: Ayrıştırma modeli bağımlılığı eksik: 'numpy' paketi kurulu değil. model_id=htdemucs. (No module named 'numpy')";
        assert_eq!(extract_missing_python_module(err).as_deref(), Some("numpy"));
        assert_eq!(map_import_to_pip_package("numpy"), "numpy");

        let err2 = "ModuleNotFoundError: No module named 'faster_whisper.transcribe'";
        let m2 = extract_missing_python_module(err2).unwrap();
        assert_eq!(m2, "faster_whisper");
        assert_eq!(map_import_to_pip_package(&m2), "faster-whisper");
    }

    #[test]
    fn stage_bar_metrics_formats_duration_and_notes() {
        let row = json!({
            "done_units": 0,
            "total_units": 1,
            "sub_done": 300_000,
            "sub_total": 600_000,
            "sub_unit": "ms",
            "active_note": "Demucs (2/4): 05:00 / 10:00",
        });
        let (d, t, txt, note) = stage_bar_metrics(Some(&row));
        assert_eq!(d, 300_000);
        assert_eq!(t, 600_000);
        assert_eq!(txt, "05:00 / 10:00 (%50)");
        assert_eq!(note.as_deref(), Some("Demucs (2/4): 05:00 / 10:00"));
    }
}
