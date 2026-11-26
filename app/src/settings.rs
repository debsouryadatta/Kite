//! User settings, stored as JSON in ~/Library/Application Support/Kite/settings.json.

use std::path::PathBuf;

use brain::RoutingConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// ChatGPT sign-in through the local Codex App Server. No API keys.
    Codex,
    /// The user's own OpenAI API key.
    ApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    /// macOS voices in the overlay (instant, offline).
    Local,
    /// Natural on-device neural voice (Supertonic 3, offline, ~0.3 s per line).
    Neural,
    /// OpenAI live voice (Codex sign-in on route A, Realtime API on route B).
    OpenAi,
}

/// Speech-to-text engine (what turns your voice into text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SttEngine {
    /// Apple Speech, on-device (needs Dictation on). More engines can be added later.
    #[default]
    Apple,
}

/// Pen sound while Kite draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DrawSound {
    /// Soft, low brush-on-paper hush.
    Soft,
    /// The older bright marker scratch.
    Marker,
    /// No pen sound (other UI sounds still play). The default.
    #[default]
    Off,
}

/// Which engine runs talk mode (hands-free conversation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TalkEngine {
    /// Kite's own loop: Apple speech-to-text → the normal turn (sees the screen, draws) → the
    /// chosen answer voice. Same quality as push-to-talk.
    #[default]
    Kite,
    /// OpenAI's live voice (Codex sign-in / Realtime API) relaying to Kite.
    OpenaiLive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub talk_engine: TalkEngine,
    pub route: Route,
    pub routing: RoutingConfig,
    /// Who speaks drawing answers.
    pub voice_mode: VoiceMode,
    /// Live voice name (must be a v3 voice on route A).
    pub live_voice: String,
    /// Local voice name (empty = system default) and rate (0.5–2.0).
    pub local_voice: String,
    pub local_rate: f32,
    /// Natural voice preset (F1–F5, M1–M5), quality steps (4–10) and language ("auto" or a code).
    pub neural_voice: String,
    pub neural_steps: u32,
    pub neural_lang: String,
    /// Route B only: OpenAI TTS voice when voice_mode = OpenAi (also the talk-mode voice).
    pub api_tts_voice: String,
    /// Route B talk mode model (Realtime API).
    pub api_realtime_model: String,
    /// Route B key. Stored here for a personal build; never logged.
    pub openai_api_key: String,
    /// Push-to-talk chord.
    pub hotkey: Hotkey,
    /// Show the buddy cursor next to the pointer at all times.
    pub buddy_always: bool,
    /// Little synthesized UI sounds (key chirps, pen scratches, card pops, chimes).
    pub ui_sounds: bool,
    /// UI sound level, 0.0–1.0 (the overlay squares it; 0.7 ≈ −3 dB).
    pub ui_sound_volume: f32,
    /// Pen sound while Kite draws.
    pub draw_sound: DrawSound,
    /// Speech-to-text engine.
    pub stt_engine: SttEngine,
    /// Screenshot long edge in pixels.
    pub screenshot_max: u32,
    /// Apps never captured (bundle ids).
    pub excluded_apps: Vec<String>,
    /// Show per-turn timings on screen.
    pub debug_hud: bool,
    /// Developer tools: the local test socket and talk-mode recordings. Off by default; set in
    /// settings.json (or run with KITE_DEBUG=1).
    pub dev_tools: bool,
    /// Start a fresh conversation after this many idle seconds.
    pub conversation_idle_secs: u64,

    // ---- memory and machine context (I1) ----
    /// Local Markdown memory: inject what Kite knows about you, keep a history, learn words.
    pub memory_enabled: bool,
    /// Read the text of the document open in the front app (TextEdit, Preview, …).
    pub context_documents: bool,
    /// Read the URL, title and text of the page open in the front browser.
    pub context_pages: bool,
    /// Also send smaller screenshots of your other displays.
    pub context_all_displays: bool,
    /// Your name, only if you typed it in Settings (never auto-filled).
    pub user_name: String,
    /// Obsidian vault folder for agents (empty = let the agent find it from Obsidian's own list).
    pub obsidian_vault: String,

    // ---- Actions page (WS8; backends arrive in later integration steps) ----
    pub drive_remember_yes: bool,
    pub drive_max_steps: u32,
    pub dictation_key: String,
    pub quiet_on_calls: bool,
    pub quiet_on_share: bool,
    pub quiet_on_focus: bool,
    pub open_at_login: bool,
    pub agents_max_running: u32,
    pub agents_keep_days: u32,
    /// "" = same model as the Deep thinking lane.
    pub agents_model: String,

    // ---- connectors (I2) ----
    /// Codex apps the user switched off for Kite's agents (app ids). Kite-side only: passed to
    /// job threads as `apps.<id>.enabled = false`; Codex's own config is never written.
    pub apps_disabled: Vec<String>,
    /// Next-meeting chip and join card from the local Calendar app (read-only AppleScript).
    pub meeting_card: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hotkey {
    ControlOption,
    ControlCommand,
    OptionCommand,
    RightCommand,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            route: Route::Codex,
            routing: RoutingConfig::default(),
            voice_mode: VoiceMode::Neural,
            talk_engine: TalkEngine::Kite,
            live_voice: "neer".into(),
            local_voice: String::new(),
            local_rate: 1.05,
            neural_voice: "F1".into(),
            neural_steps: 5,
            neural_lang: "auto".into(),
            api_tts_voice: "marin".into(),
            api_realtime_model: "gpt-realtime".into(),
            openai_api_key: String::new(),
            hotkey: Hotkey::ControlOption,
            buddy_always: false,
            ui_sounds: true,
            ui_sound_volume: 0.7,
            draw_sound: DrawSound::Off,
            stt_engine: SttEngine::Apple,
            screenshot_max: 1280,
            excluded_apps: vec![
                "com.1password.1password".into(),
                "com.agilebits.onepassword7".into(),
                "com.bitwarden.desktop".into(),
                "com.apple.keychainaccess".into(),
                "com.apple.Passwords".into(),
            ],
            debug_hud: false,
            dev_tools: false,
            conversation_idle_secs: 600,
            memory_enabled: true,
            context_documents: true,
            context_pages: true,
            context_all_displays: true,
            user_name: String::new(),
            obsidian_vault: String::new(),
            drive_remember_yes: true,
            drive_max_steps: 40,
            dictation_key: "right_option".into(),
            quiet_on_calls: true,
            quiet_on_share: true,
            quiet_on_focus: false,
            open_at_login: false,
            agents_max_running: 4,
            agents_keep_days: 30,
            agents_model: String::new(),
            apps_disabled: Vec::new(),
            meeting_card: true,
        }
    }
}

