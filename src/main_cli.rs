use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::ipc::{self, IpcCommand};
use crate::theme;
use crate::wayland;

#[derive(Parser)]
#[command(
    name = "rustxia-island",
    version,
    about = "Ultra-lightweight Rust Wayland Dynamic Island & Caelestia Dashboard for Noctalia"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the Wayland layer-shell daemon (default)
    Daemon,
    /// Toggle the island expanded/collapsed
    Toggle,
    /// Open directly to a tab (dash | media | performance | utilities | shelf | tools | settings)
    Open { tab: Option<String> },
    /// Collapse/close the island on all monitors
    Close,
    /// Hide the iOS Dynamic Island completely until shown again
    Hide,
    /// Show the iOS Dynamic Island (cancels manual hide)
    Show,
    /// Toggle iOS Dynamic Island visibility (hide <-> show, ideal for keybinds)
    #[command(alias = "toggle-visibility")]
    ToggleHide,
    /// Switch active tab
    Tab { target: String },
    /// Switch between iOS Dynamic Island and Caelestia Dashboard (`ios` | `caelestia` | `toggle`)
    Mode { style: String },
    /// Toggle the live in-island Settings tab
    Settings,
    /// Toggle the Media & Glowing Lyrics tab directly
    Media,
    /// Toggle the Workspace Overview tab (WS 1-10 with Hyprland IPC drag-to-move & swap)
    #[command(alias = "ws", alias = "workspaces")]
    Overview,
    /// Toggle the Performance telemetry tab (CPU, iGPU, RAM, Disk, Network, Battery)
    #[command(alias = "perf")]
    Performance,
    /// Toggle the Session File Shelf tab
    #[command(alias = "files")]
    Files,
    /// Toggle the Pomodoro & Capture Tools tab
    Tools,
    /// Toggle the Dashboard tab (Caelestia mode)
    Dash,
    /// Toggle the Utilities tab (Caelestia mode)
    #[command(alias = "utils")]
    Utilities,
    /// Set shell transparency live (25..100, e.g. `rustxia-island opacity 63`)
    Opacity { percent: u8 },
    /// Toggle Low-Profile 0% GPU eco mode (`on` | `off` | `toggle`)
    LowProfile { mode: String },
    /// Set iOS Dynamic Island top-edge distance in pixels (0..48)
    TopOffset { pixels: u8 },
    /// Manage the session drag-and-drop File Shelf
    Shelf {
        #[command(subcommand)]
        action: ShelfAction,
    },
    /// Control the built-in Pomodoro / Focus Timer (e.g. `25m`, `toggle`, `reset`)
    Timer { action: String },
    /// Select lyrics provider (`auto`, `kugou`, `better_lyrics`, `lyrics_plus`, `apple_music`, `lrclib`, `musixmatch`, `qq_karaoke`, `lrc_red`, `syllable_sync`, `unison`, `youtube_captions`, `youtube_music`, `megalobiz`, `genius`, or `clear-cache`)
    Lyrics { target: String },
    /// Select or inspect the active MPRIS media player source (e.g. lock to Spotify, ignore YouTube)
    Player {
        #[command(subcommand)]
        action: PlayerAction,
    },
    /// Auto-install Noctalia templates & apply live palette immediately
    SyncNoctalia,
    /// Diagnose Noctalia palette auto-discovery & print resolved hex colors
    DebugTheme,
    /// Hot-reload Noctalia palette with smooth color cross-fade
    ReloadTheme,
    /// Hot-reload config.toml
    ReloadConfig,
    /// Print daemon status
    Status,
    /// Gracefully stop the running daemon
    Quit,
}

#[derive(Subcommand)]
enum PlayerAction {
    /// List all detected MPRIS players and show the active selection
    List,
    /// Lock to a player name (e.g. `spotify`, `auto`, or `next` to cycle)
    Set { target: String },
    /// Ignore browser MPRIS sources (Zen/Firefox/Chrome YouTube) in auto mode (`on` | `off`)
    IgnoreBrowsers { state: String },
}

