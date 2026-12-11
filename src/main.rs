mod blob;
mod cava;
mod config;
mod icons;
mod interaction;
mod ipc;
mod island;
mod lyrics;
mod main_cli;
mod media_assets;
mod renderer;
mod shapes;
mod shelf;
mod system;
mod text;
mod theme;
mod timer;
mod tokens;
mod wayland;

use anyhow::Result;

fn main() -> Result<()> {
    main_cli::run()
}