pub fn dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = home.join("Library/Application Support/Kite");
    // One-time move from the old project name (keeps settings and the downloaded voice).
    static MIGRATE: std::sync::Once = std::sync::Once::new();
    MIGRATE.call_once(|| {
        let old = home.join("Library/Application Support/rough-air");
        if !dir.exists() && old.exists() {
            let _ = std::fs::remove_file(old.join("debug.sock"));
            let _ = std::fs::rename(&old, &dir);
        }
    });
    dir
}

impl Settings {
    pub fn path() -> PathBuf {
        dir().join("settings.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir())?;
        let tmp = Self::path().with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, Self::path())?;
        Ok(())
    }

    /// Settings as shown to the UI (the API key is masked).
    pub fn for_ui(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        let has_key = !self.openai_api_key.is_empty();
        v["openai_api_key"] = serde_json::json!(if has_key { "••••••••" } else { "" });
        v["has_api_key"] = serde_json::json!(has_key);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_get_new_defaults() {
        let s: Settings = serde_json::from_str(r#"{"route": "codex", "dev_tools": true}"#).unwrap();
        assert!(s.dev_tools && s.memory_enabled && s.context_documents && s.context_pages && s.context_all_displays);
        assert_eq!((s.drive_max_steps, s.agents_max_running, s.agents_keep_days), (40, 4, 30));
        assert_eq!(s.dictation_key, "right_option");
        assert!(s.user_name.is_empty() && !s.open_at_login && !s.quiet_on_focus);
        let ui = s.for_ui();
        assert_eq!(ui["user_name"], "");
        assert_eq!(ui["drive_remember_yes"], true);
        assert!(s.apps_disabled.is_empty() && s.meeting_card);
    }
}