#[derive(Subcommand)]
enum ShelfAction {
    /// Add one or more file paths to the session shelf
    Add { paths: Vec<String> },
    /// List files currently held on the shelf
    List,
    /// Clear all items from the shelf
    Clear,
}

pub fn run() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let cli = Cli::parse();
    let cmd = match cli.command.unwrap_or(Commands::Daemon) {
        Commands::Daemon => return wayland::run_daemon(),
        Commands::DebugTheme => {
            let cfg = Config::load_or_create()?;
            println!("{}", theme::debug_theme_discovery(&cfg.resolved_palette_path()));
            return Ok(());
        }
        Commands::SyncNoctalia => {
            let msg = theme::install_noctalia_template()?;
            println!("{msg}");
            if let Ok(resp) = ipc::send_command(&IpcCommand::ReloadTheme) {
                println!("Daemon: {}", resp.message);
            }
            return Ok(());
        }
        Commands::Toggle => IpcCommand::Toggle,
        Commands::Open { tab } => IpcCommand::Open { tab },
        Commands::Close => IpcCommand::Close,
        Commands::Hide => IpcCommand::Hide,
        Commands::Show => IpcCommand::Show,
        Commands::ToggleHide => IpcCommand::ToggleHide,
        Commands::Tab { target } => IpcCommand::Tab { target },
        Commands::Mode { style } => IpcCommand::Mode { style },
        Commands::Settings => IpcCommand::Settings,
        Commands::Media => IpcCommand::ToggleTab { tab: "media".into() },
        Commands::Overview => IpcCommand::ToggleTab { tab: "overview".into() },
        Commands::Performance => IpcCommand::ToggleTab { tab: "performance".into() },
        Commands::Files => IpcCommand::ToggleTab { tab: "shelf".into() },
        Commands::Tools => IpcCommand::ToggleTab { tab: "tools".into() },
        Commands::Dash => IpcCommand::ToggleTab { tab: "dash".into() },
        Commands::Utilities => IpcCommand::ToggleTab { tab: "utilities".into() },
        Commands::Opacity { percent } => IpcCommand::Opacity { percent },
        Commands::LowProfile { mode } => IpcCommand::LowProfile { mode },
        Commands::TopOffset { pixels } => IpcCommand::TopOffset { pixels },
        Commands::Shelf { action } => match action {
            ShelfAction::Add { paths } => IpcCommand::ShelfAdd { paths },
            ShelfAction::List => IpcCommand::ShelfList,
            ShelfAction::Clear => IpcCommand::ShelfClear,
        },
        Commands::Timer { action } => IpcCommand::Timer { action },
        Commands::Lyrics { target } => {
            if target.eq_ignore_ascii_case("clear-cache") || target.eq_ignore_ascii_case("clear") {
                IpcCommand::LyricsClearCache
            } else {
                IpcCommand::LyricsSource { provider: target }
            }
        }
        Commands::Player { action } => match action {
            PlayerAction::List => IpcCommand::PlayerList,
            PlayerAction::Set { target } => IpcCommand::PlayerSet { target },
            PlayerAction::IgnoreBrowsers { state } => {
                let enabled = matches!(state.to_ascii_lowercase().as_str(), "on" | "true" | "1" | "yes");
                IpcCommand::IgnoreBrowsers { enabled }
            }
        },
        Commands::ReloadTheme => IpcCommand::ReloadTheme,
        Commands::ReloadConfig => IpcCommand::ReloadConfig,
        Commands::Status => IpcCommand::Status,
        Commands::Quit => IpcCommand::Quit,
    };

    let resp = ipc::send_command(&cmd)?;
    println!("{}", resp.message);
    if !resp.ok {
        std::process::exit(1);
    }
    Ok(())
}
